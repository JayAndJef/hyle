//! Tests for `virtio-net` that follow `docs/spec/network-cards.md` and the specification of
//! virtio, and not the code of the driver. Whoever wrote them had not read it.
//!
//! The card and `net` on paper are strict: they panic as soon as the driver breaks a rule. So
//! most tests only say what happens, and what has to come out at the end.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod cable;
mod card;
mod ends;
mod lies;
mod net;
mod random;
mod ready;
mod receive;
mod send;
mod server;
mod settings;
mod world;
