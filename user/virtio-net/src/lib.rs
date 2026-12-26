//! The driver for the network card of virtual computers. It is the program `virtio-net`, as
//! `docs/spec/network-cards.md` specifies it.
//!
//! | File | Has |
//! |---|---|
//! | `src/driver.rs` | [`Driver`]: what happens each time something wakes the program |
//! | `src/server.rs` | How far the driver is with the server `net` |
//! | `src/ready.rs` | [`start`] and [`reset`]: getting the card ready |
//! | `src/queue.rs` | The RAM through which packets go to the card and come from it |
//! | `src/hardware.rs` | The trait [`Hardware`]: what a test imitates of the outside |
//! | `src/trouble.rs`, `src/outcome.rs` | What can go wrong, and the codes for the end |
//! | `src/settings.rs` | The words of the start page |
//! | `src/bin/driver.rs` | The program, with the real card |
//! | `tests/driver/` | Tests for any system, with a card and a server on paper |
//!
//! Finding the registers and agreeing with the card is in the crate [`virtio`], because `disk` does
//! the same. `docs/design/virtio-net.md` explains how a packet gets through. Everything about the
//! card comes from the specification "Virtual I/O Device (VIRTIO) Version 1.2".
//!
//! # How a program uses it
//! ```text
//! let mut driver = start(&root, hardware)?;
//! let mut signals = Signals::default();
//! loop {
//!     signals = match driver.handle(signals)? {
//!         Next::Wait => what has woken the program,
//!         Next::Again => what has come already, without waiting,
//!         Next::Soon => nothing, after a short pause,
//!     };
//! }
//! ```
#![no_std]
#![forbid(unsafe_code)]

mod driver;
mod hardware;
mod outcome;
mod queue;
mod ready;
mod server;
mod settings;
mod trouble;

pub use driver::{Driver, Next};
pub use hardware::{Hardware, Signals};
pub use outcome::End;
pub use ready::{reset, start};
pub use settings::{Mistake, Settings};
