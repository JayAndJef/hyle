//! Tests of `/usb` that know only `docs/spec/files.md` and `docs/spec/stick.md`. The server
//! `stick` is an imitation, whose jobs are finished when the test wants that.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::as_conversions,
    reason = "a test fails by panicking, and its names say what it does"
)]

mod paper_stick;
mod same;
mod tree;
mod waiting;
mod world;
