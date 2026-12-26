//! The server for `/home` on a USB stick, as `docs/spec/stick-disk.md` says. It gives out orders to
//! the drivers for USB, and serves the blocks of one partition. `docs/design/stick-disk.md` follows
//! a write whose answer gets lost.
//!
//! | Module | Does |
//! |---|---|
//! | `front` | Answers the clients: the drivers, and the file server. It only remembers |
//! | `work` | The three parts of its life: looking at sticks, serving one, and having none any more |
//! | `search` | The result for each stick, and the decision |
//! | `cache` | Whether the chosen stick knows the command for its cache |
//! | `home` | The one place that reads, writes and stores blocks. It checks the table after each recovery |
//! | `borders` | Finds the partition. Without it, no command that writes can be built |
//! | `ledger` | What the next `flush` has to report |
//! | `settings`, `patient` | What `init` says, and finding a clock again |
//!
//! Below that is the crate [`stick_common`], as for the server `stick`.
//!
//! # For tests
//!
//! The library makes no system call. A test puts the server together from its parts, as
//! `src/bin/server.rs` does, and uses stand-ins for the kernel:
//!
//! 1. [`Settings::read`] reads the words of the start page. [`Useless::end`] says how the program
//!    ends if they are of no use.
//! 2. [`Front::new`] takes a [`Root`](runtime::root::Root), a slot for the Notification of the
//!    server with the badge [`GONE`], 8 empty slots for the Notifications of the drivers, and the
//!    settings.
//! 3. [`Watch::new`] counts the time. [`Patient::new`] around it searches for a clock when there is
//!    none. Any other type with the trait [`Time`] fits too.
//! 4. [`Pump::new`] takes the front, the [`Slots`](runtime::server::Slots) with 2 Replies, the
//!    system calls, the time, and a function that writes a line to the log.
//! 5. [`work()`] runs until the program ends. It calls its second argument once, to offer `disk`.
//!    [`End::code`] is the code of the program.
//!
//! All messages arrive at one Endpoint: those of the protocol 15 from the drivers, and those of the
//! protocol 13 from the file server. A stand-in for the kernel ends [`work()`] by returning an error
//! from `recv`. Then the result is [`End::Stopped`] with this error.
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

mod borders;
mod cache;
mod front;
mod home;
mod ledger;
mod patient;
mod search;
mod settings;
mod work;

pub use front::Front;
pub use patient::Patient;
pub use settings::{Mistake, Settings, Useless};
pub use stick_common::{ALARM, GONE, Pump, Time, Watch};
pub use work::{End, work};
