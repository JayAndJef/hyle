//! Tests of the server for pipes from the outside, as `docs/spec/pipes.md` and
//! `docs/spec/streams.md` specify it.
//!
//! The server runs in the real loop, with stand-ins for the kernel and for the root program.
//!
//! | Module | Tests |
//! |---|---|
//! | `examples` | The examples of the pages about pipes, step by step |
//! | `errors` | Every error, and which one counts first |
//! | `bytes` | What goes in comes out: order, sizes, several readers and writers |
//! | `waiting` | Who waits, for how long, and who comes first |
//! | `ends` | Everything that can happen to one end, and who hears of it at the other |
//! | `admissions` | Who becomes a user of a stream |
//! | `memory` | When the memory is used up, and when it comes back |
//! | `clients` | The functions of `runtime::streams`, against the server |
//! | `random` | Long random sequences, compared with the simple program in `model` |
//! | `junk` | Random messages |
//!
//! The requests are written with the numbers of the pages, and not with the types of the crate
//! `protocol`. So a mistake in those types would show too.
//!
//! **Where the pages leave an answer open,** a comment with the words "The page leaves open"
//! marks the place.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    reason = "a test fails by panicking"
)]

mod admissions;
mod bytes;
mod clients;
mod common;
mod ends;
mod errors;
mod examples;
mod junk;
mod memory;
mod model;
mod random;
mod waiting;
