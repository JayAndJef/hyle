//! The settings of Hyle: two text files with one setting in each line, as
//! `docs/spec/settings.md` specifies them.
//!
//! | File | Read with | Gives |
//! |---|---|---|
//! | `/home/settings.conf` | [`user()`] | [`User`]: keyboard, font, colours, time zone and prompt |
//! | `system.conf` | [`system()`] | A [`Program`] for each program: priority, memory, time, ports and interrupts |
//! | `system.conf` | [`disk_partition()`] | Which partition `/home` is on |
//! | `system.conf` | [`uses_network()`] | Whether Hyle may use a network card |
//!
//! **A mistake never stops anything.** The first two functions always return a value for every setting,
//! and it is the one that is built in where the file has none or a wrong one. They pass each
//! [`Mistake`] to a function of the caller, which writes it to the log. Only a mistake in
//! `disk.partition` has a value of its own: [`DiskPartition::Wrong`]. The same goes for a file that
//! is ignored as a whole: [`DiskPartition::Unknown`].
//!
//! **No input can make this crate panic.** It asks for no memory at all: what it returns points
//! into the file. The number of mistakes has no other limit than the number of lines, 65,536, so
//! a caller that keeps them must have a limit of its own.
//!
//! | File here | Has |
//! |---|---|
//! | `src/lines.rs` | The format, which is the same for both files |
//! | `src/mistake.rs` | What can be wrong |
//! | `src/number.rs` | Reading a number |
//! | `src/user.rs` | The settings of the user |
//! | `src/system.rs` | The settings of the system, and the checks across several of them |
//! | `src/partition.rs` | The setting `disk.partition` |
//! | `src/network.rs` | The setting `network` |
//!
//! # Examples
//! ```
//! use settings::{Font, Layout};
//!
//! let file = b"keyboard = de\nfont = huge\nprompt = \"> \"\n";
//! let mut log = Vec::new();
//! let user = settings::user(file, |mistake| {
//!     log.push(mistake.in_file("/home/settings.conf").to_string());
//! });
//! assert_eq!(user.layout, Layout::De);
//! assert_eq!(user.font, Font::Auto);
//! assert_eq!(user.prompt, "> ");
//! assert_eq!(log, ["/home/settings.conf, line 2: wrong value"]);
//! ```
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

mod lines;
mod mistake;
mod network;
mod number;
mod partition;
mod system;
mod user;

pub use mistake::{InFile, Mistake, Reason};
pub use network::uses_network;
pub use partition::{DiskPartition, disk_partition};
pub use system::{Interrupts, MAX_TIME, Memory, Ports, Program, Share, system};
pub use user::{Colours, Font, Layout, User, user};

/// The most bytes that a file can have.
pub const MAX_FILE: usize = 65_536;

/// The most bytes that a line can have, without the 10 at its end and a 13 before that.
pub const MAX_LINE: usize = 1_024;

/// The most characters that a name can have.
pub const MAX_NAME: usize = 48;

/// The most bytes that the prompt can have.
pub const MAX_PROMPT: usize = 100;
