//! Printing: text for the log server.
//!
//! [`println!`](crate::println) is all that most programs need. A program without the
//! permission to connect to `log` can use it too, and prints nothing.

use core::fmt;

use abi::SlotName;
use protocol::log::{Answer, Request, SERVICE, Text};
use protocol::programs::{self, LAST_SLOT, ROOT_SLOT};
use protocol::{Error, Failure, Name, ProgramNumber};

use crate::calls::{ClientCalls, SystemCalls};
use crate::client::Connection;

/// The slot for the capability of the log server. [`FreeSlots`](crate::slots::FreeSlots)
/// never hands it out, so that a program can print without a list of its slots, also when it
/// panics.
pub const LOG_SLOT: SlotName = LAST_SLOT;

/// The log server, as a program that prints sees it.
///
/// It connects by itself: when something is printed for the first time, and again if the
/// server has ended and there is a new one. It never waits for a server that is not there.
///
/// **A program has one connection to each server.** So one that also connects to `log` with
/// [`Root::connect`](crate::root::Root::connect) loses that capability at its next line.
///
/// # Examples
/// ```no_run
/// use runtime::log::Log;
///
/// Log::new().print("Hello, locOS!\n")?;
/// # Ok::<(), protocol::Failure>(())
/// ```
#[derive(Clone, Copy, Debug, Default)]
pub struct Log<C = SystemCalls> {
    /// What sends the requests.
    calls: C,
}

impl Log {
    /// Every program finds the log server in the same way.
    #[must_use]
    pub const fn new() -> Self {
        Self::with_calls(SystemCalls)
    }
}

impl<C> Log<C> {
    /// Does the same with other calls, for a test. They must reach the root program through
    /// [`ROOT_SLOT`], and the log server through [`LOG_SLOT`].
    #[must_use]
    pub const fn with_calls(calls: C) -> Self {
        Self { calls }
    }
}

impl<C: ClientCalls + Copy> Log<C> {
    /// Connects to the log server, and returns its number. Printing does this by itself. It
    /// is for a program that wants to know whether the server is there.
    ///
    /// # Errors
    /// As for [`Root::connect`](crate::root::Root::connect).
    pub fn connect(&self) -> Result<ProgramNumber, Failure> {
        // After the end of a server, the slot is empty already.
        { self.calls }.delete(LOG_SLOT);
        let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
        let root = Connection::with_calls(self.calls, ROOT_SLOT, None);
        match root.ask_for_capability(&programs::Request::Connect { name }, LOG_SLOT)? {
            programs::Answer::Connect { server, .. } => Ok(server),
            _ => Err(Failure::Malformed),
        }
    }

    /// Prints text, which appears when its line ends. [`println!`](crate::println) also
    /// formats it.
    ///
    /// More than 32 characters take several requests. If one fails, those before it are
    /// printed. Characters that are not allowed become `?`.
    ///
    /// # Errors
    /// - [`Error::NotAllowed`] if this program may not connect to `log`.
    /// - [`Error::NotFound`] if there is no log server.
    /// - [`Error::Gone`] if it has ended meanwhile.
    ///
    /// # Examples
    /// See [`Log`].
    pub fn print(&self, text: &str) -> Result<(), Failure> {
        let mut printer = Printer::new(*self);
        printer.add(text);
        printer.flush();
        printer.result
    }

    /// Sends one request. Without a connection, it makes one, and tries once more.
    ///
    /// # Errors
    /// As for [`print`](Self::print).
    fn write(&self, text: Text) -> Result<(), Failure> {
        let server = Connection::with_calls(self.calls, LOG_SLOT, None);
        let write = || match server.ask(&Request::Write { text })? {
            Answer::Write => Ok(()),
            Answer::Describe { .. } => Err(Failure::Malformed),
        };
        match write() {
            // The slot is empty, or the server has ended.
            Err(Failure::Error(Error::Gone)) => {
                self.connect()?;
                write()
            }
            result => result,
        }
    }
}

/// Text output through [`Log::print`], for use with `write!`. [`println!`](crate::println)
/// uses it.
///
/// It collects up to 32 characters for one request, and sends them at the end of a line, or
/// when the value is dropped. After an error, the rest of the text is lost.
///
/// # Examples
/// ```no_run
/// use core::fmt::Write;
/// use runtime::log::{Log, Printer};
///
/// let mut printer = Printer::new(Log::new());
/// for number in 1..=3 {
///     let _ = write!(printer, "{number} ");
/// }
/// let _ = writeln!(printer);
/// ```
#[derive(Debug)]
pub struct Printer<C: ClientCalls + Copy = SystemCalls> {
    /// Where the text goes.
    log: Log<C>,
    /// What is collected.
    text: [u8; Text::MAX_LENGTH],
    /// How many characters there are.
    length: usize,
    /// The first error.
    result: Result<(), Failure>,
}

impl<C: ClientCalls + Copy> Printer<C> {
    /// Has collected nothing yet.
    #[must_use]
    pub const fn new(log: Log<C>) -> Self {
        Self {
            log,
            text: [0; Text::MAX_LENGTH],
            length: 0,
            result: Ok(()),
        }
    }

    /// Adds text, and sends what is full or ends with a line.
    fn add(&mut self, text: &str) {
        for character in text.chars() {
            let byte = u8::try_from(character).ok();
            let byte = byte.filter(|byte| matches!(byte, b' '..=b'~' | b'\n'));
            let byte = byte.unwrap_or(b'?');
            if let Some(place) = self.text.get_mut(self.length) {
                *place = byte;
                self.length += 1;
            }
            if self.length == self.text.len() || byte == b'\n' {
                self.flush();
            }
        }
    }

    /// Sends what is collected. After an error, it is lost.
    fn flush(&mut self) {
        let text = self.text.get(..self.length).unwrap_or_default();
        // There is none if nothing is collected.
        let text = str::from_utf8(text).ok().and_then(Text::new);
        self.length = 0;
        if let Some(text) = text
            && self.result.is_ok()
        {
            self.result = self.log.write(text);
        }
    }
}

impl<C: ClientCalls + Copy> fmt::Write for Printer<C> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.add(text);
        Ok(())
    }
}

impl<C: ClientCalls + Copy> Drop for Printer<C> {
    fn drop(&mut self) {
        self.flush();
    }
}

/// Prints a line on the serial port, through the log server. Nothing happens if this program
/// may not connect to `log`, or if there is no such service.
///
/// [`say!`](crate::say) asks the kernel instead, which works only in tests of the kernel.
///
/// # Examples
/// ```no_run
/// runtime::println!("20 + 22 = {}", 20 + 22);
/// ```
#[macro_export]
macro_rules! println {
    ($($text:tt)*) => {{
        use core::fmt::Write as _;
        let mut printer = $crate::log::Printer::new($crate::log::Log::new());
        // `Printer` never returns an error.
        let _ = writeln!(printer, $($text)*);
    }};
}
