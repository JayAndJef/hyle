//! Code for 64-bit x86 processors.

pub mod debug_exit;
pub mod port;
pub mod serial;

use core::arch::asm;

/// Stops this CPU for good.
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: `cli` and `hlt` touch no memory. The kernel runs in the CPU's
        // most privileged mode, where both are allowed.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}
