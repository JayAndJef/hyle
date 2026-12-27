//! Tests of the server for the network from the outside, as `docs/spec/network.md` and
//! `docs/spec/network-cards.md` specify it.
//!
//! The server runs in the real loop. The root program, the driver, `clock`, `random` and the other
//! computers are on paper. The time stands still unless a test lets it pass, so each test takes
//! only a moment.
//!
//! | Module | Tests |
//! |---|---|
//! | `card` | The driver: its requests, its card, its cable, and what it does wrong |
//! | `dhcp` | The own address, also from servers that lie |
//! | `names` | Names, also from servers that lie |
//! | `connections` | What goes over a connection, how it ends, and all time limits |
//! | `listening` | Connections from outside |
//! | `pings` | `ping` |
//! | `limits` | Rights and limits, and that nobody can take more |
//! | `ends` | When a program, `clock`, `random` or the driver ends |
//! | `hostile` | Packets of strangers that mean harm |
//! | `settled` | What the page says since the independent tests have found it unclear |
//! | `chaos` | Long random sequences of everything at once |
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod card;
mod chaos;
mod common;
mod connections;
mod dhcp;
mod ends;
mod hostile;
mod limits;
mod listening;
mod names;
mod outside;
mod pings;
mod settled;
