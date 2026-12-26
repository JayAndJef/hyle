//! "When a partition counts": three rules for a marked partition in a right table.

use crate::table::{Entry, Table};
use crate::{
    DISK, LINUX, OURS, SECTOR_SIZES, boot_disk, check_none, check_ours, check_unused, check_used,
    partition,
};

/// Rule 1: "Its last sector is not before its first one."
#[test]
fn its_last_sector_is_not_before_its_first() {
    // One sector is enough, if it has 4,096 bytes.
    let mut table = Table::usual(4096);
    table.entries[1] = Entry::ours(2_000, 2_000);
    check_ours(&table);
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        let first = table.entries[1].first;
        // In 64 bits, all of these have a very large size.
        for last in [first - 1, first - 2, first - table.block(), 1, 0] {
            table.entries[1].last = last;
            check_none(&table);
        }
    }
}

/// "… and both are usable."
#[test]
fn both_sectors_are_usable() {
    for sector_size in SECTOR_SIZES {
        let good = Table::usual(sector_size);
        let ours = good.entries[1];
        let mut table = good.clone();
        table.entries = vec![ours];
        table.header.first_usable = ours.first;
        table.header.last_usable = ours.last;
        check_ours(&table);
        table.header.first_usable = ours.first + 1;
        check_none(&table);
        table.header.first_usable = ours.last + 1;
        check_none(&table);
        table.header.first_usable = ours.first;
        table.header.last_usable = ours.last - 1;
        check_none(&table);
        // Before all usable ones, behind them, and around them.
        let block = table.block();
        table.header.first_usable = 2_100 * block;
        table.header.last_usable = 2_200 * block - 1;
        for (first, last) in [
            (2_000, 2_100),
            (2_000, 2_101),
            (2_199, 2_201),
            (2_200, 2_300),
            (2_000, 2_300),
        ] {
            table.entries = vec![Entry::ours(first * block, last * block - 1)];
            check_none(&table);
        }
        table.entries = vec![Entry::ours(2_100 * block, 2_200 * block - 1)];
        check_ours(&table);
    }
}

/// The table itself is never a part of a partition: a partition over the first or the second copy.
#[test]
fn a_partition_over_the_table_is_not_used() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        let end = table.count;
        let block = table.block();
        for (first, last) in [
            (0, end - 1),
            (0, 100 * block - 1),
            (0, u64::MAX),
            (100 * block, end - 1),
            (100 * block, end),
            (100 * block, u64::MAX),
            (end - block, end - 1),
            (end, end + block - 1),
        ] {
            table.entries = vec![Entry::ours(first, last)];
            check_none(&table);
        }
    }
}

/// Rule 2: "It shares no sector with any other partition of the table."
#[test]
fn it_shares_no_sector_with_another_one() {
    for sector_size in SECTOR_SIZES {
        let good = Table::usual(sector_size);
        let Entry { first, last, .. } = good.entries[1];
        let (start, end) = (good.header.first_usable, good.header.last_usable);
        for (other_first, other_last, is_free) in [
            // Next to it, on both sides.
            (start, first - 1, true),
            (last + 1, end, true),
            (first - 1, first - 1, true),
            (last + 1, last + 1, true),
            // One sector is shared.
            (start, first, false),
            (first, first, false),
            (last, last, false),
            (last, end, false),
            // Several are.
            (first - 1, first + 1, false),
            (last - 1, last + 1, false),
            (first, last, false),
            (first + 1, last - 1, false),
            (first + 5, first + 5, false),
            (first - 1, last + 1, false),
            (first, last + 1, false),
            (first - 1, last, false),
            // The other one can be anywhere, also where nothing is usable.
            (0, 0, true),
            (0, first - 1, true),
            (0, first, false),
            (0, u64::MAX, false),
            (last + 1, u64::MAX, true),
            (last, u64::MAX, false),
            (1 << 63, u64::MAX, true),
            (u64::MAX, u64::MAX, true),
        ] {
            let other = Entry::linux(1, other_first, other_last);
            for entries in [vec![other, good.entries[1]], vec![good.entries[1], other]] {
                let mut table = good.clone();
                table.entries = entries;
                if is_free {
                    check_ours(&table);
                } else {
                    check_none(&table);
                }
            }
        }
    }
}

/// "… with **any** other partition of the table": also with one that is far away in the list.
#[test]
fn every_place_of_the_list_is_compared() {
    let mut table = Table::usual(512);
    let ours = table.entries[1];
    for place in [0, 64, 127] {
        for other in (0..128).filter(|other| *other != place) {
            table.entries = vec![Entry::EMPTY; 128];
            table.entries[place] = ours;
            table.entries[other] = Entry::linux(1, ours.last, ours.last);
            check_unused(&table, partition(OURS));
            check_unused(&table, boot_disk(DISK));
        }
    }
    for sector_size in SECTOR_SIZES {
        for entry_size in [128, 256, 512] {
            for (place, other) in [(0, 1023), (1023, 0), (1022, 1023), (500, 1023), (1023, 31)] {
                let mut table = Table::new(sector_size, 16_384, 1024, entry_size);
                let last = 8_192 + table.block() - 1;
                *table.entry(place) = Entry::ours(8_192, last);
                *table.entry(other) = Entry::linux(1, last + 1, last + 1);
                check_used(&table, partition(OURS), &table.entries[place]);
                table.entry(other).first = last;
                check_none(&table);
            }
        }
    }
}

/// "… with any other partition": every type that is not empty makes one.
#[test]
fn a_partition_of_an_unknown_type_counts_too() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        let ours = table.entries[1];
        for byte in 0..16 {
            for value in [1, 0x80] {
                let mut other = Entry::linux(1, ours.last, ours.last + 1);
                other.kind = [0; 16];
                other.kind[byte] = value;
                table.entries = vec![ours, other];
                check_none(&table);
                table.entries[1].first += 1;
                check_ours(&table);
            }
        }
    }
}

/// "It shares no sector with any other partition": that goes for two marked ones too.
#[test]
fn two_marked_partitions_that_overlap_are_both_unused() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        let ours = table.entries[1];
        let mut other = Entry::marked(9, ours.first, ours.last);
        table.entries = vec![ours, other];
        check_none(&table);
        check_unused(&table, partition(other.id));
        other = Entry::marked(9, ours.last + 1, ours.last + table.block());
        table.entries[1] = other;
        check_used(&table, partition(OURS), &ours);
        check_used(&table, partition(other.id), &other);
    }
}

/// "A marked partition is used only if": mistakes among the others do not matter, if they share
/// nothing with it.
#[test]
fn two_others_that_overlap_change_nothing() {
    let mut table = Table::usual(512);
    table.entries[2] = Entry::linux(2, 100, 5_000);
    table.entries.push(Entry::linux(3, 5_000, 6_000));
    check_ours(&table);
}

/// "If the last sector of another one is before its first one, nobody knows what it covers, and no
/// partition of the disk is used."
#[test]
fn another_one_that_ends_before_its_start_spoils_the_disk() {
    for sector_size in SECTOR_SIZES {
        for place in [0, 2, 3, 32, 127] {
            let mut table = Table::usual(sector_size);
            let end = table.header.last_usable;
            for first in [1, 100, end, end + 10, 1 << 63, u64::MAX] {
                // Far away from the partition of Hyle, and as small as a mistake can be.
                *table.entry(place) = Entry::linux(9, first, first);
                check_ours(&table);
                for last in [first - 1, 0] {
                    *table.entry(place) = Entry::linux(9, first, last);
                    check_none(&table);
                }
            }
            // Around the partition of Hyle.
            let ours = table.entries[1];
            *table.entry(place) = Entry::linux(9, ours.last + 1, ours.first - 1);
            check_none(&table);
            // A marked one is "another one" too.
            table.entry(place).kind = crate::MARK;
            check_none(&table);
        }
    }
}

/// Rule 3: "It begins at a multiple of 4,096 bytes."
#[test]
fn it_begins_at_a_multiple_of_4096_bytes() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        let block = table.block();
        let last = table.entries[1].last;
        for first in 2_000 * block..2_002 * block + 1 {
            table.entries[1] = Entry::ours(first, last);
            // In bytes, this is `first` × the size of a sector.
            if first * u64::from(sector_size) % 4096 == 0 {
                check_ours(&table);
            } else {
                check_none(&table);
            }
        }
    }
}

/// "… and has room for at least one block of 4,096 bytes."
#[test]
fn it_has_room_for_a_block() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        let first = table.entries[1].first;
        for sectors in 1..=20 {
            table.entries[1] = Entry::ours(first, first + sectors - 1);
            // The rest behind the last whole block is not used, but does no harm.
            if sectors * u64::from(sector_size) >= 4096 {
                check_ours(&table);
            } else {
                check_none(&table);
            }
        }
    }
}

/// "A marked partition that breaks one of these rules still counts as marked. So if the boot disk
/// has a good one and a bad one, neither is used."
#[test]
fn a_bad_marked_partition_still_counts_as_marked() {
    for sector_size in SECTOR_SIZES {
        let good = Table::usual(sector_size);
        let (block, end) = (good.block(), good.header.last_usable);
        let mut bad = vec![
            // Not usable, at both ends of the disk.
            Entry::marked(9, 0, block - 1),
            Entry::marked(9, end + 1, end + block),
            // It shares a sector with the first one of Linux.
            Entry::marked(9, 1_500 * block, 1_501 * block - 1),
        ];
        if sector_size == 512 {
            // It begins at a wrong place, or is too small.
            bad.push(Entry::marked(9, 801, 900));
            bad.push(Entry::marked(9, 800, 806));
        }
        for bad in bad {
            for place in [3, 127] {
                let mut table = good.clone();
                *table.entry(place) = bad;
                check_unused(&table, boot_disk(DISK));
                check_unused(&table, partition(bad.id));
                // The rules are for each partition alone, so the good one can be named.
                check_used(&table, partition(OURS), &table.entries[1]);
                table.entry(place).kind = LINUX;
                check_ours(&table);
            }
        }
    }
}

/// Sectors have numbers up to 2^64 − 2. Nothing may take one above 2^63 for a negative number, or
/// lose a bit when it counts bytes.
#[test]
fn the_edges_of_very_large_disks() {
    const MIDDLE: u64 = 1 << 63;
    for sector_size in SECTOR_SIZES {
        let mut table = Table::new(sector_size, u64::MAX, 128, 128);
        let block = table.block();
        let end = table.header.last_usable;
        // The last block that is usable as a whole.
        let top = (end + 1) / block * block - block;
        for (first, last) in [
            // On both sides of 2^63, and across.
            (MIDDLE - block, MIDDLE - 1),
            (MIDDLE, MIDDLE + block - 1),
            (MIDDLE - block, MIDDLE + block - 1),
            (block * 100, MIDDLE),
            // At the end, and nearly the whole disk.
            (top, end),
            (block * 100, end),
            // In bytes, these are 2^64 and 2^64 + 4,096, and so 0 and 4,096 in 64 bits.
            ((1 << 52) * block, (1 << 52) * block + block - 1),
            (((1 << 52) + 1) * block, ((1 << 52) + 2) * block - 1),
            // So is the size of these.
            (block * 100, (1 << 52) * block + block * 100 - 1),
            (block * 100, (1 << 52) * block + block * 101 - 1),
            // The numbers do not fit into 32 bits.
            ((1 << 32) - block, (1 << 32) + block - 1),
        ] {
            table.entries = vec![Entry::ours(first, last)];
            check_ours(&table);
            // Others next to it, and then with one shared sector.
            table.entries.push(Entry::linux(1, 0, first - 1));
            table.entries.push(Entry::linux(2, last + 1, u64::MAX));
            check_ours(&table);
            table.entries[1].last = first;
            check_none(&table);
            table.entries[1].last = first - 1;
            table.entries[2].first = last;
            check_none(&table);
            table.entries.truncate(1);
            // The rules for the beginning and the usable sectors hold here too.
            if block > 1 {
                table.entries[0].first += 1;
                check_none(&table);
            }
            table.entries[0] = Entry::ours(first, end + 1);
            check_none(&table);
            table.entries[0] = Entry::ours(first, u64::MAX);
            check_none(&table);
            table.entries[0] = Entry::ours(first, first - 1);
            check_none(&table);
        }
        // A size of 2^64 sectors is 0 in 64 bits.
        table.entries = vec![Entry::ours(0, u64::MAX)];
        check_none(&table);
    }
}
