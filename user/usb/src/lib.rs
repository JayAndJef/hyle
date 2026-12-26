//! The driver for USB controllers with xHCI, and for the keyboards and sticks behind them. It is
//! the program `usb`, as `docs/spec/usb.md` and `docs/spec/usb-devices.md` specify it.
//!
//! | File | Has |
//! |---|---|
//! | `src/driver.rs` | [`Usb`]: events, commands, times, and the list of devices |
//! | `src/prepare.rs` | Getting one device ready, step by step |
//! | `src/hub.rs` | What the driver asks a hub that works |
//! | `src/sticks.rs` | The two servers for sticks, and their orders |
//! | `src/looked.rs` | When the driver has looked at everything that was there at the start |
//! | `src/device.rs`, `src/path.rs` | The states of a device, and where it is |
//! | `src/place.rs`, `src/pipe.rs`, `src/ring.rs` | The RAM for a device, its endpoints, and their queues |
//! | `src/controller.rs`, `src/registers.rs` | The registers: getting the controller ready, and its ports |
//! | `src/links.rs` | The ports of USB 3, whose connections can fail without a word |
//! | `src/layout.rs` | Finding the registers, from the settings of the device |
//! | `src/ram.rs` | The RAM that the controller can use too |
//! | `src/request.rs`, `src/descriptors.rs` | What the driver asks a device, and what that says about itself, checked |
//! | `src/speed.rs` | The speeds of devices, and the numbers that a controller has for them |
//! | `src/keys.rs`, `src/typing.rs` | What has changed between two reports, and telling the keyboard server |
//! | `src/hardware.rs` | The traits [`Hardware`] and [`Page`]: what a test imitates of the outside |
//! | [`clock`], `src/timer.rs` | The time of the program, from the crate `driver-clock`, and how long something may take |
//! | `src/log.rs`, `src/trouble.rs` | The lines of the log, and what can go wrong |
//! | `src/settings.rs`, `src/outcome.rs` | The words of the start page, and the codes for the end |
//! | `src/bin/server.rs` | The program, with the real controller |
//! | `tests/` | Tests for any system: `spec` from the specifications alone, `driver` and `clock.rs` |
//!
//! `docs/design/usb.md` explains how a key gets from the keyboard to the keyboard server,
//! and what happens with an order for a stick.
//! Everything about the controller and the devices comes from these specifications:
//!
//! - "eXtensible Host Controller Interface for Universal Serial Bus", revision 1.2, by Intel.
//! - "Universal Serial Bus Specification", revision 2.0.
//! - "Device Class Definition for Human Interface Devices", version 1.11.
//! - "Universal Serial Bus 3.2 Specification", revision 1.0.
//! - "Universal Serial Bus Mass Storage Class, Bulk-Only Transport", revision 1.0.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod controller;
mod descriptors;
mod device;
mod driver;
mod hardware;
mod hub;
mod keys;
mod layout;
mod links;
mod log;
mod looked;
mod outcome;
mod path;
mod pipe;
mod place;
mod prepare;
mod ram;
mod registers;
mod request;
mod ring;
mod settings;
mod speed;
mod sticks;
mod timer;
mod trouble;
mod typing;

pub use driver::{Usb, start};
pub use driver_clock as clock;
pub use hardware::{Hardware, Page, ServerSignals, Service, Signals};
pub use outcome::End;
pub use settings::{Mistake, Settings};
