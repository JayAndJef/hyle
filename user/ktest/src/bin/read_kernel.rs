//! Reads the kernel's code. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("reading the kernel's code", "mov rax, [{}]", in(reg) 0xffff_ffff_8000_0000_u64, out("rax") _);
