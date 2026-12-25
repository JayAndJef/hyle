//! Where the server keeps files in this suite: on a disk on paper. See the module of the same
//! name in `tests/server`.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::RefCell;

use files::DiskFiles;

use crate::check;
use crate::paper::Paper;
use crate::redox_disk::ServerDisk;

/// The files on a disk.
pub type Files = DiskFiles<ServerDisk<Paper>>;

/// Whether there is a disk.
pub const ON_DISK: bool = true;

/// How many blocks the server keeps back on small disks.
pub const KEPT: u64 = 256;

/// Returns how many blocks a disk for a test with this `limit` has. All but about 6 of the
/// first 525 are headers or kept back, so such a disk is full about as soon as the RAM.
const fn blocks(limit: u64) -> u64 {
    525 + 2 * limit
}

thread_local! {
    /// The last disk that [`files`] has made. Each test has its own Thread.
    static LAST: RefCell<Option<Paper>> = const { RefCell::new(None) };
}

/// Returns the files on a new disk, for a test that gives the server so many Pages.
pub fn files(limit: u64) -> Option<Files> {
    let disk = Paper::new(blocks(limit));
    LAST.set(Some(disk.clone()));
    Some(DiskFiles::open(disk, 64).unwrap())
}

/// Checks the last disk without the server. No stream may be open.
pub fn check() {
    LAST.with_borrow(|disk| assert_eq!(check::check(disk.as_ref().unwrap()), 0));
}

/// Returns the first number in the answer to `space` for this `limit`.
pub const fn pages(limit: u64) -> u64 {
    blocks(limit) - KEPT
}
