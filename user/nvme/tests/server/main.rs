//! Tests of the server for NVMe disks on any system. The disk, the clock and the time are on
//! paper.
//!
//! | Module | Has |
//! |---|---|
//! | `paper` | The disk. It checks every access and every command, and can lie |
//! | `gpt` | The table of the partitions on it |
//! | `world` | Everything around the server. Time passes only when it waits or looks |
//! | `getting_ready` | What the program does before it offers its service: which disks it uses, the reset, and the times |
//! | `serving` | The commands of a disk that is ready, and what happens if one goes wrong |
//! | `random_places` | Long random sequences with several requests in progress |
//! | `random_disks` | Disks, registers and settings with random contents |
//!
//! **Every test also checks that no write leaves the partition,** because the disk on paper
//! does.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "a test fails by panicking"
)]

mod getting_ready;
mod gpt;
mod paper;
mod random_disks;
mod random_places;
mod serving;
mod world;
