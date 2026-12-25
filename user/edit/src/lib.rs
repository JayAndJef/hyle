//! The editor, as `docs/spec/tools.md` specifies it in the section "edit".
//!
//! | File | Has | Knows |
//! |---|---|---|
//! | `src/shape.rs` | How wide a character is, and what stands for it on the screen | Nothing else |
//! | `src/text.rs` | The text in pieces, and why | `shape` |
//! | `src/history.rs` | What can be undone, and what counts as one change | `text` |
//! | `src/editor.rs` | The text with its cursor, and what keys do to them | `history` |
//! | `src/session.rs` | The meaning of each key, the questions, and the picture for the screen | `editor` |
//! | `src/view.rs` | Printing only what has changed of a picture | `session` |
//! | `src/store.rs` | Opening and saving the file | The file server |
//! | `src/program.rs` | Reading keys, printing, and carrying out what the session orders | Everything |
//! | `src/bin/edit.rs` | The start of the program | |
//!
//! Only the last three talk to servers. So tests can try all the others without any:
//!
//! ```text
//! key ──> Session ──> Order::Save ──> store ──> Session::saved
//!            │
//!            └──> Picture ──> View ──> text for the terminal
//! ```
//!
//! **How a change survives everything:** nothing here can fail in a way that ends the program. The
//! large things, which are the text, the changes and the cut lines, report missing memory. For
//! the small ones, 1 MiB always stays free.
#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::as_conversions,
        clippy::missing_docs_in_private_items
    )
)]

extern crate alloc;

pub mod editor;
mod history;
mod program;
pub mod session;
pub mod shape;
mod store;
pub mod text;
pub mod view;

pub use program::{Signals, edit};
