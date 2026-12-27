//! Tests of the word `allow`, written from `docs/spec/shell.md` alone, without a look at the code
//! of the shell.
//!
//! What a program may do with the network is what the shell has allowed it at the root program.
//! So each test runs a line, and compares the names of services that each new program has got.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

mod grants;
mod lines;
mod random_lines;
mod refused;
#[path = "../shell/stand_ins.rs"]
#[expect(dead_code, reason = "the other tests of the shell need more of it")]
mod stand_ins;
#[path = "../shell/tools.rs"]
mod tools;
mod view;
