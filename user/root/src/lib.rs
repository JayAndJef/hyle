//! The root program without its system calls: the memory server and the process server.
//!
//! `docs/spec/memory-server.md` and `docs/spec/process-server.md` specify it, and
//! `docs/design/root.md` explains how it works. This library decides, and a [`Machine`]
//! carries it out. So all of it can be tested without a kernel.
//!
//! [`Machine`]: machine::Machine
#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

pub mod machine;
pub mod program_machine;
pub mod programs;
