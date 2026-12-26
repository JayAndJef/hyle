//! What both servers for USB sticks have in common: the way from a command to the driver for USB
//! and back. `stick` makes files out of a stick with FAT, and `stick-disk` serves the blocks of a
//! partition for `/home`.
//!
//! Each layer knows only the one below it:
//!
//! | Module | Does |
//! |---|---|
//! | `disk` | [`Disk`] gets a stick ready, and repeats commands by itself. [`Attempts`] gives each one once |
//! | `command` | The bytes of each command. Only here can a write be built, and only inside of [`OwnSectors`] |
//! | `transport` | One attempt to carry out a command: three transfers |
//! | `line` | Orders for the driver, as a trait |
//! | `pump` | The only place that waits and takes messages, while the work goes on |
//! | `drivers` | Answers the drivers, and remembers their devices and orders |
//! | `watch` | The time, the alarm at `clock`, and the date |
//! | `trouble`, `number` | Text for the log, and small helpers |
//!
//! It makes no system call. The programs pass them in.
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

mod command;
mod disk;
mod drivers;
mod line;
pub mod number;
mod pump;
mod transport;
mod trouble;
mod watch;

pub use command::{Command, MOST_BYTES, Moves, OwnSectors, Span};
pub use disk::{
    Attempts, Demands, Disk, Era, Failed, MOST_RESETS, NotDone, READY_LIMIT, READY_STEP,
};
pub use drivers::{Device, Drivers, Ended, Key, Leave, News};
pub use line::{Done, Line, Lost, Order};
pub use pump::{Desk, Pump, Unlimited};
pub use transport::{Broken, Data, Status, Transport};
pub use trouble::Trouble;
pub use watch::{ALARM, GONE, Time, Watch};
