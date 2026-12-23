//! Executes its own stack. The kernel must stop the program.
#![no_std]
#![no_main]

use abi::BootInfo;
use ktest::{kernel, program, say};

program!(main);

/// Does it.
fn main(_: &'static BootInfo) -> ! {
    say!("ktest: executing the stack");
    // The instruction `ret`, which would come straight back.
    let code = [0xc3_u8; 16];
    // SAFETY: none. The fault is the purpose of this program.
    unsafe { core::arch::asm!("call {}", in(reg) code.as_ptr()) };
    say!("ERROR executed the stack");
    kernel::debug_exit(true)
}
