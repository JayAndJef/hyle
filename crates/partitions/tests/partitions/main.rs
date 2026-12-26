//! Tests of `docs/spec/partitions.md`: one for each rule, and random tables whose checksums are
//! right. Each test of a rule breaks only this one.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod disk;
mod random;

use disk::{Entry, Header, LINUX, Paper, id};
use partitions::{HYLE, Id, Partition, Reason, Wanted, find, list};

/// The number of the only marked partition.
const MINE: Id = Id::from_bytes([7; 16]);

/// The number of the disk.
const DISK: Id = Id::from_bytes([0xd1; 16]);

/// The disk of the example on the page, with all three partitions.
fn laptop() -> Paper {
    let mut paper = Paper::new(512, 1_000_000_000);
    paper.entries = vec![
        Entry::new(id(1), id(11), 2_048, 1_050_623),
        Entry::new(LINUX, id(12), 1_050_624, 900_000_767),
        Entry::new(HYLE, MINE, 900_000_768, 908_389_375),
    ];
    paper
}

/// A disk with the same partitions and sectors of this size.
fn with_sectors(size: u32) -> Paper {
    let mut paper = Paper::new(size, 1_000_000_000);
    paper.entries = laptop().entries;
    paper
}

/// Makes room for the largest list, at the start and at the end.
fn make_room(paper: &mut Paper) {
    paper.header.first_usable = 2_048;
    paper.header.last_usable = 999_990_000;
}

/// Looks for the partition in both ways. They must agree, because only one is marked.
fn look(paper: &mut Paper) -> Result<Partition, Reason<()>> {
    let by_number = find(paper, Wanted::Partition(MINE));
    let by_disk = find(paper, Wanted::BootDisk(DISK));
    assert_eq!(by_number, by_disk);
    by_number
}

/// Checks that this change of a good disk leaves no partition, and why.
fn refused(change: impl Fn(&mut Paper), reason: Reason<()>) {
    for size in [512, 4_096] {
        let mut paper = with_sectors(size);
        assert!(look(&mut paper).is_ok());
        change(&mut paper);
        assert_eq!(look(&mut paper), Err(reason), "{size}");
        // Finding nothing never changes the disk, which `Sectors` could not do anyway. But the
        // reason must be fit for the log.
        assert!(!reason.to_string().is_empty());
    }
}

/// Checks that this change does no harm.
fn accepted(change: impl Fn(&mut Paper)) {
    for size in [512, 4_096] {
        let mut paper = with_sectors(size);
        change(&mut paper);
        look(&mut paper).unwrap();
    }
}

#[test]
fn the_example_on_the_page() {
    let mut paper = laptop();
    let expected = Partition {
        disk: DISK,
        id: MINE,
        first_sector: 900_000_768,
        last_sector: 908_389_375,
    };
    assert_eq!(look(&mut paper), Ok(expected));
    // Sectors 0 and 1 once, and the list of 32 sectors twice, for each of both ways.
    let reads = |paper: &Paper| paper.reads.values().copied().max().unwrap();
    assert_eq!(paper.reads.keys().max(), Some(&33));
    assert_eq!((paper.reads[&0], paper.reads[&1], reads(&paper)), (2, 2, 4));
}

#[test]
fn sectors_have_512_or_4096_bytes() {
    for size in [0, 1, 511, 520, 1_024, 2_048, 4_104, 8_192, u32::MAX] {
        let mut paper = laptop();
        paper.claimed_size = Some(size);
        assert_eq!(look(&mut paper), Err(Reason::SectorSize), "{size}");
        assert!(paper.reads.is_empty());
    }
}

#[test]
fn a_disk_can_be_too_small_for_everything() {
    for count in 0..2 {
        refused(|paper| paper.count = count, Reason::TooSmall);
    }
    refused(|paper| paper.count = 2, Reason::SecondTable);
}

#[test]
fn an_error_of_the_disk_is_the_end() {
    // The two first sectors, and the pieces of the list in both rounds.
    for size in [512, 4_096] {
        let mut paper = with_sectors(size);
        find(&mut paper, Wanted::Partition(MINE)).unwrap();
        let count = paper.calls;
        for failing in 0..count {
            let mut paper = with_sectors(size);
            paper.failing = Some(failing);
            let result = find(&mut paper, Wanted::Partition(MINE));
            assert_eq!(result, Err(Reason::Read(())), "{failing}");
            assert_eq!(paper.calls, failing + 1, "it goes on after an error");
        }
    }
}

// When the table counts.

#[test]
fn rule_1_sector_0_ends_with_two_bytes() {
    refused(|paper| paper.first[510] = 0x54, Reason::NoTable);
    refused(|paper| paper.first[511] = 0, Reason::NoTable);
}

#[test]
fn rule_1_sector_0_says_that_there_is_a_gpt() {
    refused(|paper| paper.first[450] = 0, Reason::NoGpt);
    // It can be any of the four entries.
    for entry in 0..4 {
        accepted(|paper| {
            paper.first[450] = 0;
            paper.first[450 + 16 * entry] = 0xee;
        });
    }
}

#[test]
fn rule_1_sector_0_has_no_older_partition() {
    for entry in 1..4 {
        for kind in [1, 0x0c, 0x83, 0xef, 0xff] {
            let change = |paper: &mut Paper| paper.first[450 + 16 * entry] = kind;
            refused(change, Reason::OlderEntries);
        }
        accepted(|paper| paper.first[450 + 16 * entry] = 0xee);
    }
}

#[test]
fn rule_2_the_header_begins_with_its_name() {
    for index in 0..8 {
        refused(
            |paper| paper.header.signature[index] ^= 0x20,
            Reason::NoHeader,
        );
    }
}

#[test]
fn rule_2_there_is_one_version() {
    for version in [0, 1, 0x0000_ffff, 0x0001_0001, 0x0002_0000, 0x0100_0000] {
        refused(|paper| paper.header.version = version, Reason::Version);
    }
}

#[test]
fn rule_3_the_header_has_at_least_92_bytes() {
    for size in [0, 1, 16, 20, 91] {
        refused(|paper| paper.header.size = size, Reason::HeaderSize);
    }
    for size in [93, 100, 512] {
        accepted(|paper| paper.header.size = size);
    }
}

#[test]
fn rule_3_the_header_fits_into_a_sector() {
    for (sector, size, fits) in [
        (512, 513, false),
        (512, 4_096, false),
        (512, u32::MAX, false),
        (4_096, 4_096, true),
        (4_096, 4_097, false),
    ] {
        let mut paper = with_sectors(sector);
        paper.header.size = size;
        let result = look(&mut paper);
        let expected = if fits {
            Ok(())
        } else {
            Err(Reason::HeaderSize)
        };
        assert_eq!(result.map(drop), expected, "{sector} {size}");
    }
}

#[test]
fn rule_3_the_checksum_of_the_header_is_right() {
    refused(
        |paper| paper.header.checksum = Some(0),
        Reason::HeaderChecksum,
    );
    // Each bit of the header counts, also of what nobody reads. The first 16 bytes and the
    // field with the checksum itself have rules of their own.
    for byte in (20..92).chain([500, 511]) {
        for bit in 0..8 {
            let mut paper = laptop();
            paper.header.size = 512;
            paper.flipped = Some((1, byte, 1 << bit));
            let expected = Err(Reason::HeaderChecksum);
            assert_eq!(look(&mut paper), expected, "{byte} {bit}");
        }
    }
    // What is behind the header does not count.
    accepted(|paper| paper.flipped = Some((1, 92, 1)));
}

#[test]
fn rule_4_the_header_names_its_own_place() {
    for place in [0, 2, 999_999_999, u64::MAX] {
        refused(|paper| paper.header.own = place, Reason::HeaderPlace);
    }
}

#[test]
fn rule_5_the_list_has_1_to_1024_entries() {
    for count in [0, 1_025, 4_096, u32::MAX] {
        refused(|paper| paper.header.entries = count, Reason::ListSize);
    }
    accepted(|paper| {
        paper.header.entries = 1_024;
        make_room(paper);
    });
    // One is enough, if it is the right one.
    accepted(|paper| {
        paper.entries.drain(..2);
        paper.header.entries = 1;
    });
}

#[test]
fn rule_5_an_entry_has_one_of_three_sizes() {
    for size in [0, 1, 48, 64, 127, 129, 192, 384, 1_024, 4_096, u32::MAX] {
        refused(|paper| paper.header.entry_size = size, Reason::ListSize);
    }
    for size in [128, 256, 512] {
        accepted(|paper| {
            paper.header.entry_size = size;
            make_room(paper);
        });
    }
}

#[test]
fn rule_5_the_largest_list_is_read_completely() {
    for sector in [512, 4_096] {
        let mut paper = with_sectors(sector);
        paper.header.entries = 1_024;
        paper.header.entry_size = 512;
        make_room(&mut paper);
        // The partition is the last one of the list.
        let mine = paper.entries.pop().unwrap();
        paper.entries.resize(1_023, Entry::EMPTY);
        paper.entries.push(mine);
        look(&mut paper).unwrap();
        let sectors = 512 * 1_024 / u64::from(sector);
        assert_eq!(paper.reads.keys().max(), Some(&(sectors + 1)));
    }
}

#[test]
fn rule_5_the_list_begins_at_sector_2_or_later() {
    for place in [0, 1] {
        refused(|paper| paper.header.list = place, Reason::ListPlace);
    }
    accepted(|paper| {
        paper.header.list = 3;
        make_room(paper);
    });
}

#[test]
fn rule_5_the_list_ends_before_the_first_usable_sector() {
    // It has 128 entries with 128 bytes, which are 32 small sectors or 4 large ones.
    for (sector, sectors) in [(512, 32), (4_096, 4)] {
        let mut paper = with_sectors(sector);
        paper.header.first_usable = 2 + sectors;
        look(&mut paper).unwrap();
        paper.header.first_usable -= 1;
        assert_eq!(look(&mut paper), Err(Reason::ListPlace));
        paper.header.first_usable = 2_048;
        paper.header.list = 2_048 - sectors;
        look(&mut paper).unwrap();
        paper.header.list += 1;
        assert_eq!(look(&mut paper), Err(Reason::ListPlace));
    }
    // A part of a sector counts as a whole one: 5 entries need 2 small sectors.
    let mut paper = laptop();
    paper.header.entries = 5;
    paper.header.first_usable = 4;
    look(&mut paper).unwrap();
    paper.header.first_usable = 3;
    assert_eq!(look(&mut paper), Err(Reason::ListPlace));
    for place in [u64::MAX, u64::MAX - 31, u64::MAX - 40] {
        refused(|paper| paper.header.list = place, Reason::ListPlace);
    }
}

#[test]
fn rule_5_the_checksum_of_the_list_is_right() {
    refused(
        |paper| paper.header.list_checksum = Some(0),
        Reason::ListChecksum,
    );
    // Also in an entry that is empty, and in the last byte.
    for (sector, byte) in [(2, 0), (2, 60), (2, 400), (33, 511)] {
        let mut paper = laptop();
        paper.flipped = Some((sector, byte, 1));
        assert_eq!(look(&mut paper), Err(Reason::ListChecksum));
    }
    // The rest of the last sector does not belong to it.
    let mut paper = laptop();
    paper.header.entries = 5;
    paper.flipped = Some((3, 128, 1));
    look(&mut paper).unwrap();
}

#[test]
fn rule_6_the_last_usable_sector_is_not_before_the_first() {
    refused(
        |paper| {
            paper.header.first_usable = 5_000;
            paper.header.last_usable = 4_999;
        },
        Reason::NothingUsable,
    );
    // One sector is enough for the table, but not for the partition.
    refused(
        |paper| {
            paper.header.first_usable = 5_000;
            paper.header.last_usable = 5_000;
        },
        Reason::NotUsable,
    );
}

#[test]
fn rule_7_the_second_header_lies_on_the_disk() {
    for place in [1_000_000_000, 1_000_000_001, u64::MAX] {
        refused(|paper| paper.header.second = place, Reason::SecondTable);
    }
    // A partition at the end of an address space that no disk has.
    refused(
        |paper| {
            paper.header.second = u64::MAX;
            paper.header.last_usable = u64::MAX - 40;
            paper.entries[2].last = u64::MAX - 40;
        },
        Reason::SecondTable,
    );
}

#[test]
fn rule_7_there_is_room_for_a_second_list() {
    for (sector, sectors) in [(512, 32), (4_096, 4)] {
        let mut paper = with_sectors(sector);
        paper.header.last_usable = paper.header.second - sectors - 1;
        look(&mut paper).unwrap();
        paper.header.last_usable += 1;
        assert_eq!(look(&mut paper), Err(Reason::SecondTable));
    }
    for place in [0, 1, 908_389_376] {
        refused(
            |paper| {
                paper.header.second = place;
                paper.header.last_usable = 908_389_375;
            },
            Reason::SecondTable,
        );
    }
}

// When a partition counts.

#[test]
fn rule_1_the_partition_does_not_end_before_it_begins() {
    refused(
        |paper| paper.entries[2].last = 900_000_767,
        Reason::Backwards,
    );
    refused(|paper| paper.entries[2].last = 0, Reason::Backwards);
}

#[test]
fn rule_1_both_ends_are_usable() {
    refused(
        |paper| paper.header.first_usable = 900_000_769,
        Reason::NotUsable,
    );
    accepted(|paper| {
        paper.header.first_usable = 900_000_768;
        paper.header.last_usable = 908_389_375;
    });
    refused(
        |paper| paper.header.last_usable = 908_389_374,
        Reason::NotUsable,
    );
    refused(|paper| paper.entries[2].last = u64::MAX, Reason::NotUsable);
    // It would cover the table itself.
    refused(
        |paper| {
            paper.entries.drain(..2);
            paper.entries[0].first = 0;
        },
        Reason::NotUsable,
    );
}

#[test]
fn rule_2_no_other_partition_shares_a_sector() {
    let (first, last) = (900_000_768, 908_389_375);
    for (other_first, other_last) in [
        (first, first),
        (last, last),
        (first - 100, first),
        (last, last + 100),
        (first, last),
        (first + 10, last - 10),
        (first - 10, last + 10),
        (0, u64::MAX),
    ] {
        // Before and behind it in the list. It does not matter whether the other one is marked.
        refused(
            |paper| {
                let other = Entry::new(LINUX, id(9), other_first, other_last);
                paper.entries.push(other);
            },
            Reason::Shared,
        );
        refused(
            |paper| {
                paper.entries.drain(..2);
                let other = Entry::new(LINUX, id(9), other_first, other_last);
                paper.entries.insert(0, other);
            },
            Reason::Shared,
        );
        let mut paper = laptop();
        let other = Entry::new(HYLE, id(9), other_first, other_last);
        paper.entries.push(other);
        let result = find(&mut paper, Wanted::Partition(MINE));
        assert_eq!(result, Err(Reason::Shared));
    }
    accepted(|paper| {
        let after = Entry::new(LINUX, id(9), last + 1, last + 1);
        paper.entries.push(after);
    });
    // Two others may touch each other. That is not up to Hyle.
    accepted(|paper| paper.entries[0].last = 2_000_000);
}

/// The other one can be anywhere in the longest list.
#[test]
fn rule_2_every_entry_of_the_list_counts() {
    for place in [0, 1, 30, 31, 32, 33, 500, 1_022] {
        let mut paper = Paper::new(512, 1_000_000_000);
        paper.header.entries = 1_024;
        make_room(&mut paper);
        paper.entries = vec![Entry::EMPTY; 1_024];
        paper.entries[1_023] = laptop().entries[2];
        look(&mut paper).unwrap();
        paper.entries[place] = Entry::new(LINUX, id(9), 900_000_000, 900_000_768);
        assert_eq!(look(&mut paper), Err(Reason::Shared), "{place}");
        paper.entries.swap(place, 1_023);
        assert_eq!(look(&mut paper), Err(Reason::Shared), "{place}");
    }
}

#[test]
fn rule_2_nobody_knows_what_a_partition_covers_that_ends_too_early() {
    refused(|paper| paper.entries[0].last = 2_047, Reason::Backwards);
    refused(|paper| paper.entries[1].last = 0, Reason::Backwards);
    // Another marked one is no exception.
    let mut paper = laptop();
    paper.entries.push(Entry::new(HYLE, id(9), 5, 4));
    let result = find(&mut paper, Wanted::Partition(MINE));
    assert_eq!(result, Err(Reason::Backwards));
    // An empty entry is no partition, whatever else it holds.
    accepted(|paper| {
        let old = Entry::new(Entry::EMPTY.kind, MINE, 900_000_800, 7);
        paper.entries.push(old);
    });
}

#[test]
fn rule_3_the_partition_begins_at_a_multiple_of_4096_bytes() {
    let mut paper = laptop();
    for more in 1..8 {
        paper.entries[2].first = 900_000_768 + more;
        assert_eq!(look(&mut paper), Err(Reason::WrongStart), "{more}");
    }
    paper.entries[2].first = 900_000_776;
    look(&mut paper).unwrap();
    // Each large sector is such a multiple.
    let mut paper = with_sectors(4_096);
    paper.entries[2].first = 900_000_769;
    look(&mut paper).unwrap();
}

#[test]
fn rule_3_the_partition_has_room_for_a_block() {
    let mut paper = laptop();
    for more in 0..7 {
        paper.entries[2].last = 900_000_768 + more;
        assert_eq!(look(&mut paper), Err(Reason::NoBlock), "{more}");
    }
    paper.entries[2].last = 900_000_775;
    look(&mut paper).unwrap();
    // One large sector is a block.
    let mut paper = with_sectors(4_096);
    paper.entries[2].last = 900_000_768;
    look(&mut paper).unwrap();
}

// Which partition is used.

#[test]
fn a_partition_with_the_right_number_needs_the_mark() {
    let mut paper = laptop();
    let linux = paper.entries[1].id;
    let result = find(&mut paper, Wanted::Partition(linux));
    assert_eq!(result, Err(Reason::NotMarked));
    // Each byte of the type counts.
    for byte in 0..16 {
        let mut paper = laptop();
        let mut kind = HYLE.bytes();
        kind[byte] ^= 1;
        paper.entries[2].kind = Id::from_bytes(kind);
        let by_number = find(&mut paper, Wanted::Partition(MINE));
        assert_eq!(by_number, Err(Reason::NotMarked));
        let by_disk = find(&mut paper, Wanted::BootDisk(DISK));
        assert_eq!(by_disk, Err(Reason::NoneMarked));
    }
}

#[test]
fn a_marked_partition_needs_the_right_number() {
    let result = find(&mut laptop(), Wanted::Partition(id(9)));
    assert_eq!(result, Err(Reason::NotFound));
    // The number of the disk is none of a partition, and the other way round.
    let result = find(&mut laptop(), Wanted::Partition(DISK));
    assert_eq!(result, Err(Reason::NotFound));
    let result = find(&mut laptop(), Wanted::BootDisk(MINE));
    assert_eq!(result, Err(Reason::OtherDisk));
}

#[test]
fn only_the_boot_disk_counts() {
    for byte in 0..16 {
        let mut other = DISK.bytes();
        other[byte] ^= 1;
        let wanted = Wanted::BootDisk(Id::from_bytes(other));
        assert_eq!(find(&mut laptop(), wanted), Err(Reason::OtherDisk));
    }
}

/// The bootloader says 0 if it does not know the disk.
#[test]
fn a_disk_without_a_number_is_not_the_boot_disk() {
    let nothing = Id::from_bytes([0; 16]);
    let mut paper = laptop();
    paper.header.disk = nothing;
    let result = find(&mut paper, Wanted::BootDisk(nothing));
    assert_eq!(result, Err(Reason::UnknownDisk));
    // Its partition can be named all the same.
    find(&mut paper, Wanted::Partition(MINE)).unwrap();
}

/// The number 0 names nothing, also if a partition has it.
#[test]
fn a_partition_without_a_number_cannot_be_named() {
    let nothing = Id::from_bytes([0; 16]);
    let mut paper = laptop();
    for entry in &mut paper.entries {
        if entry.id == MINE {
            entry.id = nothing;
        }
    }
    let result = find(&mut paper, Wanted::Partition(nothing));
    assert_eq!(result, Err(Reason::NotFound));
    // On the boot disk, only the number of the disk is compared.
    let found = find(&mut paper, Wanted::BootDisk(DISK)).unwrap();
    assert_eq!(found.id, nothing);
}

#[test]
fn of_several_marked_partitions_only_a_number_chooses_one() {
    let good = Entry::new(HYLE, id(9), 950_000_000, 950_000_007);
    // A broken one counts too.
    let short = Entry {
        last: 950_000_000,
        ..good
    };
    let outside = Entry {
        last: 999_999_999,
        ..good
    };
    for other in [good, short, outside] {
        let mut paper = laptop();
        paper.entries.push(other);
        let by_disk = find(&mut paper, Wanted::BootDisk(DISK));
        assert_eq!(by_disk, Err(Reason::SeveralMarked));
        find(&mut paper, Wanted::Partition(MINE)).unwrap();
        let other = find(&mut paper, Wanted::Partition(id(9)));
        assert_eq!(other.is_ok(), paper.entries[3] == good);
    }
}

#[test]
fn two_partitions_with_the_same_number_are_none() {
    for kind in [HYLE, LINUX] {
        let other = Entry::new(kind, MINE, 950_000_000, 950_000_007);
        for place in [0, 3] {
            let mut paper = laptop();
            paper.entries.insert(place, other);
            let result = find(&mut paper, Wanted::Partition(MINE));
            assert_eq!(result, Err(Reason::SeveralFound));
        }
        // Their number does not matter if nobody asks for it.
        let mut paper = laptop();
        paper.entries[0].id = paper.entries[1].id;
        look(&mut paper).unwrap();
    }
}

#[test]
fn a_disk_that_changes_between_the_rounds_gives_nothing() {
    // The first round sees the partition at one place, and the second one at another. The
    // checksum does not match both.
    let mut paper = laptop();
    paper.changes_after = Some(1);
    assert_eq!(look(&mut paper), Err(Reason::ListChecksum));
}

// The partitions of a disk that is not Hyle's.

/// The numbers of all usable partitions that `list` finds with one of these types.
fn listed(paper: &mut Paper, kinds: &[Id]) -> Result<Vec<Id>, Reason<()>> {
    let mut ids = Vec::new();
    list(paper, |partition| {
        assert!(partition.first_sector <= partition.last_sector);
        if partition.is_usable && kinds.contains(&partition.kind) {
            assert!(partition.first_sector >= 34 && partition.last_sector < 1_000_000_000);
            ids.push(partition.id);
        }
    })?;
    Ok(ids)
}

#[test]
fn the_list_has_all_partitions_with_the_types() {
    let mut paper = laptop();
    assert_eq!(listed(&mut paper, &[LINUX]), Ok(vec![id(12)]));
    assert_eq!(
        listed(&mut paper, &[HYLE, id(1), LINUX]),
        Ok(vec![id(11), id(12), MINE])
    );
    assert_eq!(listed(&mut paper, &[id(9)]), Ok(vec![]));
    assert_eq!(listed(&mut paper, &[]), Ok(vec![]));
}

#[test]
fn the_list_says_what_is_not_usable() {
    let mut paper = laptop();
    let last = paper.header.last_usable;
    paper.entries = vec![
        Entry::new(LINUX, id(1), 33, 100),
        Entry::new(LINUX, id(2), 34, 34),
        Entry::new(LINUX, id(4), last, last),
        Entry::new(LINUX, id(5), last, last + 1),
        // It shares sectors with the second one, and begins at an odd place.
        Entry::new(LINUX, id(6), 34, 1_001),
        Entry::new(LINUX, id(7), u64::MAX, u64::MAX),
    ];
    let found = listed(&mut paper, &[LINUX]);
    assert_eq!(found, Ok(vec![id(2), id(4), id(6)]));

    // All of them are there, because they can share sectors with a usable one.
    let mut all = Vec::new();
    list(&mut paper, |partition| {
        all.push((partition.id, partition.first_sector, partition.last_sector));
    })
    .unwrap();
    let entries = paper.entries.iter();
    let expected: Vec<_> = entries
        .map(|entry| (entry.id, entry.first, entry.last))
        .collect();
    assert_eq!(all, expected);
}

#[test]
fn the_list_has_no_partition_that_ends_before_it_begins() {
    let mut paper = laptop();
    paper.entries.push(Entry::new(id(9), id(3), 200, 199));
    // Whatever its type is.
    assert_eq!(listed(&mut paper, &[LINUX]), Err(Reason::Backwards));
    // A wrong checksum counts more, because then nothing in the list is certain.
    paper.header.list_checksum = Some(1);
    assert_eq!(listed(&mut paper, &[LINUX]), Err(Reason::ListChecksum));
}

#[test]
fn the_list_keeps_to_the_rules_for_the_table() {
    let changes: [(fn(&mut Paper), _); 4] = [
        (|paper| paper.first[511] = 0, Reason::NoTable),
        (
            |paper| paper.first[446 + 16 + 4] = 0x0c,
            Reason::OlderEntries,
        ),
        (
            |paper| paper.header.checksum = Some(1),
            Reason::HeaderChecksum,
        ),
        (
            |paper| paper.header.list_checksum = Some(1),
            Reason::ListChecksum,
        ),
    ];
    for (change, reason) in changes {
        let mut paper = laptop();
        change(&mut paper);
        assert_eq!(listed(&mut paper, &[LINUX]), Err(reason));
    }
    for call in 0..3 {
        let mut paper = laptop();
        paper.failing = Some(call);
        assert_eq!(listed(&mut paper, &[LINUX]), Err(Reason::Read(())));
    }
}

// Numbers as text.

#[test]
fn the_type_of_hyle_is_that_of_the_page() {
    let text = "76a45115-a19f-447e-b77c-79a0b278db7c";
    assert_eq!(Id::parse(text), Some(HYLE));
    assert_eq!(HYLE.to_string(), text);
    let bytes = [
        0x15, 0x51, 0xa4, 0x76, 0x9f, 0xa1, 0x7e, 0x44, 0xb7, 0x7c, 0x79, 0xa0, 0xb2, 0x78, 0xdb,
        0x7c,
    ];
    assert_eq!(HYLE.bytes(), bytes);
}

#[test]
fn only_one_form_is_a_number() {
    let right = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";
    let id = Id::parse(right).unwrap();
    assert_eq!(id.to_string(), right);
    assert_eq!(Id::parse(&right.to_uppercase()), Some(id));
    assert_eq!(Id::parse("1B4e28bA-2fa1-41D2-883f-0016d3CCa427"), Some(id));
    // Every character counts, and so does its place.
    for index in 0..right.len() {
        for wrong in [
            "", "-", " ", "g", "G", "/", ":", "@", "`", "+", "é", "00", "--",
        ] {
            let is_dash = right.as_bytes()[index] == b'-';
            if is_dash && wrong == "-" {
                continue;
            }
            let text = format!("{}{wrong}{}", &right[..index], &right[index + 1..]);
            assert_eq!(Id::parse(&text), None, "{text}");
        }
    }
    for wrong in [
        "",
        "1b4e28ba2fa141d2883f0016d3cca427",
        "{1b4e28ba-2fa1-41d2-883f-0016d3cca427}",
        " 1b4e28ba-2fa1-41d2-883f-0016d3cca427",
        "1b4e28ba-2fa1-41d2-883f-0016d3cca427 ",
        "1b4e28b-a2fa1-41d2-883f-0016d3cca427",
        "éééééééééééééééééé",
    ] {
        assert_eq!(Id::parse(wrong), None, "{wrong}");
    }
}

#[test]
fn the_header_of_the_tests_is_the_one_of_the_page() {
    // So that the tests do not agree with the crate by accident: a header by hand, with the
    // checksum from another program.
    let header = Header::new(1_000_000_000);
    assert_eq!((header.own, header.list, header.entries), (1, 2, 128));
    assert_eq!(disk::checksum(b"123456789"), 0xcbf4_3926);
}
