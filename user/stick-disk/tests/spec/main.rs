//! Tests of the server for `/home` on a USB stick, by somebody who knew only the specifications:
//! `docs/spec/stick-disk.md`, `usb-devices.md`, `disk.md`, `partitions.md`, `stick.md` and
//! `protocol.md`.
//!
//! | Module | Has |
//! |---|---|
//! | `image` | What is on a stick: tables of partitions, right and wrong ones |
//! | `judge` | What every flush has promised, and every rule that must hold after each step |
//! | `stick` | A stick that checks each command, and can do nearly everything wrong |
//! | `driver`, `files` | The two kinds of clients |
//! | `world` | The kernel, the time, the clock and the log |
//! | The others | The tests, one module for each part of the page |
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod driver;
mod files;
mod image;
mod judge;
mod stick;
mod world;

mod cache;
mod clocks;
mod finding;
mod gone;
mod limits;
mod offers;
mod random;
mod serving;
mod settings;
mod storing;
mod trouble;
