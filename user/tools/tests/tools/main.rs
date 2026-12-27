//! Tests of the tools from the outside: each one runs in a program on paper, with servers on
//! paper.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod computer;
mod copying;
mod fetching;
mod links;
mod links_exchanged;
mod links_random;
mod links_replaced;
mod linux;
mod linux_links;
mod linux_texts;
mod listing;
mod little_memory;
mod log_lines;
mod long_paths;
mod net_on_paper;
mod network;
mod no_reader;
mod old_lines;
mod on_stick;
mod others_on_paper;
#[path = "../../../files/tests/usb/paper_stick.rs"]
#[expect(dead_code, reason = "the tests of the file server need more of it")]
mod paper_stick;
mod printing;
mod removing;
mod renaming;
mod switching_off;
mod texts;
mod world;
