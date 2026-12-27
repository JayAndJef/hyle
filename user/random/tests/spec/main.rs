//! Tests of the service `random`. They come from `docs/spec/random.md` alone, and were written
//! before their author had read how the server does it.
//!
//! | File | Has |
//! |---|---|
//! | `paper.rs` | A processor on paper, and the page as a program: which source is good, and what each answer must be |
//! | `source.rs` | Which generator is used, and which one is refused |
//! | `answers.rs` | What the answers come from |
//! | `service.rs` | The messages |
//!
//! The instruction `CPUID`, the text in the log and the code 2 are in the program around the
//! server, which runs only in Hyle. They are not tested here.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod answers;
mod paper;
mod service;
mod source;
