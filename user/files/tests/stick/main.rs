//! `/usb` as a program sees it, written from the pages about `files` and `stick` alone, before any
//! look at `tests/usb`.
//!
//! | Module | Has |
//! |---|---|
//! | `world` | The file server in its real loop, and programs that send it the numbers of the pages |
//! | `paper` | A `stick` on paper. It checks every job, and ends one only when the test says so |
//! | `tree` | The files of a stick, where upper and lower case do not differ |
//! | `presence` | When there is a `/usb`, and what happens when it goes |
//! | `queue` | Who waits, and who does not |
//! | `requests` | Every operation, and the order of its errors |
//! | `links` | Links that lead to a stick from elsewhere |
//! | `newer` | The operations of version 3 |
//! | `walls` | That no program reaches anything outside of its top folder |
//! | `random` | Several programs at once, compared with a simple model |
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod links;
mod newer;
mod paper;
mod presence;
mod queue;
mod random;
mod requests;
mod tree;
mod walls;
mod world;
