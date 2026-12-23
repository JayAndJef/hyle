//! Text output on the first serial port, which QEMU saves to a file.
//!
//! **Assumed:** QEMU accepts bytes without any setup. Real hardware needs the
//! port's speed set and its buffer checked.

use core::fmt;

use super::port;

/// The I/O port of the first serial device.
const COM1: u16 = 0x3f8;

/// The serial port, for use with `write!`.
pub struct Serial;

impl Serial {
    /// Sends one byte.
    pub fn send(byte: u8) {
        // SAFETY: writing the serial data port sends a byte and changes no memory.
        unsafe { port::write_u8(COM1, byte) };
    }
}

impl fmt::Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            Self::send(byte);
        }
        Ok(())
    }
}

/// Prints a line on the serial port.
macro_rules! report {
    ($($text:tt)*) => {{
        use core::fmt::Write as _;
        // `Serial` never returns an error.
        let _ = writeln!($crate::arch::x86_64::serial::Serial, $($text)*);
    }};
}
pub(crate) use report;
