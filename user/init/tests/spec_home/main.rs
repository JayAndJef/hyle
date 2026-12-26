//! Tests of how `init` looks for `/home` on a USB stick, written from `docs/spec/init.md` and
//! `docs/spec/stick-disk.md` alone. Their author has not read how `init` does it.
//!
//! | File | Has |
//! |---|---|
//! | `computer.rs` | Disks, controllers, sticks and all programs on paper. `stick-disk` decides there as its page says |
//! | `history.rs` | All that has happened, as one list with times |
//! | `rules.rs` | What must be true in every such list, whatever happens |
//! | `model.rs` | Where `/home` must be, computed from the computer alone |
//! | `when.rs` | Every condition for the search, true and false |
//! | `start.rs` | The words, the permissions and the order of the starts |
//! | `clock.rs` | The 5 and the 25 seconds, and that nobody else waits |
//! | `ends.rs` | Programs that end, at each stage and at each moment |
//! | `later.rs` | Ends after `files` has started |
//! | `strict.rs` | That the rules notice mistakes, and that the random computers are not boring |
//! | `random.rs` | Any computer and any trouble, compared with the model |
//!
//! Every test goes through the rules, because [`Started`](computer::Started) checks them
//! whenever `init` has nothing to do. Waiting is only a number and costs no time.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod clock;
mod computer;
mod ends;
mod history;
mod later;
mod model;
mod random;
mod rules;
mod start;
mod strict;
mod when;
