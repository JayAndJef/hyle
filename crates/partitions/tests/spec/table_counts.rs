//! "When the table counts": seven rules. Each test begins with a right table, and breaks one of
//! them. The checksums are right again, so that no other rule can refuse the table.

use crate::table::{Entry, Table};
use crate::{SECTOR_SIZES, check_none, check_ours};

/// The tables that the tests change.
fn tables() -> impl Iterator<Item = Table> {
    SECTOR_SIZES
        .into_iter()
        .flat_map(|size| [Table::smallest(size), Table::usual(size)])
}

/// Rule 1: "Sector 0 ends its first 512 bytes with `0x55` and `0xaa`."
#[test]
fn sector_0_has_its_two_bytes() {
    for mut table in tables() {
        for end in [
            [0xaa, 0x55],
            [0x55, 0],
            [0, 0xaa],
            [0, 0],
            [0x55, 0xab],
            [0x54, 0xaa],
        ] {
            table.end = end;
            check_none(&table);
        }
        table.end = [0x55, 0xaa];
        check_ours(&table);
    }
}

/// "Sector 0 ends its **first 512 bytes** with …": the end of a longer sector does not matter.
#[test]
fn the_two_bytes_are_not_at_the_end_of_a_longer_sector() {
    let mut table = Table::usual(4096);
    table.end = [0, 0];
    let mut disk = table.disk();
    let sector = disk.contents.get_mut(&0).expect("it was written");
    sector[4094..].copy_from_slice(&[0x55, 0xaa]);
    for wanted in crate::BOTH {
        assert_eq!(crate::find(&mut disk.clone(), wanted), None);
    }
}

/// "It has at least one entry of the type `0xee`, which says 'this disk has a GPT'."
#[test]
fn sector_0_says_that_there_is_a_gpt() {
    for mut table in tables() {
        table.kinds = [0; 4];
        check_none(&table);
        // Each of the four can be the one, and there can be several.
        for bits in 1..16 {
            table.kinds = [0, 1, 2, 3].map(|place| if bits >> place & 1 == 1 { 0xee } else { 0 });
            check_ours(&table);
        }
    }
}

/// "… and no entry of another type apart from empty ones. Otherwise, an older system may have
/// divided the disk anew."
#[test]
fn sector_0_has_no_entry_of_another_type() {
    for mut table in tables() {
        for kind in 1..=u8::MAX {
            if kind == 0xee {
                continue;
            }
            for place in 0..4 {
                // Next to an entry with the right type, before or behind it.
                table.kinds = [0; 4];
                table.kinds[(place + 1) % 4] = 0xee;
                table.kinds[place] = kind;
                check_none(&table);
            }
            table.kinds = [kind, 0, 0, 0];
            check_none(&table);
        }
        table.kinds = [0xee, 0xee, 0xee, 0x83];
        check_none(&table);
    }
}

/// Rule 2: "Sector 1 begins with `EFI PART`."
#[test]
fn sector_1_begins_with_efi_part() {
    for mut table in tables() {
        for place in 0..8 {
            table.header.beginning = *b"EFI PART";
            table.header.beginning[place] ^= 0x20;
            check_none(&table);
        }
        for beginning in [
            *b"TRAP IFE",
            *b"\0\0\0\0\0\0\0\0",
            *b"efi part",
            *b"EFI PAR\0",
        ] {
            table.header.beginning = beginning;
            check_none(&table);
        }
    }
}

/// "… and names the version `0x0001_0000`."
#[test]
fn only_one_version_counts() {
    for mut table in tables() {
        for version in [
            0,
            1,
            0x100,
            0xffff,
            0x1_0001,
            0x2_0000,
            0x101_0000,
            u32::MAX,
        ] {
            table.header.version = version;
            check_none(&table);
        }
        table.header.version = 0x1_0000;
        check_ours(&table);
    }
}

/// Rule 3: "Its header has at least 92 bytes and at most one sector."
#[test]
fn the_header_has_92_bytes_to_one_sector() {
    for mut table in tables() {
        let most = table.sector_size;
        for size in [92, 93, 96, 128, 511, 512, most / 2 + 1, most - 1, most] {
            table.header.size = size;
            check_ours(&table);
        }
        // The checksum is right for each of these too, also behind the sector.
        for size in [
            0,
            1,
            16,
            20,
            88,
            91,
            most + 1,
            most + 92,
            2 * most,
            8192,
            16_384,
        ] {
            table.header.size = size;
            check_none(&table);
        }
        // The same with a checksum that covers only what lies in the sector.
        table.sum_stops = true;
        for size in [
            most + 1,
            most + 92,
            4097,
            0x5c00,
            0x5c00_0000,
            1 << 31,
            (1 << 31) + 92,
            u32::MAX - 91,
            u32::MAX,
        ] {
            table.header.size = size;
            check_none(&table);
        }
    }
}

/// "… and its checksum is right."
#[test]
fn the_checksum_of_the_header_is_right() {
    for mut table in tables() {
        for size in [92, 200, table.sector_size] {
            table.header.size = size;
            for bit in 0..32 {
                table.header_error = 1 << bit;
                check_none(&table);
            }
            table.header_error = u32::MAX;
            check_none(&table);
            table.header_error = 0;
            check_ours(&table);
        }
    }
}

/// The same from the other side: every bit of the header has a part in the checksum.
#[test]
fn a_changed_bit_of_the_header_is_noticed() {
    for sector_size in SECTOR_SIZES {
        let mut table = Table::usual(sector_size);
        table.header.size = 100;
        let good = table.disk();
        for bit in 0..100 * 8 {
            let mut disk = good.clone();
            let sector = disk.contents.get_mut(&1).expect("it was written");
            sector[bit / 8] ^= 1 << (bit % 8);
            let found = crate::find(&mut disk, crate::partition(crate::OURS));
            assert_eq!(found, None, "bit {bit}");
        }
    }
}

/// Rule 4: "The header names sector 1 as its own place."
#[test]
fn the_header_names_its_own_place() {
    for mut table in tables() {
        let second = table.header.second;
        for own in [
            0,
            2,
            3,
            second,
            (1 << 32) + 1,
            1 << 56,
            (1 << 63) + 1,
            u64::MAX,
        ] {
            table.header.own = own;
            check_none(&table);
        }
    }
}

/// Rule 5: "The list of partitions has 1 to 1,024 entries."
#[test]
fn the_list_has_1_to_1024_entries() {
    for sector_size in SECTOR_SIZES {
        for (entries, is_right) in [(1, true), (1024, true), (1025, false), (2048, false)] {
            let mut table = Table::new(sector_size, 16_384, entries, 128);
            let block = table.block();
            table.entries = vec![Entry::ours(8_192, 8_192 + block - 1)];
            if is_right {
                check_ours(&table);
            } else {
                check_none(&table);
            }
            // The first two have a list of 0 bytes, and 128 bytes in 32 bits. The others would
            // fit in 16 bits.
            for entries in [0, (1 << 25) + 1, 1 << 25, (1 << 16) + 1, 1 << 31, u32::MAX] {
                table.header.entries = entries;
                check_none(&table);
            }
        }
    }
}

/// "… of 128, 256 or 512 bytes each."
#[test]
fn an_entry_has_one_of_three_sizes() {
    for sector_size in SECTOR_SIZES {
        for entry_size in [128, 256, 512] {
            let mut table = Table::new(sector_size, 16_384, 8, entry_size);
            let block = table.block();
            table.entries = vec![
                Entry::linux(1, 4_096, 8_191),
                Entry::ours(8_192, 8_192 + block - 1),
            ];
            check_ours(&table);
            for wrong in [
                48, 64, 127, 129, 136, 192, 255, 384, 511, 513, 768, 1024, 2048, 4096,
            ] {
                // There is room for this list, and its checksum is right.
                let mut other = Table::new(sector_size, 16_384, 8, wrong);
                other.entries.clone_from(&table.entries);
                check_none(&other);
            }
            for wrong in [0, 1, 1 << 7 | 1 << 16, 1 << 29, 1 << 31, u32::MAX] {
                table.header.entry_size = wrong;
                check_none(&table);
            }
        }
    }
}

/// "1 to 1,024 entries of 128, 256 or 512 bytes each": what lies in the rest of a longer entry
/// belongs to it, and is no partition of its own.
#[test]
fn the_rest_of_a_longer_entry_is_no_entry() {
    for sector_size in SECTOR_SIZES {
        for (entry_size, places) in [(256, &[1][..]), (512, &[1, 2, 3])] {
            for place in places {
                let mut table = Table::new(sector_size, 16_384, 8, entry_size);
                let block = table.block();
                table.entries = vec![Entry::linux(1, 4_096, 8_191)];
                table.rest = Some((128 * place, Entry::ours(8_192, 8_192 + block - 1)));
                check_none(&table);
            }
        }
    }
}

/// "It begins at sector 2 or later."
#[test]
fn the_list_begins_at_sector_2_or_later() {
    for sector_size in SECTOR_SIZES {
        for list in [2, 3, 10, 1_000] {
            let mut table = Table::usual(sector_size);
            table.header.list = list;
            table.header.first_usable = list + table.list_sectors();
            check_ours(&table);
        }
        // A whole list in sector 0, before the part that rule 1 looks at.
        let mut table = Table::smallest(sector_size);
        for list in [0, 1] {
            table.header.list = list;
            check_none(&table);
        }
    }
}

/// "… ends before the first sector that the header calls usable."
#[test]
fn the_list_ends_before_the_first_usable_sector() {
    for sector_size in SECTOR_SIZES {
        // Lists that fill their last sector, and lists that do not.
        for (entries, entry_size) in [
            (1, 128),
            (4, 128),
            (5, 128),
            (33, 128),
            (128, 128),
            (3, 512),
            (9, 512),
            (1024, 512),
        ] {
            let mut table = Table::new(sector_size, 16_384, entries, entry_size);
            let block = table.block();
            table.entries = vec![Entry::ours(8_192, 8_192 + block - 1)];
            // The list ends in the sector before the first usable one.
            check_ours(&table);
            let right = table.header.first_usable;
            for wrong in [right - 1, 2, 1, 0] {
                table.header.first_usable = wrong;
                check_none(&table);
            }
            table.header.first_usable = right + 1;
            check_ours(&table);
        }
    }
}

/// "… ends before the first sector that the header calls usable": so it is not between the usable
/// ones, and not behind them.
#[test]
fn the_list_is_not_behind_the_usable_sectors() {
    for sector_size in SECTOR_SIZES {
        let good = Table::usual(sector_size);
        let (last, second) = (good.header.last_usable, good.header.second);
        for list in [
            good.header.first_usable,
            good.entries[1].first,
            last,
            // The second copy of the list, which has the same contents.
            last + 1,
            second,
            // No list can be there. In 64 bits, the end of the last three is 0 or a bit more.
            good.count,
            1 << 63,
            u64::MAX - good.list_sectors(),
            u64::MAX - good.list_sectors() + 1,
            u64::MAX - 1,
            u64::MAX,
        ] {
            let mut table = good.clone();
            table.header.list = list;
            check_none(&table);
        }
    }
}

/// "… and its checksum is right." It covers all entries, and nothing behind them.
#[test]
fn the_checksum_of_the_list_is_right() {
    for sector_size in SECTOR_SIZES {
        for (entries, entry_size) in [(1, 128), (5, 128), (33, 128), (128, 128), (40, 512)] {
            let mut table = Table::new(sector_size, 16_384, entries, entry_size);
            let block = table.block();
            table.entries = vec![Entry::ours(8_192, 8_192 + block - 1)];
            check_ours(&table);
            for error in [1, 1 << 15, 1 << 31, u32::MAX] {
                table.list_error = error;
                check_none(&table);
            }
            table.list_error = 0;
            // One changed bit in the list is noticed, up to its last byte. It is in the name of
            // the partition, or in an empty place, and so changes nothing else.
            let size = u64::from(entry_size) * u64::from(entries);
            for byte in [56, 127, size / 2 + 60, size - 1] {
                let mut disk = table.disk();
                let sector = 2 + byte / u64::from(sector_size);
                let contents = disk.contents.entry(sector);
                let contents = contents.or_insert_with(|| vec![0; sector_size as usize]);
                contents[(byte % u64::from(sector_size)) as usize] ^= 0x80;
                let found = crate::find(&mut disk, crate::partition(crate::OURS));
                assert_eq!(found, None, "byte {byte} of {size}");
            }
        }
    }
}

/// Rule 6: "The last sector that the header calls usable is not before the first usable one."
#[test]
fn the_last_usable_sector_is_not_before_the_first() {
    // One usable sector is enough.
    let mut table = Table::smallest(4096);
    assert_eq!(
        (table.header.first_usable, table.header.last_usable),
        (3, 3)
    );
    check_ours(&table);
    table.header.last_usable = 2;
    check_none(&table);
    for mut table in tables() {
        table.header.last_usable = table.header.first_usable - 1;
        check_none(&table);
        table.header.last_usable = 0;
        check_none(&table);
    }
}

/// Rule 7: "The header names a place for the second header, and it lies on the disk."
#[test]
fn the_second_header_lies_on_the_disk() {
    for good in tables() {
        // The disk can be larger, such as after a copy to another one.
        for more in [1, 8, 1 << 40] {
            let mut table = good.clone();
            table.count += more;
            check_ours(&table);
        }
        // It can be smaller by one sector already.
        for less in [1, 2] {
            let mut table = good.clone();
            table.count -= less;
            check_none(&table);
        }
        for second in [good.count, good.count + 1, 1 << 63, u64::MAX - 1, u64::MAX] {
            let mut table = good.clone();
            table.header.second = second;
            check_none(&table);
        }
    }
}

/// "Between the last usable sector and this place is room for a second list of the same size."
#[test]
fn there_is_room_for_a_second_list() {
    for sector_size in SECTOR_SIZES {
        for (entries, entry_size) in [(1, 128), (5, 128), (33, 128), (128, 128), (1024, 512)] {
            let mut table = Table::new(sector_size, 16_384, entries, entry_size);
            let block = table.block();
            table.entries = vec![Entry::ours(8_192, 8_192 + block - 1)];
            let last = table.header.last_usable;
            // The room is exactly large enough, or larger.
            assert_eq!(table.header.second - last - 1, table.list_sectors());
            check_ours(&table);
            table.header.last_usable = last - 1;
            check_ours(&table);
            // It is too small by one sector, and then by all of them.
            for last in [last + 1, table.header.second - 1, table.header.second] {
                table.header.last_usable = last;
                check_none(&table);
            }
            // The place of the second header is among the usable ones, or before them. In 64
            // bits, the difference is a large number.
            table.header.last_usable = last;
            for second in [last, last - 1, 8_192, table.header.first_usable, 2, 1, 0] {
                table.header.second = second;
                check_none(&table);
            }
            // With these, the end of the second list is a small number in 64 bits.
            table.header.second = table.count - 1;
            for last in [u64::MAX, u64::MAX - 1, u64::MAX - table.list_sectors()] {
                table.header.last_usable = last;
                check_none(&table);
            }
        }
    }
}

/// "The end of the disk has a second copy of the table. Hyle does not read it."
#[test]
fn the_second_copy_is_not_read() {
    for mut table in tables() {
        table.has_copy = false;
        check_ours(&table);
        // Not even a sector of it.
        let last = table.header.last_usable;
        let mut disk = table.disk();
        for sector in last + 1..table.count {
            disk.write(sector, &vec![0xff; table.sector_size as usize]);
        }
        for wanted in crate::BOTH {
            let mut disk = disk.clone();
            assert!(crate::find(&mut disk, wanted).is_some());
            assert_eq!(disk.reads.range(last + 1..).count(), 0);
        }
    }
}

/// "If only the first copy is damaged, a tool on Linux can restore it." Until then, the disk is
/// left alone.
#[test]
fn a_right_second_copy_does_not_help() {
    for table in tables() {
        for sector in [0, 1, 2] {
            let mut disk = table.disk();
            disk.contents.remove(&sector);
            for wanted in crate::BOTH {
                assert_eq!(
                    crate::find(&mut disk.clone(), wanted),
                    None,
                    "sector {sector}"
                );
            }
        }
    }
}

/// "Sector 1": where that is depends on the size of a sector. A disk in another case can have
/// sectors of another size than before.
#[test]
fn a_table_for_the_other_size_of_sectors_does_not_count() {
    for sector_size in SECTOR_SIZES {
        let other = 4096 + 512 - sector_size;
        let disk = Table::usual(sector_size).disk();
        let bytes = disk.bytes(0, 200 * 4096);
        let mut same = crate::Disk::new(
            other,
            disk.count * u64::from(sector_size) / u64::from(other),
        );
        same.write(0, &bytes);
        for wanted in crate::BOTH {
            assert_eq!(crate::find(&mut same.clone(), wanted), None);
        }
    }
}
