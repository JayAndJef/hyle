//! Reads address 0, which is not mapped. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("reading address 0", "mov rax, [0]", out("rax") _);
