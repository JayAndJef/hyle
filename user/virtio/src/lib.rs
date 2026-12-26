//! What all drivers for virtio devices have in common: finding the registers, and getting a
//! device ready. The programs `disk` and `virtio-net` add the part that knows one kind of device.
//!
//! | File | Has |
//! |---|---|
//! | `src/device.rs` | [`Device`]: the reset, the features, the interrupt, and switching queues on |
//! | `src/hardware.rs` | The traits [`Hardware`] and [`Page`]: what a test imitates of the device |
//! | `src/layout.rs` | [`Kind`], and finding the registers from the list of capabilities in the settings |
//! | `src/registers.rs` | Reaching the registers, Page by Page |
//! | `src/trouble.rs` | [`Trouble`]: what can go wrong here |
//! | `src/program.rs` | The parts of [`Hardware`] that are the same in every program |
//!
//! **What lies in a queue is not here,** because a request to a disk and a packet have little in
//! common. Each driver has a queue of its own.
//!
//! The tests are those of the drivers. Everything about the device comes from the specification
//! "Virtual I/O Device (VIRTIO) Version 1.2".
#![no_std]
#![forbid(unsafe_code)]

mod device;
mod hardware;
mod layout;
pub mod program;
mod registers;
mod trouble;

pub use device::{ACCESS_PLATFORM, Addresses, Device, Notify, VERSION_1};
pub use hardware::{Hardware, Page};
pub use layout::Kind;
pub use trouble::Trouble;
