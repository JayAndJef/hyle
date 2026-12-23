//! Reads the memory of the kernel. The kernel must stop the program.
#![no_std]
#![no_main]

use abi::BootInfo;
use ktest::{kernel, program, say};

program!(main);

/// Does it.
fn main(_: &'static BootInfo) -> ! {
    say!("ktest: reading the kernel");
    let address = 0xffff_ffff_8000_0000_u64;
    let value: u64;
    // SAFETY: none. The fault is the purpose of this program.
    unsafe { core::arch::asm!("mov {}, [{}]", out(reg) value, in(reg) address) };
    say!("ERROR read {value:#x} from the kernel");
    kernel::debug_exit(true)
}
