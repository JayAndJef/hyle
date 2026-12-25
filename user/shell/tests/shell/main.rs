//! Tests of the shell on any system.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod bash;
mod completion;
mod editor;
mod language;
mod replace;
mod view;
