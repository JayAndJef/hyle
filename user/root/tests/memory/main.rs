//! Tests of the memory server, with the kernel on paper.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a helper that fails must stop the test"
)]

mod device_pages;
mod devices;
mod fake;
mod frames;
mod limited_devices;
mod pots;
mod sequences;
mod specification;
mod world;
