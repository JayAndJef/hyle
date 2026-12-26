//! Tests of the driver for USB controllers. They come from `docs/spec/usb.md` and the public
//! specifications of xHCI, USB and keyboards, and were written before their author had read how
//! the driver does it.
//!
//! | File | Has |
//! |---|---|
//! | `controller.rs` | A controller on paper. It stops the test if the driver breaks a rule of xHCI |
//! | `bus.rs` | Its ports, and hubs, keyboards and other devices behind them |
//! | `world.rs` | Everything around the driver: the time, the log, the keyboard server |
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod bus;
mod controller;
mod devices;
mod ends;
mod hubs;
mod keyboards;
mod random;
mod start;
mod world;
