//! What all disk servers have in common, as `docs/spec/disk.md` specifies it. The programs `disk`
//! and `nvme` add the part that knows one kind of disk: a [`Driver`].
//!
//! | File | Has |
//! |---|---|
//! | `src/server.rs` | [`BlockServer`]: what clients ask, and when they get their answers |
//! | `src/places.rs` | The eight places in the buffer, and what is in progress at each |
//! | `src/disk.rs` | [`Disk`]: whether the disk works, needs a reset, or is lost |
//! | `src/driver.rs` | [`Driver`]: what a second kind of disk has to bring |
//! | `src/ram.rs` | The RAM for the device, and copying in and out |
//! | `src/patience.rs` | [`Patience`]: waiting for the disk, but not for ever |
//! | `src/signals.rs` | [`Signals`]: the Notification and the counter, which a test imitates |
//! | `src/program.rs` | What the programs have in common, with the feature `program` |
//! | `src/mischief.rs` | What the server does wrong for the test of the whole system |
//!
//! Only `src/program.rs` makes system calls. The tests are in `user/disk/tests`, with a virtio disk on
//! paper.
//!
//! # Layers
//! ```text
//! client ── BlockServer ── Disk ── Driver ── the device
//!           places,        state,  queues and
//!           answers        times   registers
//! ```
//!
//! # How it waits
//! The server begins commands, and sleeps in its loop until something wakes it. So its client can
//! begin the next request while the disk still works on others. An answer that must wait is kept
//! until then. After each request and each signal, the server does the same:
//!
//! 1. It asks the driver which commands have ended.
//! 2. If one has taken too long, it begins a reset, and all of them fail.
//! 3. It answers every `finish`, `flush` and `buffer` that need not wait any more.
//! 4. It sets the alarm for the time that ends first.
//!
//! | Signal | Means |
//! |---|---|
//! | [`INTERRUPT`] | A command has perhaps ended. The server allows the next interrupt first, and looks then. So it misses none |
//! | [`ALARM`] | A time is perhaps over. It checks that |
//! | [`GONE`] | Its client or `clock` has ended. It asks which one |
//!
//! It waits outside of the loop only in two cases:
//!
//! - **Getting ready.** Without a disk, there is nothing else to do. All signals of the server
//!   arrive at one Notification, and whoever waits takes all of them. So [`Patience`] remembers
//!   those that are for others.
//! - **Without a clock,** because nobody would wake it. It has answered the request then, and looks
//!   at the disk again and again until all commands have ended.
//!
//! [`Places`] and what belongs to it are public for `stick-disk`. It offers the same service, but
//! has no device with registers, so [`BlockServer`] does not fit it.
#![no_std]
#![forbid(unsafe_code)]

mod disk;
mod driver;
#[cfg(feature = "testing")]
mod mischief;
mod patience;
mod places;
#[cfg(feature = "program")]
pub mod program;
mod ram;
mod server;
mod signals;

pub use disk::Disk;
pub use driver::{
    Driver, Ended, Facts, Memory, NotReady, Order, PIECE_BLOCKS, TAGS, Tag, Trouble, Until, Wait,
};
pub use patience::{LONGEST_START, Patience, TIME_LIMIT};
pub use places::{Kind, Places, Progress, Taken};
pub use server::BlockServer;
pub use signals::{ALARM, GONE, INTERRUPT, Signals};
