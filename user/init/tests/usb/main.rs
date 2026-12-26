//! Tests of how `init` starts the drivers for USB controllers, and what it does when they end.
//! They come from `docs/spec/init.md` alone, and were written before their author had read how
//! `init` does it.
//!
//! | File | Has |
//! |---|---|
//! | `computer.rs` | Controllers, a disk, drivers and servers on paper, and a list of all that happens |
//! | `rules.rs` | What must be true in every such list, whatever the controllers do |
//! | `start.rs` | Which controllers are used, and what each driver gets |
//! | `ends.rs` | Drivers that end in every way, and what `init` does then |
//! | `stick.rs` | The server for sticks, which is there only with a controller |
//! | `random.rs` | Any computer and any trouble, with a model that says who must run at the end |
//!
//! Every test goes through the rules, because [`Started`](computer::Started) checks them
//! whenever `init` has nothing to do. A computer stays in memory until the process ends, so a
//! test must not start thousands of them. Waiting is only a number and costs no time.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod computer;
mod ends;
mod random;
mod rules;
mod start;
mod stick;
