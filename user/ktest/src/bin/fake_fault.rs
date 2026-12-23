//! Triggers the handler of the double fault with an instruction. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("triggering a fault handler", "int 8");
