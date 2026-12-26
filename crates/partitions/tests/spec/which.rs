//! "Which partition is used", and which partition is marked.

use crate::table::{Entry, Table};
use crate::{
    BOTH, DISK, LINUX, MARK, OURS, SECTOR_SIZES, boot_disk, check_none, check_ours, check_unused,
    check_used, partition,
};

/// "`partition`: the one with this number, if it is marked", and "`boot-disk`: the marked one, if
/// the disk has this number and exactly one marked partition".
#[test]
fn the_smallest_and_a_usual_table_are_right() {
    for sector_size in SECTOR_SIZES {
        check_ours(&Table::smallest(sector_size));
        check_ours(&Table::usual(sector_size));
    }
}

/// "A laptop has one NVMe disk with sectors of 512 bytes, and starts Hyle from it."
#[test]
fn the_example_of_the_page() {
    let mut disk = *b"\x2e\x0a\x1c\x5d the example";
    let mut table = Table::new(512, 1_000_215_216, 128, 128);
    table.header.disk = disk;
    table.header.first_usable = 34;
    let ours = Entry::ours(900_000_768, 908_389_375);
    table.entries = vec![
        Entry::linux(1, 2_048, 1_050_623),
        Entry::linux(2, 1_050_624, 900_000_767),
        ours,
    ];
    check_used(&table, boot_disk(disk), &ours);
    check_used(&table, partition(OURS), &ours);
    disk[0] = 0x2f;
    check_unused(&table, boot_disk(disk));
}

/// "A partition with this type is **marked**." Every bit of the type counts.
#[test]
fn a_type_that_differs_in_one_bit_is_no_mark() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        for bit in 0..128 {
            table.entries[1].kind = MARK;
            table.entries[1].kind[bit / 8] ^= 1 << (bit % 8);
            check_none(&table);
            // Next to a marked one, it is not a second one.
            table.entries[0].kind = table.entries[1].kind;
            table.entries[1].kind = MARK;
            check_ours(&table);
            table.entries[0].kind = LINUX;
        }
    }
}

/// "In a GPT, the bytes of the first three groups are in reverse order."
#[test]
fn the_mark_in_the_order_of_the_text_is_no_mark() {
    let mut table = Table::usual(512);
    let kind = [
        0x76, 0xa4, 0x51, 0x15, 0xa1, 0x9f, 0x44, 0x7e, 0xb7, 0x7c, 0x79, 0xa0, 0xb2, 0x78, 0xdb,
        0x7c,
    ];
    table.entries[1].kind = kind;
    check_none(&table);
    let mut all_reversed = MARK;
    all_reversed.reverse();
    table.entries[1].kind = all_reversed;
    check_none(&table);
}

/// "A mark alone is not enough, because somebody could plug in a disk that belongs to another
/// computer with Hyle."
#[test]
fn a_mark_alone_is_not_enough() {
    for sector_size in SECTOR_SIZES {
        let table = Table::usual(sector_size);
        for bit in 0..128 {
            let (mut id, mut disk) = (OURS, DISK);
            id[bit / 8] ^= 1 << (bit % 8);
            disk[bit / 8] ^= 1 << (bit % 8);
            check_unused(&table, partition(id));
            check_unused(&table, boot_disk(disk));
        }
        // The two numbers are not mixed up.
        check_unused(&table, partition(DISK));
        check_unused(&table, boot_disk(OURS));
        check_unused(&table, partition(MARK));
        check_unused(&table, boot_disk(MARK));
        // Nor does "no number" mean any of them.
        check_unused(&table, partition([0; 16]));
        check_unused(&table, boot_disk([0; 16]));
    }
}

/// "The number 0 names nothing: no disk and no partition fits it."
#[test]
fn the_number_0_fits_nothing() {
    for sector_size in SECTOR_SIZES {
        let good = Table::usual(sector_size);
        // The partition of Hyle has the number 0 itself, and nothing else is wrong.
        let mut table = good.clone();
        table.entries[1].id = [0; 16];
        check_unused(&table, partition([0; 16]));
        // It is the only one in the list, so there are no empty places with this number.
        let mut table = Table::smallest(sector_size);
        table.entries[0].id = [0; 16];
        check_unused(&table, partition([0; 16]));
        // The disk has the number 0.
        for good in [good, Table::smallest(sector_size)] {
            let mut table = good.clone();
            table.header.disk = [0; 16];
            check_unused(&table, boot_disk([0; 16]));
            check_unused(&table, boot_disk(DISK));
            // Only `partition` counts here, so the number of the disk does not matter.
            let ours = good.entries.iter().find(|entry| entry.id == OURS);
            check_used(&table, partition(OURS), ours.expect("it is there"));
        }
    }
    // One bit is enough to be another number.
    let mut id = [0; 16];
    id[15] = 1;
    let mut table = Table::usual(512);
    table.entries[1].id = id;
    table.header.disk = id;
    check_used(&table, partition(id), &table.entries[1]);
    check_used(&table, boot_disk(id), &table.entries[1]);
}

/// "The one with this number, if it is marked."
#[test]
fn a_number_alone_is_not_enough() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        let linux = table.entries[0];
        check_unused(&table, partition(linux.id));
        table.entries[1].kind = LINUX;
        check_none(&table);
        // Another partition is marked, but not the one that is named.
        table.entries[0].kind = MARK;
        check_unused(&table, partition(OURS));
        let marked = table.entries[0];
        check_used(&table, partition(marked.id), &marked);
        check_used(&table, boot_disk(DISK), &marked);
    }
}

/// "If the boot disk has several marked partitions, none is used until `disk.partition` names
/// one."
#[test]
fn with_several_marked_partitions_only_a_number_helps() {
    for sector_size in SECTOR_SIZES {
        for place in [0, 2, 3, 64, 127] {
            let mut table = Table::usual(sector_size);
            let block = table.block();
            *table.entry(place) = Entry::marked(9, 10 * block, 20 * block - 1);
            let (ours, other) = (table.entries[1], table.entries[place]);
            check_unused(&table, boot_disk(DISK));
            check_used(&table, partition(OURS), &ours);
            check_used(&table, partition(other.id), &other);
        }
    }
}

/// "If two partitions of one disk have the number that it names, none is used either."
#[test]
fn two_partitions_with_the_same_number_are_none() {
    for sector_size in SECTOR_SIZES {
        // Both sides of the partition of Hyle, and the end of the list.
        for place in [0, 2, 3, 31, 32, 127] {
            for kind in [LINUX, MARK] {
                let mut table = Table::usual(sector_size);
                let block = table.block();
                let entry = table.entry(place);
                *entry = Entry::linux(9, 10 * block, 20 * block - 1);
                entry.kind = kind;
                check_used(&table, partition(OURS), &table.entries[1]);
                table.entry(place).id = OURS;
                check_unused(&table, partition(OURS));
                // The number does not matter for the other setting, but the mark does.
                if kind == LINUX {
                    check_used(&table, boot_disk(DISK), &table.entries[1]);
                } else {
                    check_unused(&table, boot_disk(DISK));
                }
            }
        }
    }
}

/// "If two partitions of one disk have the number that it names": two others do not matter.
#[test]
fn two_others_with_the_same_number_change_nothing() {
    let mut table = Table::usual(512);
    table.entries[0].id = *b"the same number!";
    table.entries[2].id = *b"the same number!";
    check_ours(&table);
}

/// "`disk.partition` … the one with this number": the number of the disk does not matter then.
#[test]
fn a_named_partition_can_be_on_any_disk() {
    let mut table = Table::usual(4096);
    table.header.disk = *b"any other number";
    check_used(&table, partition(OURS), &table.entries[1]);
    check_unused(&table, boot_disk(DISK));
}

/// "Neither: none." A disk without partitions, or without a marked one, has nothing for Hyle.
#[test]
fn a_disk_without_a_marked_partition_has_none() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        table.entries.remove(1);
        check_none(&table);
        table.entries.clear();
        check_none(&table);
        check_unused(&table, partition([0; 16]));
    }
}

/// Every place of the list counts, also behind empty ones, with every size of an entry.
#[test]
fn the_partition_is_found_at_every_place_of_the_list() {
    for sector_size in SECTOR_SIZES {
        for entry_size in [128, 256, 512] {
            for entries in [1_u32, 2, 3, 4, 5, 9, 31, 32, 33, 127, 128, 129, 1023, 1024] {
                let mut table = Table::new(sector_size, 16_384, entries, entry_size);
                let first = 8_192;
                let last = first + table.block() - 1;
                let end = entries as usize - 1;
                for place in [0, end / 2, end] {
                    // Alone, so that all places before it are empty.
                    table.entries.clear();
                    *table.entry(place) = Entry::ours(first, last);
                    let ours = table.entries[place];
                    // Asking in both ways each time would take too long.
                    check_used(&table, BOTH[place % 2], &ours);
                    // One place behind the end is none any more.
                    if place == end {
                        *table.entry(place) = Entry::EMPTY;
                        *table.entry(place + 1) = ours;
                        check_none(&table);
                    }
                }
            }
        }
    }
}
