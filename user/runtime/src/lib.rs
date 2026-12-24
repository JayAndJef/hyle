//! What all programs and servers for locOS share: how they start and how they call the
//! kernel.
#![no_std]

pub mod buffer;
pub mod kernel;
#[cfg(feature = "program")]
mod memory;
mod output;
mod start;

pub use output::Output;
