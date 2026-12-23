//! Writes to its own code. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("writing to code", "mov qword ptr [{}], 0", in(reg) 0x40_0000_u64);
