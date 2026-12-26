//! Which devices the server uses, and where it finds the file system.

use super::image::{self, Entry, FAT12, FAT16, FAT32, KINDS, MIDDLE_SECTORS, mbr};
use super::paper::{NAME, Stick};
use super::table::{Table, list, listed, make, values};
use stick::Release;

/// Uses a stick, and returns what the log says about it.
fn log_of(stick: Stick) -> Vec<String> {
    let mut table = Table::new(stick);
    table.job(list(""));
    table.steps.clear();
    assert!(table.run().is_empty());
    let name = String::from_utf8_lossy(&NAME[..8]).into_owned();
    assert!(table.log.iter().all(|line| !line.contains(&name)));
    table.log
}

/// Checks that a stick is refused for this reason, and that nothing on it changes.
fn assert_refused(stick: Stick, reason: &str) {
    let before = stick.bytes.clone();
    let mut table = Table::new(stick);
    assert!(table.run().is_empty());
    let expected = format!("WARN stick: Hyle cannot use the stick 0781:5567: {reason}");
    assert_eq!(table.log, [expected]);
    assert_eq!(table.released, [Release::Forget]);
    assert!(table.opened.is_empty());
    let stick = table.used.pop().unwrap();
    assert_eq!(stick.count(0x2a), 0);
    assert!(stick.bytes == before, "something has changed");
}

const NO_FILE_SYSTEM: &str = "it has no file system of the kind FAT";

#[test]
fn every_kind_is_found_without_a_table() {
    for kind in KINDS {
        let mut table = Table::new(image::plain(kind));
        table.job(list(""));
        assert_eq!(listed(&table.run_one()), Vec::<String>::new());
        let first = format!(
            "stick: /usb is a stick with {}, {} MiB, 0781:5567",
            kind.name,
            kind.size / 1_024
        );
        assert_eq!(table.log, [first.as_str(), "stick: /usb is gone"]);
        assert_eq!(table.opened, [true]);
        // Nothing was written, because nobody has changed anything.
        assert_eq!(table.used[0].count(0x2a), 0);
    }
}

#[test]
fn every_kind_is_found_in_a_partition() {
    for kind in KINDS {
        let stick = image::in_mbr(kind);
        let writable = stick.writable.clone();
        let before = stick.bytes.clone();
        let mut table = Table::new(stick);
        table.job(make("a file with a long name"));
        assert!(table.run_one().is_ok());

        let stick = table.used.pop().unwrap();
        let start = writable.start as usize * stick.sector;
        let end = writable.end as usize * stick.sector;
        assert!(stick.bytes[..start] == before[..start]);
        assert!(stick.bytes[end..] == before[end..]);
        image::assert_clean(&stick.bytes[start..end]);
    }
}

/// A stick whose partition 1 has this file system at sector 64, and a table with these entries.
fn with_entries(entries: &[Entry]) -> Stick {
    let mut stick = image::in_mbr(FAT12);
    stick.bytes[..512].copy_from_slice(&mbr(entries));
    stick
}

#[test]
fn the_type_in_the_table_decides() {
    let count = 2_880;
    for kind in 0..=255 {
        let log = log_of(with_entries(&[(kind, 64, count)]));
        let is_right = matches!(kind, 1 | 4 | 6 | 0x0b | 0x0c | 0x0e | 0x83);
        assert_eq!(log[0].starts_with("stick: /usb"), is_right, "{kind:#x}");
    }
}

#[test]
fn the_first_partition_with_a_file_system_counts() {
    let right = (6, 64, 2_880);
    for entries in [
        // Another type, an empty one, one without a file system, and one that is outside.
        [(0x82, 1, 10), (0, 0, 0), (0x83, 20, 10), right],
        [(6, 5_000, 10), (6, 64, 0), (6, 0, 64), right],
        [(6, u32::MAX, u32::MAX), right, (6, 3_000, 1), (0, 0, 0)],
    ] {
        let log = log_of(with_entries(&entries));
        assert!(log[0].starts_with("stick: /usb is a stick"), "{log:?}");
    }
}

#[test]
fn partitions_in_an_mbr_must_not_share_sectors() {
    let shared = "two of its partitions share sectors";
    let right = (6, 64, 2_880);
    let end = 64 + 2_880;
    for other in [
        // One sector at each end, or in the middle.
        (6, end - 1, 1),
        (6, 63, 2),
        (6, 64, 1),
        (0x83, 1_000, 10),
        // It covers the right one, and also the table, or all sectors that have a number.
        (7, 1, 3_000),
        (0x17, 0, 3_000),
        (0xef, 10, u32::MAX),
        // It is not on the stick, apart from its first sector.
        (6, end - 1, 1_000_000),
        // The same one twice, and types that mean nothing to Hyle.
        right,
        (0xff, 100, 100),
        (0x80, 100, 100),
        // An extended one contains others, but none of the first four.
        (5, 1_000, 10),
        (0x0f, 10, 3_000),
        (0x85, end - 1, 50),
    ] {
        let none = (0, 0, 0);
        for entries in [
            [right, other, none, none],
            [other, none, none, right],
            [none, (7, 5_000, 10), right, other],
        ] {
            assert_refused(with_entries(&entries), shared);
        }
    }
    // Two others share sectors, and not the one for Hyle.
    assert_refused(
        with_entries(&[right, (7, 2_950, 10), (5, 2_959, 1)]),
        shared,
    );
}

#[test]
fn some_entries_in_an_mbr_cover_nothing() {
    let right = (6, 64, 2_880);
    let end = 64 + 2_880;
    for entries in [
        // Type 0 means "empty", whatever else is there.
        [(0, 64, 2_880), right, (0, 0, u32::MAX), (0, 1_000, 1)],
        // These have no sectors.
        [(7, 1_000, 0), right, (5, 64, 0), (6, 0, 0)],
        // Those next to it.
        [(5, 1, 63), (0x83, end, 100), right, (0, 0, 0)],
    ] {
        let mut table = Table::new(with_entries(&entries));
        table.job(make("a"));
        assert!(table.run_one().is_ok(), "{:?}", table.log);
    }
}

#[test]
fn the_reason_is_not_a_table_without_sense() {
    // The first sector of NTFS has a program and text where the entries would be.
    let mut stick = Stick::new(image::junk(512 * 100), 512, 0..0);
    stick.bytes[446..510].fill(0xf4);
    stick.bytes[510..512].copy_from_slice(&[0x55, 0xaa]);
    let mut table = Table::new(stick);
    assert!(table.run().is_empty());
    assert!(!table.log[0].contains("share"), "{:?}", table.log);
}

#[test]
fn partitions_in_a_gpt_must_not_share_sectors() {
    // `sfdisk` makes no such table. So this changes a good one, with its checksums.
    let shared = "two of its partitions share sectors";
    let good = in_gpt("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7");
    // The one for EFI has the sectors 100 to 299.
    for (last, reason) in [
        (299_u64, None),
        (300, Some(shared)),
        (u64::MAX, Some(shared)),
        (
            99,
            Some("it has a wrong table: a partition ends before it begins"),
        ),
    ] {
        let mut stick = Stick::new(good.bytes.clone(), 512, 300..3_180);
        stick.bytes[1_024 + 40..1_024 + 48].copy_from_slice(&last.to_le_bytes());
        let list = checksum(&stick.bytes[1_024..1_024 + 128 * 128]);
        stick.bytes[512 + 88..512 + 92].copy_from_slice(&list.to_le_bytes());
        stick.bytes[512 + 16..512 + 20].fill(0);
        let header = checksum(&stick.bytes[512..512 + 92]);
        stick.bytes[512 + 16..512 + 20].copy_from_slice(&header.to_le_bytes());
        match reason {
            Some(reason) => assert_refused(stick, reason),
            None => assert!(log_of(stick)[0].starts_with("stick: /usb is a stick")),
        }
    }
}

#[test]
fn a_partition_behind_the_last_usable_sector_does_not_count() {
    let good = in_gpt("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7");
    // The one with the file system has the sectors 300 to 3,179.
    for (last_usable, is_right) in [(3_179_u64, true), (3_178, false)] {
        let mut stick = Stick::new(good.bytes.clone(), 512, 300..3_180);
        stick.bytes[512 + 48..512 + 56].copy_from_slice(&last_usable.to_le_bytes());
        stick.bytes[512 + 16..512 + 20].fill(0);
        let header = checksum(&stick.bytes[512..512 + 92]);
        stick.bytes[512 + 16..512 + 20].copy_from_slice(&header.to_le_bytes());
        if is_right {
            assert!(log_of(stick)[0].starts_with("stick: /usb is a stick"));
        } else {
            assert_refused(stick, NO_FILE_SYSTEM);
        }
    }
}

/// The checksum of a GPT, which is CRC-32.
fn checksum(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |mut sum, byte| {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = (sum >> 1) ^ (0xedb8_8320 * (sum & 1));
        }
        sum
    })
}

#[test]
fn a_partition_must_be_large_enough() {
    let outside = "its file system or partition is larger than its place";
    assert_refused(with_entries(&[(6, 64, 2_879)]), outside);
    // There are 100 sectors behind it.
    assert!(log_of(with_entries(&[(6, 64, 2_980)]))[0].contains("/usb is"));
    assert_refused(with_entries(&[(6, 64, 2_981)]), outside);
    assert_refused(with_entries(&[(6, 64, u32::MAX)]), outside);

    // Without a table, the stick itself can be too small.
    let mut stick = image::plain(FAT16);
    stick.bytes.truncate(stick.bytes.len() - 512);
    assert_refused(stick, outside);
}

#[test]
fn a_stick_without_a_file_system_is_not_touched() {
    let empty = |bytes| Stick::new(bytes, 512, 0..0);
    assert_refused(empty(vec![0; 100_000 / 512 * 512]), NO_FILE_SYSTEM);
    assert_refused(empty(vec![0xff; 512]), NO_FILE_SYSTEM);
    assert_refused(empty(image::junk(512 * 100)), NO_FILE_SYSTEM);
    let mut bytes = image::junk(512 * 100);
    bytes[..512].copy_from_slice(&mbr(&[(0x0c, 10, 20), (0x83, 40, 60)]));
    assert_refused(empty(bytes), NO_FILE_SYSTEM);
}

#[test]
fn a_wrong_file_system_is_refused() {
    // The table of FAT32 is too short for its clusters, and the top folder is nowhere.
    for (place, bytes) in [(36, 1_u32), (44, 0), (44, u32::MAX)] {
        let mut stick = image::plain(FAT32);
        stick.bytes[place..place + 4].copy_from_slice(&bytes.to_le_bytes());
        assert_refused(stick, "its file system is damaged");
    }
}

/// Makes a table of the kind GPT with `sfdisk`, which needs no permissions for a file.
fn in_gpt(kind: &str) -> Stick {
    let inside = image::make(FAT12);
    let bytes = vec![0; 4_000 * 512];
    let mut bytes = image::with_file(&bytes, |path| {
        let script = format!(
            "printf 'label: gpt\\nstart=100, size=200, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B\\n\
             start=300, size=2880, type={kind}\\n' | sfdisk -q {path}"
        );
        let (text, has_worked) = image::run("sh", &["-c", &script]);
        assert!(has_worked, "{text}");
        std::fs::read(path).unwrap()
    });
    // The partition for EFI has a file system too.
    let small = image::make(image::Kind {
        size: 100,
        arguments: &["-F", "12"],
        ..FAT12
    });
    bytes[100 * 512..][..small.len()].copy_from_slice(&small);
    bytes[300 * 512..][..inside.len()].copy_from_slice(&inside);
    Stick::new(bytes, 512, 300..3_180)
}

#[test]
fn a_gpt_is_understood() {
    for kind in [
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7",
        "0FC63DAF-8483-4772-8E79-3D69D8477DE4",
    ] {
        let mut table = Table::new(in_gpt(kind));
        table.job(make("a"));
        assert!(table.run_one().is_ok(), "{:?}", table.log);
    }
    // Swap.
    let stick = in_gpt("0657FD6D-A4AB-43C4-84E5-0933C84B4F4F");
    assert_refused(stick, NO_FILE_SYSTEM);
}

#[test]
fn a_damaged_gpt_does_not_count() {
    let mut stick = in_gpt("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7");
    stick.bytes[512 + 40] ^= 1;
    let last = stick.bytes.len() - 512;
    let log = log_of(Stick::new(stick.bytes.clone(), 512, 300..3_180));
    // The rules for the tables of Hyle allow no use of the second copy.
    assert!(log[0].contains("it has a wrong table: "), "{log:?}");
    stick.bytes[last] ^= 1;
    assert!(log_of(stick)[0].contains("it has a wrong table: "));
}

#[test]
fn other_devices_are_refused() {
    // A tape, a unit that does not exist, and a stick that sends nothing.
    for first in [1, 0x20, 0x7f, 5] {
        let mut stick = image::plain(FAT12);
        stick.inquiry[0] = first;
        assert_refused(stick, "it is no disk");
    }
    let mut stick = image::plain(FAT12);
    stick.missteps.insert(1, super::paper::Misstep::Short(0));
    assert_refused(stick, "it is no disk");
}

#[test]
fn sizes_that_cannot_be_used_are_refused() {
    let sizes = "its sectors have none of the sizes 512, 1,024, 2,048 and 4,096";
    for (last, sector, reason) in [
        (1_000_u32, 520_u32, sizes),
        (1_000, 0, sizes),
        (1_000, 8_192, sizes),
        (1_000, u32::MAX, sizes),
        (u32::MAX, 512, "it has more than 2 TiB"),
    ] {
        let mut stick = image::plain(FAT12);
        let mut answer = [0; 8];
        answer[..4].copy_from_slice(&last.to_be_bytes());
        answer[4..].copy_from_slice(&sector.to_be_bytes());
        stick.capacity = Some(answer);
        assert_refused(stick, reason);
    }
}

#[test]
fn a_stick_has_five_seconds_to_get_ready() {
    let mut stick = image::plain(FAT12);
    stick.not_ready = 40;
    assert!(log_of(stick)[0].contains("/usb is"));

    for (not_ready, no_card, reason) in [
        (1_000, false, "it does not get ready"),
        (0, true, "it has no card"),
    ] {
        let mut stick = image::plain(FAT12);
        stick.not_ready = not_ready;
        stick.no_card = no_card;
        let mut table = Table::new(stick);
        assert!(table.run().is_empty());
        assert!(table.log[0].ends_with(reason), "{:?}", table.log);
        assert!((6_000..6_500).contains(&table.now), "{}", table.now);
    }
}

#[test]
fn a_card_that_changes_at_the_start_does_not_matter() {
    let mut stick = image::plain(FAT12);
    for _ in 0..3 {
        stick.reasons.push_back((None, 6, 0x28));
        stick.reasons.push_back((None, 6, 0x29));
    }
    assert!(log_of(stick)[0].contains("/usb is"));
}

#[test]
fn a_stick_can_be_protected() {
    let mut table = Table::new(image::plain(FAT16));
    table.job(make("b"));
    assert!(table.run_one().is_ok());
    let mut stick = table.used.pop().unwrap().plugged_in_again();
    stick.is_protected = true;
    let mut table = Table::new(stick);
    // This comes before everything that the position could do wrong.
    table.write("b", Some(9_000_000), b"x");
    assert_eq!(values(&table.run_one()), Err(protocol::Error::NotAllowed));
    let stick = table.used.pop().unwrap().plugged_in_again();
    let mut table = Table::new(stick);
    table.job(make("a")).job(list(""));
    let results = table.run();
    assert_eq!(values(&results[0]), Err(protocol::Error::NotAllowed));
    assert!(results[1].is_ok());
    assert_eq!(table.opened, [false]);
    assert_eq!(
        table.log[0],
        "stick: /usb is a stick with FAT16, 8 MiB, 0781:5567, only for reading"
    );
    assert_eq!(table.used[0].count(0x2a), 0);
}

#[test]
fn unknown_settings_count_as_writable() {
    let mut stick = image::plain(MIDDLE_SECTORS);
    stick.has_no_modes = true;
    let mut table = Table::new(stick);
    table.job(make("a"));
    assert!(table.run_one().is_ok());
}

#[test]
fn a_stick_that_was_not_left_cleanly_is_used() {
    for (kind, place, bit) in [(FAT12, 37, 1), (FAT16, 37, 1), (FAT32, 65, 1)] {
        let mut stick = image::plain(kind);
        stick.bytes[place] |= bit;
        let mut table = Table::new(stick);
        table.job(make("a"));
        assert!(table.run_one().is_ok());
        assert_eq!(
            table.log[1],
            "WARN stick: it was not left cleanly. Check it on another computer"
        );
        // Only a check may take the mark away.
        assert_eq!(table.used[0].bytes[place] & bit, bit);
    }
}

#[test]
fn a_stick_that_counts_wrong_is_used() {
    for missing in [1, 512, u32::MAX / 2] {
        let mut stick = image::plain(FAT12);
        stick.always_missing = missing;
        let mut table = Table::new(stick);
        table.job(make("a")).write("a", None, &[7; 5_000]);
        assert!(table.run().iter().all(Result::is_ok));
    }
}

#[test]
fn a_new_card_is_a_new_stick() {
    let mut table = Table::new(image::plain(FAT12));
    let other = image::make(FAT12);
    table.job(make("first"));
    table.change(move |stick| {
        stick.bytes = other;
        stick.reasons.push_back((None, 6, 0x28));
    });
    table.write("first", None, b"wrong").job(list(""));
    let results = table.run();
    assert!(results[0].is_ok());
    assert_eq!(values(&results[1]), Err(protocol::files::DISK_FAILED));
    assert_eq!(listed(&results[2]), Vec::<String>::new());
    assert_eq!(table.released, [Release::Keep, Release::Forget]);
    assert_eq!(table.opened.len(), 2);
    // Nothing that was meant for the first one is on the second one.
    assert!(table.used[0].bytes == image::make(FAT12));
}

#[test]
fn a_card_that_always_changes_is_given_up() {
    let mut stick = image::plain(FAT12);
    for _ in 0..100 {
        // Reading fails, after the commands at the start.
        stick.reasons.push_back((Some(0x28), 6, 0x28));
    }
    let mut table = Table::new(stick);
    assert!(table.run().is_empty());
    let last = table.log.last().unwrap();
    assert!(last.ends_with("its card changes again and again"), "{last}");
    assert_eq!(table.released.len(), 11);
}
