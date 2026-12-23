//! Writes to its own code. The kernel must stop the program.
#![no_std]
#![no_main]

use abi::BootInfo;
use ktest::{kernel, program, say};

program!(main);

/// Does it.
fn main(_: &'static BootInfo) -> ! {
    say!("ktest: writing to code");
    let address = 0x40_0000_u64;
    // SAFETY: none. The fault is the purpose of this program.
    unsafe { core::arch::asm!("mov qword ptr [{}], 0", in(reg) address) };
    say!("ERROR wrote to code");
    kernel::debug_exit(true)
}
