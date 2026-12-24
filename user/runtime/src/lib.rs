//! What all programs and servers for locOS share.
//!
//! | Module | Has |
//! |---|---|
//! | [`kernel`] | The system calls, as functions |
//! | [`client`] | Asking a server: a typed request in, a typed answer or a failure out |
//! | [`server`] | What a server is, and the loop that connects it with the kernel |
//! | [`stand_in`] | A kernel on paper, to test servers on any system |
//! | [`buffer`] | Copying in and out of memory that a client and a server share |
//! | [`example`] | A server to copy |
//!
//! `docs/design/runtime.md` explains the loop, and how to test a server.
//!
//! # Features
//! - `program`: the functions for bytes that every program for locOS needs. On another
//!   system, they would exist twice.
//! - `stand-in`: the module [`stand_in`], which needs the standard library.
#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::as_conversions,
        clippy::missing_docs_in_private_items
    )
)]

#[cfg(feature = "stand-in")]
extern crate std;

pub mod buffer;
pub mod calls;
pub mod client;
pub mod either;
pub mod example;
pub mod kernel;
#[cfg(feature = "program")]
mod memory;
mod output;
pub mod server;
#[cfg(feature = "stand-in")]
pub mod stand_in;
mod start;

pub use output::Output;
