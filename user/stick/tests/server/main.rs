//! Tests of the server for sticks on any system. The stick, the driver and the time are on paper.
//!
//! | Module | Has |
//! |---|---|
//! | `paper` | The stick. It checks every order against the standards, and can misbehave |
//! | `image` | File systems from `mkfs.fat`, tables of partitions, and the check with `fsck.fat` |
//! | `table` | A stand-in for everything around the work: jobs in a row, and no clients |
//! | `finding` | Which devices the server uses, and where it finds the file system |
//! | `jobs` | Every job, with its errors |
//! | `names` | Upper and lower case, short names, and names that nobody can see |
//! | `storing` | What is on the stick when an answer comes, and the mark for "clean" |
//! | `trouble` | Sticks that misbehave at any order |
//! | `random` | Many jobs against a model, and damaged images |
//! | `world` | The whole server with a driver, the file server and a clock on paper |
//! | `serving` | What the clients see, also if they misbehave |
//!
//! **Every test also checks that no write leaves the file system,** because the stick on paper
//! does.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a test fails by panicking"
)]

/// The module `paper` is also a part of the library's own tests, where this has another path.
use stick as api;

mod finding;
mod image;
mod jobs;
mod names;
mod paper;
mod random;
mod serving;
mod storing;
mod table;
mod trouble;
mod world;
