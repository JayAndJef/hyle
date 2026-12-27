//! The layer between the C library and Hyle.
//!
//! The library `musl` was written for Linux, and asks its kernel for everything with a number and
//! up to 6 words. In Hyle, it calls [`layer::call`] instead, which asks the servers. What each
//! request does is on the page `docs/spec/unix.md`.
//!
//! This crate becomes part of every C program. So it is under the MIT licence, as `abi`,
//! `protocol` and `runtime` are.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod caller;
pub mod errno;
pub mod files;
pub mod io;
pub mod layer;
pub mod memory;
pub mod numbers;
pub mod pages;
pub mod path;
pub mod programs;
pub mod sending;
pub mod signals;
#[cfg(feature = "program")]
pub mod start;
pub mod system;
pub mod table;
pub mod terminal;
pub mod time;
