//! Uses the SSE registers, which the kernel does not save. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("using SSE", "xorps xmm0, xmm0", out("xmm0") _);
