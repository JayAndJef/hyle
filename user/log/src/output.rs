//! Lines for a port that takes one byte at a time.

use core::fmt::{self, Write};

use protocol::ProgramNumber;

/// How often the server asks the port during one line whether it can take a byte. After
/// that, the rest of the line is lost.
///
/// A byte takes 87 millionths of a second, so the longest line with its number takes about
/// 13 thousandths. Asking takes the kernel and the device about one millionth, so there is
/// time for about 15 such lines. Programs with a lower priority
/// run meanwhile only if the server has used up its share of the time.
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
    /// Whether the port may be within a line. If so, the end of a line comes before anything
    /// else.
    is_within_line: bool,
    /// Whether the port was not ready for too long the last time.
    is_stuck: bool,
}

impl<P: Port> Output<P> {
    /// Ends the line in which an earlier server may have ended. Nobody knows whether there is
    /// one, so there can be an empty line.
    pub(crate) fn new(port: P) -> Self {
        let mut output = Self {
            port,
            is_within_line: true,
            is_stuck: false,
        };
        output.write(|_| Ok(()));
        output
    }

    /// Writes the number of the program, the text and the end of the line. If the port is
    /// not ready for too long, the rest is lost, and the next line starts with the end of
    /// this one.
    pub(crate) fn write_line(&mut self, program: ProgramNumber, text: &[u8]) {
        self.write(|line| {
            write!(line, "[{}] ", program.get())?;
            for byte in text {
                line.send(*byte)?;
            }
            line.send(b'\n')
        });
    }

    /// Ends the line in which the port may be, and then lets `line` send its bytes.
    ///
    /// After the port was stuck, it gets one chance before each further line. If it is still
    /// stuck, the whole line is lost at once, because waiting uses up the server's share of the
    /// time, and keeps programs with a lower priority from running.
    fn write(&mut self, line: impl FnOnce(&mut Bytes<'_, P>) -> fmt::Result) {
        if self.is_stuck && !self.port.can_take() {
            return;
        }
        let mut bytes = Bytes {
            port: &mut self.port,
            tries: TRIES,
        };
        let ended = if self.is_within_line {
            bytes.send(b'\n')
        } else {
            Ok(())
        };
        let is_cut = ended.and_then(|()| line(&mut bytes)).is_err();
        self.is_within_line = is_cut;
        self.is_stuck = is_cut;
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
