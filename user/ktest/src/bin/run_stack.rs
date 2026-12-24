//! Executes an instruction on its own stack. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("executing the stack", "mov byte ptr [rsp - 64], 0xc3", "lea rax, [rsp - 64]", "call rax", out("rax") _);
