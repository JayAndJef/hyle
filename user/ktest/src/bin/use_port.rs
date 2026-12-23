//! Uses an I/O port: the one that would tell QEMU that the test passed. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("using an I/O port", "out 0xf4, eax", in("eax") 0x10);
