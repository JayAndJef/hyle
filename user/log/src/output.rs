//! Lines for a port that takes one byte at a time.

use core::fmt::{self, Write};

use protocol::ProgramNumber;
use protocol::log::MAX_LINE;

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

/// The most bytes in front of a line and after it: the number of the program with up to 15
/// digits, two brackets, a space, and the end of the line.
const MOST_AROUND: usize = 19;

/// A line that has ended, as it goes to the port: with the number of the program in front, and
/// the character 10 at the end.
pub(crate) struct Finished {
    /// The bytes. Only those before `length` belong to it.
    bytes: [u8; MAX_LINE + MOST_AROUND],
    /// How many there are.
    length: usize,
}

impl Finished {
    /// Puts a line together. The text has at most [`MAX_LINE`] characters, so everything fits.
    pub(crate) fn new(program: ProgramNumber, text: &[u8]) -> Self {
        let mut line = Self {
            bytes: [0; MAX_LINE + MOST_AROUND],
            length: 0,
        };
        // It never fails, because what does not fit would be left out.
        let _ = write!(line, "[{}] ", program.get());
        line.add(text);
        line.add(b"\n");
        line
    }

    /// Returns its bytes.
    pub(crate) fn bytes(&self) -> &[u8] {
        self.bytes.get(..self.length).unwrap_or_default()
    }

    /// Adds bytes at the end.
    fn add(&mut self, bytes: &[u8]) {
        let room = self.bytes.iter_mut().skip(self.length);
        for (place, byte) in room.zip(bytes) {
            *place = *byte;
            self.length += 1;
        }
    }
}

impl Write for Finished {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.add(text.as_bytes());
        Ok(())
    }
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
        output.write(&[]);
        output
    }

    /// Writes a line. If the port is not ready for too long, the rest is lost, and the next
    /// line starts with the end of this one.
    pub(crate) fn write_line(&mut self, line: &Finished) {
        self.write(line.bytes());
    }

    /// Ends the line in which the port may be, and then sends these bytes.
    ///
    /// After the port was stuck, it gets one chance before each further line. If it is still
    /// stuck, the whole line is lost at once, because waiting uses up the server's share of the
    /// time, and keeps programs with a lower priority from running.
    fn write(&mut self, line: &[u8]) {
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
            true
        };
        let is_cut = !(ended && line.iter().all(|byte| bytes.send(*byte)));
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
    /// Waits until the port can take a byte, and sends it. Returns `false` if it has been asked
    /// too often.
    fn send(&mut self, byte: u8) -> bool {
        while self.tries > 0 {
            self.tries -= 1;
            if self.port.can_take() {
                self.port.send(byte);
                return true;
            }
        }
        false
    }
}
