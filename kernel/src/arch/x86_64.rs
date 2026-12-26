//! Code for 64-bit x86 processors.

pub mod apic;
pub mod clock;
pub mod cpu;
pub mod debug_exit;
pub mod entry;
pub mod halt;
pub mod io_apic;
pub mod iommu;
pub mod paging;
pub mod pic;
pub mod port;
pub mod protection;
pub mod serial;
pub mod stacks;
pub mod tables;
pub mod vectors;

use core::arch::asm;

/// Stops this CPU for good.
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: `cli` and `hlt` touch no memory. The kernel runs in the CPU's
        // most privileged mode, where both are allowed.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}
