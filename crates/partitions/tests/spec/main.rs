//! Tests of the search for Hyle's partition, written from `docs/spec/partitions.md` alone. Above
//! each test is the sentence that it checks.
//!
//! | File here | Has |
//! |---|---|
//! | `table.rs` | A table in which a test can change one thing, and its checksums |
//! | `disk.rs` | A disk on paper, which counts what is read |
//! | `numbers.rs` | Numbers of 128 bits as text and as bytes |
//! | `which.rs` | "Which partition is used" |
//! | `unnamed.rs` | Empty entries, and bytes that the page does not name |
//! | `table_counts.rs` | "When the table counts" |
//! | `partition_counts.rs` | "When a partition counts" |
//! | `reading.rs` | Disks that fail, lie or change, and how much is read |
//! | `sfdisk.rs` | Tables that `sfdisk` has made |
//! | `model.rs` | The rules once more, written as plainly as possible |
//! | `random.rs` | Random tables, compared with the model |
#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "a helper that fails must stop the test"
)]

mod disk;
mod model;
mod numbers;
mod partition_counts;
mod random;
mod reading;
mod sfdisk;
mod table;
mod table_counts;
mod unnamed;
mod which;

use partitions::{Id, Partition, Wanted};

use disk::Disk;
use table::{Entry, Table};

/// The type of Hyle's partitions, as the page gives its bytes.
const MARK: [u8; 16] = [
    0x15, 0x51, 0xa4, 0x76, 0x9f, 0xa1, 0x7e, 0x44, 0xb7, 0x7c, 0x79, 0xa0, 0xb2, 0x78, 0xdb, 0x7c,
];

/// The type of a partition with files of Linux, `0fc63daf-8483-4772-8e79-3d69d8477de4`.
const LINUX: [u8; 16] = [
    0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4,
];

/// The number of the disk in all tests.
const DISK: [u8; 16] = *b"number of a disk";

/// The number of the partition of Hyle in most tests.
const OURS: [u8; 16] = *b"partition of us!";

/// Both sizes that a sector can have.
const SECTOR_SIZES: [u32; 2] = [512, 4096];

/// Asks for a partition by its number.
const fn partition(id: [u8; 16]) -> Wanted {
    Wanted::Partition(Id::from_bytes(id))
}

/// Asks for the marked partition of a disk.
const fn boot_disk(id: [u8; 16]) -> Wanted {
    Wanted::BootDisk(Id::from_bytes(id))
}

/// Both ways to ask for the partition of Hyle.
const BOTH: [Wanted; 2] = [partition(OURS), boot_disk(DISK)];

/// Looks for a partition, and returns only whether and where there is one.
fn find(disk: &mut Disk, wanted: Wanted) -> Option<Partition> {
    let found = partitions::find(disk, wanted).ok();
    disk.check_reads();
    found
}

/// Checks that this entry of the table is used.
#[track_caller]
fn check_used(table: &Table, wanted: Wanted, entry: &Entry) {
    let expected = Partition {
        disk: Id::from_bytes(table.header.disk),
        id: Id::from_bytes(entry.id),
        first_sector: entry.first,
        last_sector: entry.last,
    };
    let found = partitions::find(&mut table.disk(), wanted);
    let found = found.unwrap_or_else(|reason| panic!("{reason:?} for {wanted:?} in {table:?}"));
    assert_eq!(found, expected);
    // Once more, to look at how it was read.
    assert_eq!(find(&mut table.disk(), wanted), Some(expected));
}

/// Checks that no partition is used, whatever the reason.
#[track_caller]
fn check_unused(table: &Table, wanted: Wanted) {
    let found = find(&mut table.disk(), wanted);
    assert_eq!(found, None, "{wanted:?} in {table:?}");
}

/// Checks that the partition of Hyle is used, however somebody asks for it.
#[track_caller]
fn check_ours(table: &Table) {
    let mut marked = table.entries.iter().filter(|entry| entry.kind == MARK);
    let ours = marked.find(|entry| entry.id == OURS);
    let ours = ours.expect("the test has a partition of Hyle");
    for wanted in BOTH {
        check_used(table, wanted, ours);
    }
}

/// Checks that the partition of Hyle is not used, however somebody asks for it.
#[track_caller]
fn check_none(table: &Table) {
    for wanted in BOTH {
        check_unused(table, wanted);
    }
}
