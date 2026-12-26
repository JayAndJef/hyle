//! Tests of the tools from the outside: each one runs in a program on paper, with servers on
//! paper.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod computer;
mod copying;
mod linux;
mod linux_texts;
mod listing;
mod little_memory;
mod log_lines;
mod long_paths;
mod no_reader;
mod old_lines;
mod others_on_paper;
mod printing;
mod removing;
mod renaming;
mod switching_off;
mod texts;
mod world;
