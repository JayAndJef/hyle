//! Leaves QEMU with a result, through its `isa-debug-exit` device.

use super::{halt_forever, port};

/// The I/O port `cargo xtask qemu` gives the device.
const PORT: u16 = 0xf4;

/// The result of a test run. QEMU exits with `value * 2 + 1`.
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Outcome {
    /// QEMU exits with 33.
    Success = 0x10,
    /// QEMU exits with 35.
    Failure = 0x11,
}

/// Ends the run with `outcome`. Without the QEMU device, the CPU stops instead.
pub fn exit(outcome: Outcome) -> ! {
    // SAFETY: this port belongs to QEMU's exit device or to nothing, and neither
    // changes memory.
    unsafe { port::write_u32(PORT, outcome as u32) };
    halt_forever()
}
