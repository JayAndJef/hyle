//! What all programs and servers for Hyle share.
//!
//! | Module | Has |
//! |---|---|
//! | [`kernel`] | The system calls, as functions |
//! | [`root`] | Asking the root program: for memory, programs and services |
//! | [`slots`] | Which slots of the program are empty |
//! | [`command`](mod@command) | Words and streams from the creator of a program, and printing: [`println!`] |
//! | [`links`] | One connection to each server that a program needs |
//! | [`streams`], [`terminal`], `files` | What a client does with these servers |
//! | [`network`] | Connections to other computers |
//! | [`random`] | Numbers that nobody can guess |
//! | [`log`] | Text for the log server |
//! | [`client`] | Asking a server: a typed request in, a typed answer or a failure out |
//! | [`server`] | What a server is, and the loop that connects it with the kernel |
//! | [`stack`] | A larger stack for a program that needs one |
//! | `clients` | What a server keeps for each client, with buffers, until the client ends |
//! | `users` | Who uses the streams of a server |
//! | [`buffer`] | Copying in and out of memory that a client and a server share |
//! | `heap` | Memory for `Box` and `Vec` |
//! | [`stand_in`] | A kernel and a root program on paper, to test servers on any system |
//! | [`example`] | The smallest server |
//!
//! `docs/guide/first-server.md` shows how to write a server, and `docs/design/runtime.md`
//! explains how this crate works.
//!
//! # Features
//! - `program`: the functions for bytes that every program for Hyle needs. On another
//!   system, they would exist twice.
//! - `panic-handler`: prints the reason of a panic, and ends the program. Not for the first
//!   program, which has nobody to ask for that.
//! - `heap`: the modules `heap`, `files`, `clients`, `questions` and `users`, which need Rust's crate `alloc`.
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

#[cfg(feature = "heap")]
extern crate alloc;
#[cfg(feature = "stand-in")]
extern crate std;

pub mod buffer;
pub mod calls;
pub mod client;
#[cfg(feature = "heap")]
pub mod clients;
pub mod command;
pub mod either;
pub mod example;
#[cfg(feature = "heap")]
pub mod files;
#[cfg(feature = "heap")]
pub mod heap;
pub mod kernel;
pub mod links;
pub mod log;
#[cfg(feature = "program")]
mod memory;
pub mod network;
mod output;
#[cfg(feature = "panic-handler")]
mod panic;
#[cfg(feature = "heap")]
pub mod questions;
pub mod random;
#[cfg(feature = "heap")]
pub mod reserve;
pub mod root;
pub mod server;
pub mod slots;
pub mod stack;
#[cfg(feature = "stand-in")]
pub mod stand_in;
#[doc(hidden)]
pub mod start;
pub mod streams;
pub mod terminal;
#[cfg(feature = "heap")]
pub mod users;

pub use output::Output;
