//! Uses the old floating point registers, which the kernel does not save. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("using x87 floating point", "fld1");
