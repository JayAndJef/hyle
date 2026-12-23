//! Tests of `kcore` against `docs/spec`, written without looking at the code.
//!
//! - `rules` has one test for each statement of the specification.
//! - `sequences` runs random calls and compares every state with a model.
//! - `common` has the model and the harness.
//!
//! `KCORE_CASES` sets how many random sequences run. A failure prints its seed,
//! and `KCORE_SEED` repeats that run. Miri hides variables, so there each also
//! needs `MIRIFLAGS=-Zmiri-env-forward=<name>`.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a helper that fails must stop the test"
)]

mod common;
mod rules;
mod sequences;
