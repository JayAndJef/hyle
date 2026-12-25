//! What all programs and servers for locOS share.
//!
//! | Module | Has |
//! |---|---|
//! | [`kernel`] | The system calls, as functions |
//! | [`root`] | Asking the root program: for memory, programs and services |
//! | [`slots`] | Which slots of the program are empty |
//! | [`log`] | Printing: [`println!`], through the log server |
//! | [`client`] | Asking a server: a typed request in, a typed answer or a failure out |
//! | [`server`] | What a server is, and the loop that connects it with the kernel |
//! | [`clients`] | What a server keeps for each client, with buffers, until the client ends |
//! | [`buffer`] | Copying in and out of memory that a client and a server share |
//! | `heap` | Memory for `Box` and `Vec` |
//! | [`stand_in`] | A kernel and a root program on paper, to test servers on any system |
//! | [`example`] | The smallest server |
//!
//! `docs/guide/first-server.md` shows how to write a server, and `docs/design/runtime.md`
//! explains how this crate works.
//!
//! # Features
//! - `program`: the functions for bytes that every program for locOS needs. On another
//!   system, they would exist twice.
//! - `panic-handler`: prints the reason of a panic, and ends the program. Not for the first
//!   program, which has nobody to ask for that.
//! - `heap`: the module `heap`.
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
pub mod clients;
pub mod either;
pub mod example;
#[cfg(feature = "heap")]
pub mod heap;
pub mod kernel;
pub mod log;
#[cfg(feature = "program")]
mod memory;
mod output;
#[cfg(feature = "panic-handler")]
mod panic;
pub mod root;
pub mod server;
pub mod slots;
#[cfg(feature = "stand-in")]
pub mod stand_in;
mod start;

pub use output::Output;
