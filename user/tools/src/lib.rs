//! The tools in `/bin`, as `docs/spec/tools.md` specifies them.
//!
//! Each tool is a function that gets the [`Command`](runtime::command::Command) of its program
//! and the words with which it was called, and returns the result. A program in `src/bin/`
//! only calls it. So tests can run the tools on any system, with a stand-in for the servers.
//!
//! | Module | Has |
//! |---|---|
//! | `list` | [`ls`] |
//! | `print` | [`cat`] and [`echo`] |
//! | `copy` | [`cp`] |
//! | `rename` | [`mv`] |
//! | `remove` | [`rm`] |
//! | `folders` | [`mkdir`] |
//! | `looking` | [`ps`], [`free`] and [`df`] |
//! | `time` | [`date`] and [`sleep`] |
//! | `computer` | [`clear`], [`reboot`], [`shutdown`], [`crash`] and [`spin`] |
//! | `old_lines` | [`log`] |
//! | `search` | [`grep`] |
//! | `count` | [`wc`] |
//! | `ends` | [`head`] and [`tail`] |
//! | `sorting` | [`sort`] |
//! | `finding` | [`find`] |
//! | `network` | [`net`], [`ping`] and [`host`] |
//! | `fetching` | [`fetch`] |
//!
//! What they share:
//!
//! | Module | Has |
//! |---|---|
//! | `tool` | Options, messages, and the check whether all output has arrived |
//! | `output` | Collecting text before it is printed |
//! | `input` | Reading files and `stdin` piece by piece |
//! | `walk` | Going through folders with all that is in them |
//! | `tree` | Requests to the file server, also with paths that are too long for one |
//! | `path` | Taking paths apart |
//! | `calendar` | The date for a number of seconds |
//! | `table` | Text in columns |
//! | `address` | Addresses in the web, such as `http://example.org/a.txt` |
//! | `answer` | Reading the answer of a web server |
#![no_std]
#![forbid(unsafe_code)]
#![deny(
    clippy::indexing_slicing,
    clippy::as_conversions,
    clippy::missing_docs_in_private_items
)]

extern crate alloc;

mod address;
mod answer;
mod calendar;
mod computer;
mod copy;
mod count;
mod ends;
mod fetching;
mod finding;
mod folders;
mod input;
mod list;
mod looking;
mod network;
mod old_lines;
mod output;
mod path;
mod print;
mod remove;
mod rename;
mod search;
mod sorting;
mod table;
mod time;
mod tool;
mod tree;
mod walk;

pub use computer::{clear, crash, reboot, shutdown, spin};
pub use copy::cp;
pub use count::wc;
pub use ends::{head, tail};
pub use fetching::fetch;
pub use finding::find;
pub use folders::mkdir;
pub use list::ls;
pub use looking::{df, free, ps};
pub use network::{host, net, ping};
pub use old_lines::log;
pub use print::{cat, echo};
pub use remove::rm;
pub use rename::mv;
pub use search::grep;
pub use sorting::sort;
pub use time::{date, sleep};
