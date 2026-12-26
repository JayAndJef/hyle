//! Tests of the mark for untrusted programs, against `docs/spec/untrusted-programs.md` and what
//! the other pages say about it. They were written from these pages, without looking at the code.
//!
//! - `model` is the page as a program: which Threads are marked, and whether another one has run
//!   since. `paper` is a processor on paper, which learns guesses from everybody who runs. It
//!   checks rule 32, and knows nothing about the moments that the page names.
//! - `marks`, `moments` and `errors` have one test for each statement, with results by hand.
//! - `sequences` compares random programs with the model and the paper processor.
//! - `reasons` has the table "If the processor cannot do this".
//! - `mistakes` shows that each mistake in `pretend::Mistake` is noticed.
//!
//! **After every single entry into the kernel**, the harness in `os` asks what the kernel says
//! about the Thread that it has chosen: whether the processor must forget its guesses first, and
//! whether the Thread is marked. The model must say exactly the same, so the processor forgets
//! not once too few and not once too many.
//!
//! These tests cannot see what the `kernel` crate does with the answers: that it forgets at the
//! entry, before its first jump, and clears the buffers at the exit. Nor can they see that a
//! processor really forgets.
//!
//! `booted` is the core as a computer with a first program. `pretend` is a stand-in: the same
//! core, but the marks and the moments are its own. Each test runs on it first, which shows that
//! the test makes sense. `real` then connects the tests with the core itself.
//!
//! `KCORE_CASES` sets how many random sequences run, and `KCORE_SEED` repeats a single one.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a helper that fails must stop the test"
)]

#[path = "../common/machine.rs"]
#[expect(dead_code, reason = "only the format of x86-64 is needed here")]
mod machine;
#[path = "../common/mem.rs"]
mod mem;

mod booted;
mod errors;
mod marks;
mod mistakes;
mod model;
mod moments;
mod numbers;
mod os;
mod paper;
mod pretend;
mod processor;
mod real;
mod reasons;
mod sequences;
