//! Tests of the server for sticks, by somebody who knew only the specifications:
//! `docs/spec/stick.md`, `docs/spec/usb-devices.md`, "Bulk-Only Transport" 1.0, SCSI, and
//! Microsoft's description of FAT.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod client;
mod device;
mod driver;
mod fat;
mod images;
mod world;

mod clients;
mod cuts;
mod faults;
mod hostile;
mod jobs;
mod names;
mod random;
mod start;
mod tables;
