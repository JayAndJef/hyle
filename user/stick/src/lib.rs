//! The server for USB sticks. It makes files out of a stick with the file system FAT, as
//! `docs/spec/stick.md` says. `docs/design/stick.md` follows one write on its way to the stick.
//!
//! Each layer knows only the one below it:
//!
//! | Module | Does |
//! |---|---|
//! | `front` | Answers the clients: orders for the drivers, jobs from the file server. It only remembers |
//! | `host`, `pump` | What the work needs from the server around it |
//! | `work` | The life of a stick: getting ready, jobs, marking it as clean, and the end |
//! | `jobs` | Every job of the file server, with the library for FAT |
//! | `names` | Which entry of a folder a name means, and which names can be made |
//! | `time` | Dates of FAT |
//! | `storage` | What the library sees of the stick |
//! | `sectors` | Keeps sectors in RAM, and joins writes |
//! | `borders`, `boot` | Finds the file system, and knows its first and last sector |
//!
//! The way from there to the stick is in the crate [`stick_common`], because the server
//! `stick-disk` needs it too: the commands, the three transfers of each, the orders for the
//! driver, waiting, and the time.
//!
//! The library makes no system call, so all of it is tested on any system. The program around it
//! is in `src/bin/server.rs`.
#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::missing_docs_in_private_items
    )
)]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod boot;
mod borders;
mod front;
mod host;
mod jobs;
mod names;
mod pump;
mod sectors;
mod storage;
mod time;
mod work;

// The stick on paper belongs to the tests in `tests/`, where this has another path.
#[cfg(test)]
use stick_common as api;
#[cfg(test)]
#[path = "../tests/server/paper.rs"]
#[expect(
    dead_code,
    clippy::cast_possible_truncation,
    reason = "the tests from the inside use only a part"
)]
mod paper;
#[cfg(test)]
mod tests;

pub use front::{Front, Listeners};
pub use host::{Host, ORDER_LIMIT, Release, Work};
pub use jobs::{Finding, Job};
pub use stick_common::{ALARM, Device, Done, GONE, Line, Lost, Order, Pump, Time, Trouble, Watch};
pub use work::work;
