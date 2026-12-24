//! Lines for a port that takes one byte at a time.

use core::fmt::{self, Write};

use protocol::ProgramNumber;

/// How often the server asks the port during one line whether it can take a byte. After
/// that, the rest of the line is lost.
///
/// A byte takes 87 millionths of a second, so the longest line with its number takes about
/// 13 thousandths. Asking takes the kernel and the device about one millionth, so there is
/// time for about 15 such lines. No program with a lower priority runs meanwhile.
pub const TRIES: u32 = 200_000;

/// A serial port. The binary has the real one, and tests have one that keeps each byte.
pub trait Port {
    /// Returns whether the port can take a byte now.
    fn can_take(&mut self) -> bool;

    /// Hands a byte to the port. It is called only after [`can_take`](Self::can_take) has
    /// returned `true`, once for each time.
    fn send(&mut self, byte: u8);
}

/// Writes whole lines to a [`Port`].
#[derive(Debug)]
pub(crate) struct Output<P> {
    /// Where they go.
    port: P,
    /// Whether the last line was cut off, so that the port is in the middle of it.
    is_cut: bool,
}

impl<P: Port> Output<P> {
    /// The port is at the start of a line.
    pub(crate) const fn new(port: P) -> Self {
        Self {
            port,
            is_cut: false,
        }
    }

    /// Writes the number of the program, the text and the end of the line. If the port is
    /// not ready for too long, the rest is lost, and the next line starts with the end of
    /// this one.
    ///
    /// After such a line, the port gets one chance before each further one. If it is still
    /// stuck, the whole line is lost at once, because no program with a lower priority runs
    /// while the server waits.
    pub(crate) fn write_line(&mut self, program: ProgramNumber, text: &[u8]) {
        let was_cut = self.is_cut;
        if was_cut && !self.port.can_take() {
            return;
        }
        let mut line = Bytes {
            port: &mut self.port,
            tries: TRIES,
        };
        let mut write = || {
            if was_cut {
                line.send(b'\n')?;
            }
            write!(line, "[{}] ", program.get())?;
            for byte in text {
                line.send(*byte)?;
            }
            line.send(b'\n')
        };
        self.is_cut = write().is_err();
    }
}

/// The bytes of one line.
struct Bytes<'a, P> {
    /// Where they go.
    port: &'a mut P,
    /// How often the port can still be asked.
    tries: u32,
}

impl<P: Port> Bytes<'_, P> {
    /// Waits until the port can take a byte, and sends it.
    ///
    /// # Errors
    /// If it has been asked too often.
    fn send(&mut self, byte: u8) -> fmt::Result {
        while self.tries > 0 {
            self.tries -= 1;
            if self.port.can_take() {
                self.port.send(byte);
                return Ok(());
            }
        }
        Err(fmt::Error)
    }
}

impl<P: Port> Write for Bytes<'_, P> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        text.bytes().try_for_each(|byte| self.send(byte))
    }
}
