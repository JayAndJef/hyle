//! The shell, as `docs/spec/shell.md` specifies it: it reads commands from a terminal and starts
//! programs.
//!
//! | File | Has |
//! |---|---|
//! | `src/language.rs` | Taking a line apart, or refusing it. It knows nothing of the system |
//! | `src/allow.rs` | The word `allow`, with the permissions behind it |
//! | `src/names.rs` | The names of commands that belong to bash, and those that are built in |
//! | `src/replace.rs` | Replacing `~`, `$?` and `*` in the words of a command |
//! | `src/editor.rs` | The line that is typed, and the lines before it |
//! | `src/view.rs` | Drawing this line in a terminal |
//! | `src/completion.rs` | What Tab does |
//! | `src/typing.rs` | Reading a line, with the three above |
//! | `src/running.rs` | Running a line: which pipelines run, and redirections |
//! | `src/pipeline.rs` | Running the programs of a pipeline: pipes, and waiting for the ends |
//! | `src/starting.rs` | Starting one program, with everything that it gets |
//! | `src/unix.rs` | What only Unix programs get, and Ctrl+C for them |
//! | `src/ending.rs` | What the end of a program means |
//! | `src/settings.rs` | Reading the words of the start page, and making the prompt |
//! | `src/built_in.rs` | `cd`, `pwd`, `echo`, `exit` and `help` |
//! | `src/bin/shell.rs` | The program around it |
//! | `tests/shell` | The tests, for any system |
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

mod allow;
mod built_in;
pub mod completion;
pub mod editor;
mod ending;
pub mod language;
pub mod names;
mod pipeline;
pub mod replace;
mod running;
mod settings;
mod starting;
mod typing;
mod unix;
pub mod view;

pub use allow::Permissions;
pub use ending::{CrashText, meaning};
pub use running::{Shell, Signals};
pub use settings::{Ignored, Settings};

use protocol::files::{
    DISK_FAILED, IS_A_FOLDER, NOT_A_FOLDER, OTHER_PLACE, PATH_TOO_LONG, TOO_MANY_LINKS,
};
use protocol::{Error, Failure};

/// The folder that `~` stands for.
pub const HOME: &str = "/home";

/// The folder with our own programs.
pub const PROGRAMS: &str = "/bin";

/// The folders with programs that can be called without a `/`, in the order in which the shell looks.
pub const FOLDERS: [&str; 2] = [PROGRAMS, "/usr/bin"];

/// Says in a few words why a request has failed.
const fn reason(failure: Failure) -> &'static str {
    let Failure::Error(error) = failure else {
        return "the server has sent a wrong answer";
    };
    match error {
        Error::NotFound => "not found",
        Error::NotAllowed => "not allowed",
        Error::AlreadyExists => "exists already",
        Error::LimitReached => "a limit is reached",
        Error::OutOfMemory => "there is not enough memory",
        Error::Gone => "the server has ended",
        // The shell only asks for this where it has an answer for it.
        Error::NotYet => "there is nothing yet",
        Error::InvalidArgument(_) => "not a valid name",
        Error::UnknownOperation => "the server cannot do this",
        Error::Other(_) => own_reason(error),
    }
}

/// Does the same for the errors that only the file server has.
const fn own_reason(error: Error) -> &'static str {
    // `match` cannot compare them, because their numbers are private.
    let number = error.number();
    if number == NOT_A_FOLDER.number() {
        "not a folder"
    } else if number == IS_A_FOLDER.number() {
        "is a folder"
    } else if number == protocol::files::FULL.number() {
        "there is no room for more files"
    } else if number == PATH_TOO_LONG.number() {
        "the path is too long"
    } else if number == DISK_FAILED.number() {
        "the disk does not work"
    } else if number == OTHER_PLACE.number() {
        "it is at another place, and must be copied"
    } else if number == TOO_MANY_LINKS.number() {
        "too many links lead to each other"
    } else {
        "an unknown error"
    }
}
