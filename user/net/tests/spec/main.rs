//! Tests that somebody has written who has not seen the server, only `docs/spec/network.md` and
//! the pages next to it.
//!
//! The other computers are written by hand from the RFCs, and not with the library that the server
//! uses. So a mistake of that library cannot hide on both sides. A judge looks at every packet of
//! `net`, also in tests that ask for something else.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod judge;
mod lan;
mod wire;
mod world;

mod cards;
mod connect;
mod dbg;
mod dhcp;
mod names;
mod pings;
mod requests;
mod streams;
mod times;
