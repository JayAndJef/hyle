//! The archive: one file that holds several others, such as programs.
//!
//! `cargo xtask` writes it with [`write()`], and programs read it with
//! [`Archive`]. `docs/spec/archive.md` specifies the format.
//!
//! No input can make this crate panic or read outside the bytes it was given.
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

use core::cmp::Ordering;

mod reader;
mod writer;

pub use reader::{Archive, Damaged};
pub use writer::{WriteError, size, write};

/// The first number of every archive: "hyleA" and the version of the format.
pub const FORMAT: u64 = 0x6879_6c65_4100_0002;

/// The most files that an archive can hold, together with the links.
pub const MAX_FILES: usize = 4096;

/// The most characters that a name can have.
pub const MAX_NAME: usize = 255;

/// The most bytes that the target of a link can have.
pub const MAX_TARGET: usize = 1024;

/// Every file starts at a multiple of this, which is the size of a Page.
pub const ALIGNMENT: usize = 4096;

/// The size of the header: [`FORMAT`], the number of files, and the size of all names.
const HEADER: usize = 24;

/// The size of an entry: where the file starts, its length, the length of its name, and what
/// it is.
const ENTRY: usize = 24;

/// What is stored under a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contents<'a> {
    /// A file with these bytes.
    File(&'a [u8]),
    /// A link to this path.
    Link(&'a str),
}

impl<'a> From<&'a [u8]> for Contents<'a> {
    fn from(bytes: &'a [u8]) -> Self {
        Self::File(bytes)
    }
}

impl<'a> Contents<'a> {
    /// Returns the bytes as the archive stores them.
    const fn bytes(self) -> &'a [u8] {
        match self {
            Self::File(bytes) => bytes,
            Self::Link(target) => target.as_bytes(),
        }
    }

    /// Returns the number that an entry has for this kind.
    const fn kind(self) -> u32 {
        match self {
            Self::File(_) => 1,
            Self::Link(_) => 2,
        }
    }

    /// Returns whether a link has a target that is allowed. For a file, that is always so.
    fn is_valid(self) -> bool {
        match self {
            Self::File(_) => true,
            Self::Link(target) => {
                (1..=MAX_TARGET).contains(&target.len()) && !target.as_bytes().contains(&0)
            }
        }
    }
}

/// Returns where the entries of `count` files end, or `None` if that does not
/// fit into a `usize`.
fn end_of_entries(count: usize) -> Option<usize> {
    count.checked_mul(ENTRY)?.checked_add(HEADER)
}

/// Returns whether a file or a link can have this name.
fn is_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        // The graphic characters of ASCII are those from `!` to `~`.
        && name.bytes().all(|byte| byte.is_ascii_graphic() && byte != b':')
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// Checks names that come in the order of their bytes.
struct Names<'a> {
    /// The last one, or nothing at the start.
    last: &'a str,
    /// Which beginnings of the last name, the whole name too, are names themselves: `true` at
    /// the length of each. All names between `a` and `a/b` begin with `a`, so no other one can
    /// be the folder of the next name.
    beginnings: [bool; MAX_NAME + 1],
}

/// Why a name cannot follow the ones before it.
enum Misplaced {
    /// It is the same as the last one.
    Same,
    /// It belongs before the last one.
    Order,
    /// One of the names before it is that of a folder in which it lies.
    Folder,
}

impl<'a> Names<'a> {
    /// Before the first name.
    const NONE: Self = Self {
        last: "",
        beginnings: [false; MAX_NAME + 1],
    };

    /// Adds the next name.
    ///
    /// # Errors
    /// Says why it cannot be the next one.
    fn add(&mut self, name: &'a str) -> Result<(), Misplaced> {
        match self.last.cmp(name) {
            Ordering::Less => {}
            Ordering::Equal => return Err(Misplaced::Same),
            Ordering::Greater => return Err(Misplaced::Order),
        }
        let both = self.last.bytes().zip(name.bytes());
        let common = both.take_while(|(one, other)| one == other).count();
        let lengths = self.beginnings.iter_mut().enumerate();
        for (length, is_name) in lengths {
            *is_name &= length <= common;
        }
        let mut follows = name.bytes().zip(&self.beginnings);
        if follows.any(|(byte, is_name)| byte == b'/' && *is_name) {
            return Err(Misplaced::Folder);
        }
        if let Some(whole) = self.beginnings.get_mut(name.len()) {
            *whole = true;
        }
        self.last = name;
        Ok(())
    }
}
