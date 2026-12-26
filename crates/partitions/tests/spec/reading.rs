//! Disks that fail, lie or change, and how much is read.

use partitions::Reason;

use crate::disk::{Disk, Failure};
use crate::table::{Entry, Table};
use crate::{BOTH, SECTOR_SIZES, check_none, find};

/// "A disk that it cannot use, or an error while it reads the table": the disk is left alone,
/// whichever read has failed. The reason says so.
#[test]
fn every_read_that_fails_is_reported() {
    for sector_size in SECTOR_SIZES {
        // Its list needs 32 reads of 4,096 bytes.
        let mut large = Table::new(sector_size, 16_384, 1024, 128);
        *large.entry(1023) = Entry::ours(8_192, 8_199);
        for table in [
            Table::smallest(sector_size),
            Table::usual(sector_size),
            large,
        ] {
            for wanted in BOTH {
                let mut good = table.disk();
                assert!(find(&mut good, wanted).is_some());
                // Two sectors and a list are at least three reads.
                assert!(good.calls >= 3);
                for call in 0..good.calls {
                    let mut disk = table.disk();
                    disk.fails_at = Some(call);
                    match partitions::find(&mut disk, wanted) {
                        Err(Reason::Read(failure)) => {
                            assert_eq!(failure, Failure::Broken(call));
                        }
                        other => panic!("{other:?} after read {call} has failed"),
                    }
                }
            }
        }
    }
}

/// "`find` … reads each sector at most a small, fixed number of times", also if the table asks for
/// much more. [`Disk::check_reads`] counts them after every search in all tests.
#[test]
fn a_table_cannot_ask_for_endless_reads() {
    for sector_size in SECTOR_SIZES {
        // The largest list that counts is read, and that is the most.
        let mut table = Table::new(sector_size, u64::MAX, 1024, 512);
        for place in 0..1024 {
            let first = (place + 1) * 10_000;
            *table.entry(place as usize) = Entry::marked(place as u32, first, first + 7);
        }
        check_none(&table);
        let named = table.entries[1000];
        assert!(find(&mut table.disk(), crate::partition(named.id)).is_some());
        // Nothing behind the header is read for these.
        for (entries, entry_size) in [
            (u32::MAX, 128),
            (u32::MAX, u32::MAX),
            (1025, 512),
            (1024, u32::MAX),
            (1, 1 << 31),
        ] {
            table.header.entries = entries;
            table.header.entry_size = entry_size;
            table.header.first_usable = 1 << 60;
            table.header.last_usable = 1 << 61;
            for wanted in BOTH {
                let mut disk = table.disk();
                assert_eq!(find(&mut disk, wanted), None);
            }
        }
    }
}

/// "`find` never panics, whatever the disk returns", also with a disk of a few sectors. A sector
/// that the disk does not have cannot be read.
#[test]
fn tiny_disks_have_no_partition() {
    for sector_size in SECTOR_SIZES {
        let table = Table::smallest(sector_size);
        for count in 0..table.count {
            let mut disk = table.disk();
            disk.count = count;
            disk.contents.retain(|sector, _| *sector < count);
            for wanted in BOTH {
                assert_eq!(find(&mut disk.clone(), wanted), None, "{count} sectors");
            }
        }
    }
}

/// "A **sector** is the unit of the disk, 512 or 4,096 bytes."
#[test]
fn other_sizes_of_sectors_do_not_count() {
    for sector_size in [
        0,
        1,
        128,
        256,
        511,
        513,
        520,
        1024,
        2048,
        4095,
        4160,
        8192,
        u32::MAX,
    ] {
        let mut disk = Table::usual(512).disk();
        disk.sector_size = sector_size;
        // Nothing may be read, because the test would not know what.
        disk.contents.clear();
        for wanted in BOTH {
            let mut disk = disk.clone();
            assert!(
                partitions::find(&mut disk, wanted).is_err(),
                "{sector_size}"
            );
        }
    }
}

/// Full of the same byte.
#[test]
fn a_disk_full_of_one_byte_has_no_partition() {
    for sector_size in SECTOR_SIZES {
        for byte in [0, 1, 0x55, 0xaa, 0xee, 0xff] {
            let mut disk = Disk::new(sector_size, 2_000);
            for sector in 0..2_000 {
                disk.write(sector, &vec![byte; sector_size as usize]);
            }
            for wanted in BOTH {
                assert_eq!(find(&mut disk.clone(), wanted), None);
            }
        }
    }
}

/// "A disk whose contents change between two reads can give a wrong answer, but no panic and no
/// partition that lies outside of the disk."
#[test]
fn a_disk_that_changes_gives_no_partition_outside_of_it() {
    for sector_size in SECTOR_SIZES {
        let good = Table::usual(sector_size);
        let (block, end) = (good.block(), good.count);
        let mut others = vec![];
        for (first, last) in [
            (0, u64::MAX),
            (0, end),
            (100 * block, end),
            (end, end + block - 1),
            (1 << 63, u64::MAX),
            (2_000 * block, 1_999 * block),
            (u64::MAX, 0),
            (u64::MAX / block * block, u64::MAX),
        ] {
            let mut table = good.clone();
            table.entries[1].first = first;
            table.entries[1].last = last;
            others.push(table);
        }
        // Another header, which calls more usable than there is, and one with a longer list.
        let mut table = good.clone();
        table.entries = vec![Entry::ours(0, u64::MAX - 1)];
        table.header.first_usable = 0;
        table.header.last_usable = u64::MAX;
        others.push(table);
        let mut table = good.clone();
        table.header.entries = u32::MAX;
        table.header.entry_size = u32::MAX;
        table.header.list = u64::MAX;
        others.push(table);
        for other in others {
            for (before, after) in [(&good, &other), (&other, &good)] {
                for call in 0..20 {
                    for wanted in BOTH {
                        let mut disk = before.disk();
                        disk.change = Some((call, after.disk().contents));
                        if let Some(found) = find(&mut disk, wanted) {
                            assert!(found.first_sector <= found.last_sector, "{found:?}");
                            assert!(found.last_sector < end, "{found:?}");
                        }
                    }
                }
            }
        }
    }
}
