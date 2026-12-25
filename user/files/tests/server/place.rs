//! Where the server keeps files in this suite: all in RAM. `tests/on_disk` runs the same tests
//! with another module of this name.

use files::NoDisk;

/// The files on a disk.
pub type Files = NoDisk;

/// Whether there is a disk.
pub const ON_DISK: bool = false;

/// Returns the files on a new disk, for a test that gives the server so many Pages.
pub const fn files(_: u64) -> Option<Files> {
    None
}

/// Returns the first number in the answer to `space` for this `limit`.
pub const fn pages(limit: u64) -> u64 {
    limit
}

/// Would check the disk.
pub const fn check() {}
