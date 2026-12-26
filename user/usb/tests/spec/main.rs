//! Tests of the driver for USB controllers. They come from `docs/spec/usb.md`,
//! `docs/spec/usb-devices.md` and the public specifications of xHCI, USB, keyboards and sticks, and
//! were written before their author had read how the driver does it.
//!
//! | File | Has |
//! |---|---|
//! | `controller.rs` | A controller on paper. It stops the test if the driver breaks a rule of xHCI |
//! | `bus.rs` | Its ports, and hubs, keyboards and other devices behind them |
//! | `stick.rs` | What is special about a stick |
//! | `server.rs` | The server for devices, which gives orders |
//! | `world.rs` | Everything around the driver: the time, the log, the keyboard server |
//! | `watch.rs` | What must be so after every step: no server gets or sends bytes of the other one |
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod bus;
mod clearing;
mod controller;
mod devices;
mod ends;
mod hubs;
mod keyboards;
mod looked;
mod offers;
mod orders;
mod others;
mod pulled;
mod random;
mod random_sticks;
mod random_two;
mod server;
mod servers;
mod start;
mod stick;
mod two_ends;
mod two_offers;
mod two_orders;
mod usb3;
mod watch;
mod world;
