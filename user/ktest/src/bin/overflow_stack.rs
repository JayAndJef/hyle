//! Writes below its stack. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("writing below the stack", "mov byte ptr [{}], 0", in(reg) 0x7fff_3ffe_ffff_u64);
