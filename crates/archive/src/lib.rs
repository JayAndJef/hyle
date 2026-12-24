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

mod reader;
mod writer;

pub use reader::{Archive, Damaged};
pub use writer::{WriteError, size, write};

/// The first number of every archive: "locOSA" and the version of the format.
pub const FORMAT: u64 = 0x6c6f_634f_5341_0001;

/// The most files that an archive can hold.
pub const MAX_FILES: usize = 256;

/// The most characters that the name of a file can have.
pub const MAX_NAME: usize = 24;

/// Every file starts at a multiple of this, which is the size of a Page.
pub const ALIGNMENT: usize = 4096;

/// The size of the header: [`FORMAT`] and the number of files.
const HEADER: usize = 16;

/// The size of an entry: the name, where the file starts, and its length.
const ENTRY: usize = 40;

/// Returns where the entries of `count` files end, or `None` if that does not
/// fit into a `usize`.
fn end_of_entries(count: usize) -> Option<usize> {
    count.checked_mul(ENTRY)?.checked_add(HEADER)
}

/// Returns `name` as an entry stores it, or `None` if no file can have it.
fn stored(name: &str) -> Option<[u8; MAX_NAME]> {
    let mut stored = [0; MAX_NAME];
    stored
        .get_mut(..name.len())?
        .copy_from_slice(name.as_bytes());
    // Without this, "a" and "a\0" would be stored in the same way.
    (name_in(&stored)? == name).then_some(stored)
}

/// Undoes [`stored`]. Returns `None` if the bytes break a rule about names.
fn name_in(stored: &[u8; MAX_NAME]) -> Option<&str> {
    let len = stored.iter().position(|byte| *byte == 0);
    let (name, rest) = stored.split_at_checked(len.unwrap_or(MAX_NAME))?;
    // The graphic characters of ASCII are those from `!` to `~`.
    let good = !name.is_empty()
        && name.iter().all(u8::is_ascii_graphic)
        && rest.iter().all(|byte| *byte == 0);
    if good {
        str::from_utf8(name).ok()
    } else {
        None
    }
}
