//! Reads the kernel's mapping of all RAM, at physical address 1 MiB. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("reading the kernel's mapping of RAM", "mov rax, [{}]", in(reg) 0xffff_8000_0010_0000_u64, out("rax") _);
