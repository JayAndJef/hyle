//! The server for USB sticks. It makes files out of a stick with the file system FAT, as
//! `docs/spec/stick.md` says. `docs/design/stick.md` follows one write on its way to the stick.
//!
//! Each layer knows only the one below it:
//!
//! | Module | Does |
//! |---|---|
//! | `front` | Answers the clients: orders for the drivers, jobs from the file server. It only remembers |
//! | `pump` | The only place that waits and takes messages, while the work goes on |
//! | `watch` | The time, the alarm at `clock`, and the date |
//! | `host` | What the work needs from these three, as a trait |
//! | `work` | The life of a stick: getting ready, jobs, marking it as clean, and the end |
//! | `jobs` | Every job of the file server, with the library for FAT |
//! | `names` | Which entry of a folder a name means, and which names can be made |
//! | `time` | Dates of FAT |
//! | `storage` | What the library sees of the stick |
//! | `sectors` | Keeps sectors in RAM, and joins writes |
//! | `borders`, `boot` | Finds the file system, and knows its first and last sector |
//! | `disk` | The commands, and what happens if one fails |
//! | `command` | The bytes of each command. Only here can a write be built, and only inside of the borders |
//! | `transport` | One attempt to carry out a command: three transfers |
//! | `line` | Orders for the driver, as a trait |
//! | `trouble`, `number` | Text for the log, and small helpers |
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
mod command;
mod disk;
mod front;
mod host;
mod jobs;
mod line;
mod names;
mod number;
mod pump;
mod sectors;
mod storage;
mod time;
mod transport;
mod trouble;
mod watch;
mod work;

// The stick on paper belongs to the tests in `tests/`, where this has another path.
#[cfg(test)]
use line as api;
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

pub use front::{ALARM, Front, GONE, Listeners};
pub use host::{Device, Host, Release, Work};
pub use jobs::{Finding, Job};
pub use line::{Done, Line, Lost, ORDER_LIMIT, Order};
pub use pump::Pump;
pub use trouble::Trouble;
pub use watch::{Time, Watch};
pub use work::work;
