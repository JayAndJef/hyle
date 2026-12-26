//! Reads the table of the partitions on a disk (GPT), and says which partition Hyle may use, as
//! `docs/spec/partitions.md` specifies it.
//!
//! **In doubt, there is none.** What [`find()`] returns is all that the driver of the disk writes
//! to, and the disk can belong to other systems too. So each rule of the page must hold.
//!
//! [`list()`] is for USB sticks, whose partitions belong to other systems. It checks the same rules
//! for the table, but returns all partitions, whatever their type.
//!
//! **No disk can make this crate panic,** whatever it returns. The crate needs one buffer with
//! 4,096 bytes on the stack and no other memory. It reads the first two sectors once, and the
//! list of partitions twice: first to find the partition, then to compare it with all others.
//!
//! | File | Has |
//! |---|---|
//! | `src/id.rs` | The numbers of disks, partitions and types |
//! | `src/table.rs` | The rules for the whole table |
//! | `src/find.rs` | The rules for a partition, and the search |
//! | `src/reason.rs` | Why there is none |
//! | `src/checksum.rs` | The checksum of a GPT |
//!
//! # Examples
//! ```
//! use partitions::{Id, Reason, Sectors, Wanted, find};
//!
//! /// A disk on which nobody has written anything.
//! struct Empty;
//!
//! impl Sectors for Empty {
//!     type Error = ();
//!
//!     fn sector_size(&self) -> u32 {
//!         512
//!     }
//!
//!     fn count(&self) -> u64 {
//!         2_048
//!     }
//!
//!     fn read(&mut self, _first: u64, bytes: &mut [u8]) -> Result<(), ()> {
//!         bytes.fill(0);
//!         Ok(())
//!     }
//! }
//!
//! let id = Id::parse("1b4e28ba-2fa1-41d2-883f-0016d3cca427").unwrap();
//! let reason = find(&mut Empty, Wanted::Partition(id)).unwrap_err();
//! assert_eq!(reason.to_string(), "sector 0 has no table");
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

mod checksum;
mod find;
mod id;
mod reason;
mod table;

pub use find::{Listed, Partition, Wanted, find, list};
pub use id::{HYLE, Id};
pub use reason::Reason;

/// How many bytes [`Sectors::read`] reads at most.
const PIECE: usize = 4_096;

/// Reads sectors of a disk.
pub trait Sectors {
    /// Why a sector cannot be read.
    type Error;

    /// Returns the size of a sector, which is 512 or 4,096 bytes.
    fn sector_size(&self) -> u32;

    /// Returns how many sectors the disk has.
    fn count(&self) -> u64;

    /// Reads whole sectors. `bytes` is a multiple of a sector long, and at most 4,096.
    ///
    /// # Errors
    /// If the disk does not return them. Then the search ends with [`Reason::Read`].
    fn read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), Self::Error>;
}
