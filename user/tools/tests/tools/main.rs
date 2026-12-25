//! Tests of the tools from the outside: each one runs in a program on paper, with servers on
//! paper.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod computer;
mod copying;
mod files_on_paper;
mod linux;
mod listing;
mod long_paths;
mod others_on_paper;
mod printing;
mod removing;
mod renaming;
mod world;
