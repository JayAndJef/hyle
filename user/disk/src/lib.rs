//! The driver for virtio disks. Together with the crates [`block_server`] and [`virtio`], it is the
//! program `disk`, as `docs/spec/disk.md` specifies it.
//!
//! | File | Has |
//! |---|---|
//! | `src/driver.rs` | [`Virtio`]: getting the device ready, and its requests |
//! | `src/hardware.rs` | The trait [`Hardware`]: what a test imitates of the outside |
//! | `src/queue.rs` | The RAM through which the driver and the device talk about requests |
//! | `src/trouble.rs` | [`Trouble`]: what can go wrong, for the log |
//! | `src/settings.rs` | The words of the start page |
//! | `src/bin/server.rs` | The program, with the real device |
//! | `tests/server/` | Tests of the driver and of the whole server, for any system |
//! | `tests/spec/` | The same, by somebody who knew only the specifications |
//!
//! `docs/design/disk.md` explains how a block gets from the disk into a program. Everything about
//! the device comes from the specification "Virtual I/O Device (VIRTIO) Version 1.2".
#![no_std]
#![forbid(unsafe_code)]

mod driver;
mod hardware;
mod queue;
mod settings;
mod trouble;

pub use driver::Virtio;
pub use hardware::Hardware;
pub use settings::{Mistake, Settings};
pub use trouble::Trouble;

/// The whole server for a virtio disk. `H` is the device, `S` are the signals, and `C` is the
/// kernel, or their stand-ins in a test.
pub type DiskServer<H, S, C = runtime::calls::SystemCalls> =
    block_server::BlockServer<Virtio<H, C>, S, C>;
