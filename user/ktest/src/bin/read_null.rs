//! Reads address 0, which is not mapped. The kernel must stop the program.
#![no_std]
#![no_main]

use abi::BootInfo;
use ktest::{kernel, program, say};

program!(main);

/// Does it.
fn main(_: &'static BootInfo) -> ! {
    say!("ktest: reading address 0");
    let value: u64;
    // SAFETY: none. The fault is the purpose of this program.
    unsafe { core::arch::asm!("mov {}, [0]", out(reg) value) };
    say!("ERROR read {value:#x} at address 0");
    kernel::debug_exit(true)
}
