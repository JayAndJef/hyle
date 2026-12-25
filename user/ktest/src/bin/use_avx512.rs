//! Uses a register of AVX-512 in the first Thread, which has only 2,048 bytes. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("using AVX-512 in a small Thread", "vpxord zmm0, zmm0, zmm0", out("xmm0") _);
