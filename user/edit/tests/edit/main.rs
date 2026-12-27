//! Tests of the editor from the outside.
//!
//! | File | Tries |
//! |---|---|
//! | `random.rs` | Long random sequences of keys, against the simple editor in `model.rs` |
//! | `memory.rs` | Texts of 16 MiB: how long a key takes, and what happens without enough memory |
//! | `keys.rs` | Every key and question, in the whole program with the real servers of `world.rs` |
//! | `saving.rs` | Opening and saving, and what happens if a request fails |
//! | `links.rs` | Files behind links, from the pages alone |
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod keys;
mod links;
mod memory;
mod model;
mod random;
mod saving;
mod world;
