//! Tests of how `init` finds the disk for `/home`, written from `docs/spec/init.md` alone.
//!
//! These rules protect the disks of other systems. So the tests look for the ways in which a
//! reasonable programmer could get them wrong: a second try, a forgotten call, an order that
//! only matters when `pci` ends at the wrong moment.
//!
//! | File | Has |
//! |---|---|
//! | `computer.rs` | Disks, drivers and servers on paper, and a list of all that happens |
//! | `rules.rs` | What must be true in every such list, whatever the disks do |
//! | `which.rs` | Which disks are tried, and what is looked at |
//! | `driver.rs` | The driver of the chosen disk, before and after its first offer |
//! | `together.rs` | Two things at once, and an end at each moment |
//! | `random.rs` | Any computer, with a model that says which disk is right |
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
mod driver;
mod random;
mod rules;
mod together;
mod which;
