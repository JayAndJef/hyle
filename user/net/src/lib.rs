//! The server for the network: TCP/IP, addresses by DHCP, names by DNS, and `ping`.
//! `docs/spec/network.md` and `docs/spec/network-cards.md` specify it, and `docs/design/net.md`
//! follows a packet through it.
//!
//! | Module | Does |
//! |---|---|
//! | `server` | Answers programs and the driver of the card, and knows who waits for what |
//! | `sort` | Looks at each packet from outside first, and drops most of what nobody shall get |
//! | `connections` | The connections and listeners, their limits, and why each one has ended |
//! | `names` | Asks the name servers, and checks their answers |
//! | `pings` | Measures how long an answer takes |
//! | `dhcp` | Gets the own address, and keeps it |
//! | `stack` | The only part that lets the library `smoltcp` work, which carries out TCP |
//! | `neighbors` | Asks which card belongs to an address in this network |
//! | `queue` | The packets that wait for the driver |
//! | `refusals` | Corrects what the library says when it refuses a packet |
//! | `clock` | The time |
//!
//! **Nothing here believes a packet.** The library is made of code that others have written, so
//! everything goes through `sort` before it, and through `connections` after it.
//!
//! [`NetServer`] makes no system call by itself, so all of it is tested on any system. The program
//! around it is in `src/bin/server.rs`.
#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::missing_docs_in_private_items
    )
)]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod clock;
mod connections;
mod dhcp;
mod names;
mod neighbors;
mod number;
mod pings;
mod queue;
mod refusals;
mod server;
mod sort;
mod stack;

pub use clock::{ALARM, Clock, GONE};
pub use server::{Listeners, NetServer, REPLIES};
