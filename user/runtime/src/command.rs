//! What a program has that gets words and streams from its creator: a tool such as `ls`, the
//! shell, or a server with settings.
//!
//! [`command!`](crate::command!) makes the start of such a program.

use core::fmt::{self, Write as _};

use protocol::pipes::NO_READER_CODE;
use protocol::start_page::{self, Nowhere, Streams};
use protocol::{Failure, Name};

use crate::calls::SystemCalls;
use crate::links::{Link, Links};
use crate::log::Log;
use crate::root::{Root, RootCalls};
use crate::start;
use crate::streams::{Stream, Writer};

/// The three streams of a program, and its links to servers.
///
/// All functions of a tool get it, and print with [`stdout`](Self::stdout). So a test can run
/// them with a [stand-in](crate::stand_in).
#[derive(Debug)]
pub struct Command<C = SystemCalls> {
    /// The root program.
    root: Root<C>,
    /// The servers.
    links: Links<C>,
    /// The streams from the start page.
    streams: Streams,
    /// Which of them lead nowhere.
    nowhere: Nowhere,
}

impl<C: Copy> Command<C> {
    /// Starts without a link.
    #[must_use]
    pub const fn new(root: Root<C>, streams: Streams) -> Self {
        Self {
            root,
            links: Links::new(root),
            streams,
            nowhere: Nowhere {
                stdin: false,
                stdout: false,
                stderr: false,
            },
        }
    }

    /// Lets some of the streams lead nowhere, which are missing in the others.
    #[must_use]
    pub const fn with_nowhere(self, nowhere: Nowhere) -> Self {
        Self { nowhere, ..self }
    }

    /// Returns which of the three streams lead nowhere.
    #[must_use]
    pub const fn nowhere(&self) -> Nowhere {
        self.nowhere
    }

    /// Returns the root program.
    #[must_use]
    pub const fn root(&self) -> &Root<C> {
        &self.root
    }

    /// Returns the three streams, to pass them on.
    #[must_use]
    pub const fn streams(&self) -> Streams {
        self.streams
    }
}

impl<C: RootCalls> Command<C> {
    /// Returns the link to a service.
    ///
    /// # Errors
    /// `LimitReached` if the program uses 12 other services.
    pub fn link(&self, service: Name) -> Result<&Link<C>, Failure> {
        self.links.get(service)
    }

    /// Returns all links, for [`Network::new`](crate::network::Network::new).
    #[must_use]
    pub const fn links(&self) -> &Links<C> {
        &self.links
    }

    /// Returns the stream that a [start page](protocol::start_page) names. `None` if it names
    /// none, or if the program uses too many services.
    #[must_use]
    pub fn stream(&self, stream: Option<start_page::Stream>) -> Option<Stream<'_, C>> {
        let start_page::Stream { service, number } = stream?;
        let link = self.link(service).ok()?;
        Some(Stream::new(link, number.get()))
    }

    /// Returns the stream for reading, if the program has one. If it [leads nowhere](Self::nowhere),
    /// there is none either, but the program has to do as if it were at its end.
    #[must_use]
    pub fn stdin(&self) -> Option<Stream<'_, C>> {
        self.stream(self.streams.stdin)
    }

    /// Prints. Without a stream for it, the text goes to the log.
    #[must_use]
    pub fn stdout(&self) -> Writer<'_, C> {
        self.writer(self.streams.stdout, self.nowhere.stdout)
    }

    /// Prints messages about errors. Without a stream for it, the text goes to the log.
    #[must_use]
    pub fn stderr(&self) -> Writer<'_, C> {
        self.writer(self.streams.stderr, self.nowhere.stderr)
    }

    /// Does what both functions above have in common.
    fn writer(&self, stream: Option<start_page::Stream>, is_nowhere: bool) -> Writer<'_, C> {
        match self.stream(stream) {
            Some(stream) => Writer::to_stream(stream),
            None if is_nowhere => Writer::to_nowhere(),
            None => Writer::to_log(Log::with_calls(self.root.calls())),
        }
    }
}

/// Prints to `stdout` of this program. [`print!`](crate::print) uses it.
#[must_use]
pub fn stdout() -> Writer<'static> {
    start::command().map_or_else(|| Writer::to_log(Log::new()), Command::stdout)
}

/// Prints to `stderr` of this program. [`eprint!`](crate::eprint) uses it.
#[must_use]
pub fn stderr() -> Writer<'static> {
    start::command().map_or_else(|| Writer::to_log(Log::new()), Command::stderr)
}

/// Prints to `stdout` of this program, for [`print!`](crate::print). If nobody can ever read the
/// text, the program ends with the code [`NO_READER_CODE`].
pub fn print(text: fmt::Arguments<'_>) {
    let mut out = stdout();
    // `Writer` never returns an error here.
    let _ = out.write_fmt(text);
    if out.has_no_reader() {
        Root::new().exit(NO_READER_CODE);
    }
}

/// Prints text to `stdout`. A program without a start page prints to the log.
///
/// If `stdout` leads to a pipe without a reader, the program ends with the code 141. If the text
/// cannot be printed for another reason, it is lost. [`Command::stdout`] tells of that.
#[macro_export]
macro_rules! print {
    ($($text:tt)*) => {
        $crate::command::print(format_args!($($text)*))
    };
}

/// Prints a line to `stdout`. A program without a start page prints to the log, and so does a
/// server. Nothing happens if it may not connect to `log`, or if there is no such service. If
/// nobody can ever read the text, it does the same as [`print!`](crate::print).
///
/// [`say!`](crate::say) asks the kernel instead, which works only in tests of the kernel.
///
/// # Examples
/// ```no_run
/// runtime::println!("20 + 22 = {}", 20 + 22);
/// ```
#[macro_export]
macro_rules! println {
    () => {
        $crate::command::print(format_args!("\n"))
    };
    ($($text:tt)*) => {
        $crate::command::print(format_args!("{}\n", format_args!($($text)*)))
    };
}

/// Prints text to `stderr`. Otherwise like [`print!`](crate::print).
#[macro_export]
macro_rules! eprint {
    ($($text:tt)*) => {{
        use core::fmt::Write as _;
        // `Writer` never returns an error here.
        let _ = write!($crate::command::stderr(), $($text)*);
    }};
}

/// Prints a line to `stderr`. Otherwise like [`println!`](crate::println).
#[macro_export]
macro_rules! eprintln {
    ($($text:tt)*) => {{
        use core::fmt::Write as _;
        // `Writer` never returns an error here.
        let _ = writeln!($crate::command::stderr(), $($text)*);
    }};
}
