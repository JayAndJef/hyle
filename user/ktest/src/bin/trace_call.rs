//! Enters the kernel with the flag that causes a debug exception after each
//! instruction. The exception must hit the program and not the kernel. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("tracing a system call", "xor eax, eax", "push 0x102", "popfq", "syscall", "nop", out("rax") _, out("rcx") _, out("r11") _);
