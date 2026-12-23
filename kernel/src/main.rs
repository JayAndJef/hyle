//! The locOS microkernel binary: boot, hardware access and the wiring around
//! `kcore`.
//!
//! **Not done:** it prints one line and leaves QEMU, which shows that the build
//! and boot tooling works. Real booting is milestone M2.
#![no_std]
#![no_main]
#![deny(clippy::missing_docs_in_private_items)]

mod arch;

use core::panic::PanicInfo;

use arch::x86_64::{debug_exit, serial};

/// Where the bootloader starts the kernel, on the boot CPU with interrupts off.
#[unsafe(no_mangle)]
extern "C" fn kernel_entry() -> ! {
    serial::write("locOS: booted\n");
    debug_exit::exit(debug_exit::Outcome::Success)
}

/// Reports a kernel bug and stops.
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    serial::write("ERROR kernel panic\n");
    debug_exit::exit(debug_exit::Outcome::Failure)
}
