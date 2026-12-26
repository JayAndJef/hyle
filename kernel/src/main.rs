//! The locOS microkernel binary: boot, hardware access and the wiring around
//! `kcore`.
#![no_std]
#![no_main]
#![deny(clippy::missing_docs_in_private_items)]

mod arch;
mod boot;
mod bootloader;
mod cell;
mod firmware;
mod limits;
mod state;

use core::arch::naked_asm;
use core::panic::PanicInfo;

use arch::x86_64::entry::resume;
use arch::x86_64::serial::report;
use arch::x86_64::{cpu, debug_exit, stacks, tables};

/// Where the bootloader starts the kernel, on the boot CPU with interrupts off.
/// Switches to the kernel's own stack.
#[unsafe(no_mangle)]
#[unsafe(naked)]
extern "C" fn kernel_entry() -> ! {
    naked_asm!(
        "lea rsp, [rip + {stack} + {top}]",
        "xor ebp, ebp",
        "call {start}",
        "ud2",
        stack = sym stacks::MAIN,
        top = const stacks::MAIN_TOP,
        start = sym start,
    )
}

/// Boots, and starts the first program.
extern "C" fn start() -> ! {
    report!("locOS: booted");
    tables::load();
    cpu::clear_breakpoints();
    let booted = match boot::prepare() {
        Ok(booted) => booted,
        Err(reason) => {
            report!("ERROR cannot start the first program: {reason}");
            debug_exit::exit(debug_exit::Outcome::Failure)
        }
    };
    let registers = state::start(booted);
    if cfg!(debug_assertions) {
        let used = stacks::MAIN.most_used() / 1024;
        report!("locOS: boot has used {used} KiB of its stack");
    }
    // SAFETY: these are the registers of the first program, and `start` has
    // switched to its address space.
    unsafe { resume(&raw const registers) }
}

/// Reports a kernel bug and stops.
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    report!("ERROR kernel {info}");
    debug_exit::exit(debug_exit::Outcome::Failure)
}
