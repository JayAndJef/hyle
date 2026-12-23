//! Writes to the boot information. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("writing to the boot information", "mov qword ptr [rdi], 0");
