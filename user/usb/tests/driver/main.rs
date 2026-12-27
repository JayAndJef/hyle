//! Tests of the driver for USB on any system. The controller, the devices and the time are on
//! paper.
//!
//! | Module | Has |
//! |---|---|
//! | `paper` | The controller. It checks every access, entry and command, and can misbehave |
//! | `bus` | Keyboards, hubs and other devices, which can fail at each request |
//! | `world` | Everything around the driver: time, the clock, the keyboard server and the log |
//! | `getting_ready` | The controller at the start, and all reasons for an end |
//! | `devices` | New devices, hubs, and pulling something out at each moment |
//! | `configurations` | Long descriptions, and devices with several configurations |
//! | `addresses` | When the controller may forget a device whose port is still on |
//! | `errors` | Requests, reports and commands that fail or hang |
//! | `ports` | Ports of USB 3, whose connections can fail |
//! | `sticks` | Orders for sticks, and everything that can go wrong with them |
//! | `two_servers` | `usb-disks` and `usb-devices` together, and when the driver calls `looked` |
//! | `server` | A server for sticks, on paper |
//! | `typing` | Which calls a report leads to, and when a key comes again |
//! | `lies` | Descriptions, registers, settings and events with random contents |
//! | `random` | Long random sequences, compared with a model |
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "a test fails by panicking"
)]

mod addresses;
mod bus;
mod configurations;
mod devices;
mod errors;
mod getting_ready;
mod lies;
mod paper;
mod ports;
mod random;
mod server;
mod sticks;
mod two_servers;
mod typing;
mod world;
