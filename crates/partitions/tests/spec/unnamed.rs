//! Empty entries, and bytes that the page does not name: "An entry whose type is 0 is empty,
//! whatever else it holds. What this page does not name, such as reserved bytes, does not matter."

use crate::table::{Entry, Table};
use crate::{
    DISK, LINUX, OURS, SECTOR_SIZES, boot_disk, check_none, check_ours, check_unused, partition,
};

/// "An entry whose type is 0 is empty, whatever else it holds": it overlaps with nothing, does not
/// end before its start, and has no number.
#[test]
fn an_entry_of_the_type_0_is_empty() {
    for sector_size in SECTOR_SIZES {
        let good = Table::usual(sector_size);
        let ours = good.entries[1];
        for place in [0, 2, 3, 64, 127] {
            for (first, last) in [
                (ours.first, ours.last),
                (ours.last, ours.last),
                (0, u64::MAX),
                (u64::MAX, u64::MAX),
                (ours.last + 1, ours.first),
                (u64::MAX, 0),
                (0, 0),
            ] {
                for id in [OURS, DISK, [0; 16]] {
                    let mut table = good.clone();
                    let entry = table.entry(place);
                    *entry = Entry {
                        kind: LINUX,
                        id,
                        first,
                        last,
                    };
                    // With a type, the first of these would spoil everything.
                    if (first, last) == (ours.first, ours.last) {
                        check_none(&table);
                    }
                    table.entry(place).kind = [0; 16];
                    check_ours(&table);
                }
            }
        }
    }
}

/// "An entry whose type is 0 is empty": so it is not the partition with this number.
#[test]
fn an_empty_entry_is_not_the_partition_of_hyle() {
    for sector_size in SECTOR_SIZES {
        for mut table in [Table::smallest(sector_size), Table::usual(sector_size)] {
            let place = table.entries.iter().position(|entry| entry.id == OURS);
            table.entries[place.expect("it is there")].kind = [0; 16];
            check_none(&table);
        }
    }
}

/// The same in sector 0, where an entry has 16 bytes, and the one at byte 4 is its type.
#[test]
fn an_empty_entry_of_sector_0_can_hold_anything() {
    for sector_size in SECTOR_SIZES {
        for gpt in 0..4 {
            let mut table = Table::usual(sector_size);
            table.kinds = [0; 4];
            table.kinds[gpt] = 0xee;
            for entry in (0..4).filter(|entry| *entry != gpt) {
                for byte in (0..16).filter(|byte| *byte != 4) {
                    table.sector_0_bytes.push((446 + 16 * entry + byte, 0x83));
                }
            }
            check_ours(&table);
            // One of them has a type after all.
            let other = (gpt + 1) % 4;
            table.sector_0_bytes.push((446 + 16 * other + 4, 0x83));
            check_none(&table);
            // Without the one for the GPT, all are empty.
            table.sector_0_bytes.pop();
            table.kinds = [0; 4];
            check_none(&table);
        }
    }
}

/// "What this page does not name … does not matter": in sector 0, that is everything but the four
/// types and the two bytes at the end of the first 512.
#[test]
fn the_rest_of_sector_0_does_not_matter() {
    let named = [450, 466, 482, 498, 510, 511];
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        for value in [0, 1, 0x80, 0xff] {
            let places = (0..sector_size as usize).filter(|place| !named.contains(place));
            table.sector_0_bytes = places.map(|place| (place, value)).collect();
            check_ours(&table);
        }
    }
}

/// "… such as reserved bytes": the four behind the checksum of the header, and everything behind
/// its 92 bytes, whether the header covers it or not.
#[test]
fn reserved_bytes_of_the_header_do_not_matter() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        for value in [1, 0xff] {
            for size in [92, 100, sector_size] {
                table.header.size = size;
                for places in [20..24, 92..sector_size as usize] {
                    table.header_bytes = places.map(|place| (place, value)).collect();
                    check_ours(&table);
                }
            }
        }
    }
}

/// The page names four parts of an entry: its type, its number, its first and its last sector.
/// Behind them are attributes, a name and, in longer entries, reserved bytes.
#[test]
fn attributes_and_names_do_not_matter() {
    for sector_size in SECTOR_SIZES {
        for entry_size in [128, 256, 512] {
            let mut table = Table::new(sector_size, 16_384, 8, entry_size);
            let block = table.block();
            table.entries = vec![
                Entry::linux(1, 4_096, 8_191),
                Entry::ours(8_192, 8_192 + block - 1),
            ];
            let size = entry_size as usize;
            // Each bit of the attributes of Hyle's partition alone. One of them means "read
            // only" and another one "hidden" for the partitions of other systems.
            for bit in 0..64 {
                table.list_bytes = vec![(size + 48 + bit / 8, 1 << (bit % 8))];
                check_ours(&table);
            }
            // Everything behind the last sector, in all entries, also in the empty ones.
            for value in [1, 0xff] {
                let places = (0..8 * size).filter(|place| place % size >= 48);
                table.list_bytes = places.map(|place| (place, value)).collect();
                check_ours(&table);
            }
        }
    }
}

/// The list can end in the middle of a sector. The rest of it is no part of the list, even if it
/// looks like more entries.
#[test]
fn bytes_behind_the_list_do_not_matter() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::new(sector_size, 16_384, 1, 128);
        let block = table.block();
        table.entries = vec![Entry::ours(8_192, 8_192 + block - 1)];
        table.list_bytes = (128..sector_size as usize)
            .map(|place| (place, 0xff))
            .collect();
        check_ours(&table);
        table.list_bytes.clear();
        // The same partition once more, and one that ends before its start.
        table.entries.push(table.entries[0]);
        table.entries.push(Entry::linux(1, 9, 8));
        check_ours(&table);
        // As a part of the list, each of them counts.
        table.header.entries = 2;
        check_unused(&table, partition(OURS));
        check_unused(&table, boot_disk(DISK));
    }
}
