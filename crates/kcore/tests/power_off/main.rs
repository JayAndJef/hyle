//! Tests of how `kcore::acpi` finds out how to switch a computer off, against
//! `docs/spec/abi.md`, "Switching off". They were written from that page, without looking at
//! the code.
//!
//! - `tables` builds the FADT, the DSDT and SSDTs byte by byte, and plays the kernel, which
//!   passes them on.
//! - `ports` is about the FADT, and `numbers` about the definitions of `_S5_`. They have one
//!   test for each statement, with results by hand.
//! - `damaged` is about tables whose bytes do not add up to 0, and about a missing DSDT.
//! - `paper` is the page a second time: it takes the same bytes and decides for itself.
//! - `random` compares both on random tables and on slightly damaged ones, and shows that no
//!   bytes at all make the kernel panic.
//!
//! These tests cannot see how the `kernel` crate finds the tables. Nor can they see that a real
//! computer switches off.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

mod damaged;
mod numbers;
mod paper;
mod ports;
mod random;
mod tables;

/// Which of the examples in a long list a test tries: all of them, but under Miri, which is
/// some hundred times slower, only each `count`th.
fn every(count: usize) -> usize {
    if cfg!(miri) { count } else { 1 }
}
