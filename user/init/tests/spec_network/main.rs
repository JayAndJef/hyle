//! Tests of how `init` starts the network, and what it does when a part of it ends. Also of `/usr`
//! and of what else Unix programs need. They come from `docs/spec/init.md`, `settings.md`,
//! `random.md`, `network-cards.md`, `files.md`, `copies.md` and `archive.md` alone, and were written
//! before their author had read how `init` does it.
//!
//! | File | Has |
//! |---|---|
//! | `computer.rs` | Cards, a disk, drivers and servers on paper, and a list of all that happens |
//! | `rules.rs` | What must be true in every such list, whatever the network does |
//! | `start.rs` | When Hyle uses a card, and that nobody waits for the network |
//! | `ends.rs` | `random`, `net` and the driver end in every way |
//! | `source.rs` | A processor without a good source of random numbers |
//! | `settings.rs` | `system.conf`: who gets the memory, the time, the interrupt and the priority |
//! | `moments.rs` | One or two ends at every single moment, and a refusal of each request |
//! | `random.rs` | Any computer and any trouble |
//! | `unix.rs` | `random` without a card, for Unix programs, and what each shell may do |
//! | `usr.rs` | What is in `/bin` and `/usr` |
//! | `room.rs` | How `files` divides its memory, and when `/usr` does not fit |
//! | `together.rs` | Any mixture of the last three, compared with a model |
//!
//! Every test goes through the rules, because [`Started`](computer::Started) checks them
//! whenever `init` has nothing to do. A computer stays in memory until the process ends, apart
//! from what is large. Waiting is only a number and costs no time.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod computer;
mod ends;
mod moments;
mod random;
mod room;
mod rules;
mod settings;
mod source;
mod start;
mod together;
mod unix;
mod usr;
