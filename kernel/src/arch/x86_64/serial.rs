//! Text output on the first serial port, which QEMU saves to a file.
//!
//! **Assumed:** QEMU accepts bytes without any setup. Real hardware needs the
//! port's speed set and its buffer checked, which M2 adds.

use super::port;

/// The I/O port of the first serial device.
const COM1: u16 = 0x3f8;

/// Sends `text` to the serial port.
pub fn write(text: &str) {
    for byte in text.bytes() {
        // SAFETY: writing the serial data port sends a byte and changes no memory.
        unsafe { port::write_u8(COM1, byte) };
    }
}
