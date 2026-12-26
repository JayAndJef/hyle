//! Tests of `kcore::text`, against `docs/spec/kernel-text.md`. They were written from that
//! page, without looking at the code.
//!
//! - `remembered` is about the last lines of the kernel, and compares them with a list on
//!   paper.
//! - `screens` is about the rules for screens, where a character goes, and the font.
//! - `stopped` is about the picture of a stopped computer. It has the example of the page
//!   character by character, each row of the table, and a second way to build the picture.
//!
//! These tests cannot see what the `kernel` crate does: that it draws white on black, clears
//! the screen, moves the text up, waits with `sfence`, checks rule 6, and leaves the screen
//! alone while programs run.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a helper that fails must stop the test"
)]

mod remembered;
mod screens;
mod stopped;

use proptest::test_runner::Config;

/// How many random cases a test tries.
fn config(cases: u32) -> Config {
    Config {
        cases: if cfg!(miri) { 2 } else { cases },
        failure_persistence: None,
        ..Config::default()
    }
}

/// What the kernel draws for a character: itself, or `?` if it is not from space to `~`.
fn shown(character: u8) -> u8 {
    if (b' '..=b'~').contains(&character) {
        character
    } else {
        b'?'
    }
}

/// Which of the examples in a long list a test tries: all of them, but under Miri, which is
/// some hundred times slower, only each `count`th.
fn every(count: usize) -> usize {
    if cfg!(miri) { count } else { 1 }
}
