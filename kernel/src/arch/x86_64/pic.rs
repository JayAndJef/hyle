//! Turning off the old interrupt controller (PIC), which the kernel does not use.

use super::port;

/// The command port of the first of its two chips. The data port follows it.
const FIRST: u16 = 0x20;
/// The command port of the second chip.
const SECOND: u16 = 0xa0;

/// Gives its interrupts numbers of their own, 32 to 47, and turns them all off.
///
/// Even then it can send a false one when a signal goes away too early. With the
/// numbers that it has at power-on, that would look like a fault.
pub fn disable() {
    let steps: [(u16, u8); 10] = [
        // Start the setup, which takes three more bytes for each chip.
        (FIRST, 0x11),
        (SECOND, 0x11),
        // The number of the first interrupt.
        (FIRST + 1, 32),
        (SECOND + 1, 40),
        // How the chips are connected to each other.
        (FIRST + 1, 4),
        (SECOND + 1, 2),
        // The mode for x86.
        (FIRST + 1, 1),
        (SECOND + 1, 1),
        // Turn off all eight interrupts of each.
        (FIRST + 1, 0xff),
        (SECOND + 1, 0xff),
    ];
    for (port, value) in steps {
        // SAFETY: these ports belong to the PIC, which does not access memory.
        unsafe { port::write_u8(port, value) };
    }
}
