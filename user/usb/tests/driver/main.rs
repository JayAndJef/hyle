//! Tests of the driver for USB on any system.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "a test fails by panicking"
)]

mod bus;
mod devices;
mod errors;
mod getting_ready;
mod lies;
mod paper;
mod random;
mod typing;
mod world;
