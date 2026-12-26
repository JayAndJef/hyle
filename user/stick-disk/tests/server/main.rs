//! Tests of the server for `/home` on a stick, on any system. The sticks, the drivers, the file
//! server and the time are on paper.
//!
//! | Module | Has |
//! |---|---|
//! | `paper` | The stick, from the tests of `stick`. It checks every order against the standards |
//! | `gpt` | Tables of partitions, from the tests of `nvme` |
//! | `world` | Everything around the server, and what must hold in every test |
//! | `finding` | The search, and each line of the table with the decisions |
//! | `serving` | What the clients see, also when the stick is gone |
//! | `faults` | Every order goes wrong once, and cards change |
//! | `random` | Many requests with many faults |
//!
//! **Every test also checks these rules,** because the world does:
//!
//! - No write leaves the partition.
//! - A stick that was not chosen gets no write, and neither does any before the decision.
//! - No order has more than 10 seconds, and nobody waits for longer than 20.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a test fails by panicking"
)]

/// The stick on paper finds the orders under this name.
use stick_common as api;

mod faults;
mod finding;
#[path = "../../../nvme/tests/server/gpt.rs"]
mod gpt;
#[path = "../../../stick/tests/server/paper.rs"]
#[expect(dead_code, reason = "the tests of `stick` need more of it")]
mod paper;
mod random;
mod serving;
mod world;
