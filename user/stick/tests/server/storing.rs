//! What is on the stick when an answer comes, and the mark for "clean".

use protocol::files::{DISK_FAILED, EntryKind};

use super::image::{self, FAT12, FAT16, FAT32, Kind};
use super::paper::{Cache, Misstep, Stick};
use super::table::{Table, look_up, make, make_folder, read, remove, rename, values};

/// Returns the byte and the bit that mark a file system as "in use".
fn mark(kind: Kind) -> (usize, u8) {
    (if kind.name == "FAT32" { 65 } else { 37 }, 1)
}

#[test]
fn everything_is_stored_before_the_answer() {
    for kind in [FAT12, FAT16, FAT32] {
        let mut table = Table::new(image::plain(kind));
        table.job(make_folder("d")).job(make("d/a"));
        table
            .write("d/a", None, &[7; 65_536])
            .job(rename("d/a", "b"));
        table.job(remove("d", EntryKind::Folder));
        // Somebody pulls it out right after the last answer.
        table.change(|stick| stick.gone_at = Some(stick.orders));
        // The stand-in checks after each job that nothing is only in the cache.
        assert!(table.run().iter().all(Result::is_ok));
        assert_eq!(table.used[0].count(0x35), 5);

        let (place, bit) = mark(kind);
        assert_eq!(table.used[0].bytes[place] & bit, bit);
        // Apart from the mark, and from the number of free clusters, all is right.
        let (text, _) = image::check(&table.used[0].bytes);
        assert!(!text.contains("lost") && !text.contains("chain"), "{text}");
        table.again().job(read("b", 0, 65_536));
        assert_eq!(table.run_one().unwrap().1, vec![7; 65_536]);
    }
}

#[test]
fn the_mark_comes_after_a_second() {
    for kind in [FAT12, FAT16, FAT32] {
        let (place, bit) = mark(kind);
        let mut table = Table::new(image::plain(kind));
        table.job(look_up("x")).quiet().job(make("a"));
        table.change(move |stick| assert_eq!(stick.bytes[place] & bit, bit));
        table.quiet();
        table.change(move |stick| {
            assert_eq!(stick.bytes[place] & bit, 0);
            assert_eq!(stick.unstored, 0);
            image::assert_clean(&stick.bytes);
        });
        // The same stick goes on, and gets marked again.
        table.write("a", None, b"more").quiet().job(read("a", 0, 9));
        let results = table.run();
        assert_eq!(results[3].as_ref().unwrap().1, b"more");
        assert_eq!(table.opened, [true]);
        image::assert_clean(&table.used[0].bytes);
    }
}

#[test]
fn reading_writes_nothing() {
    let mut table = Table::new(image::plain(FAT32));
    table.job(make("a")).write("a", None, &[1; 5_000]);
    assert!(table.run().iter().all(Result::is_ok));
    table.again();
    table.job(read("a", 0, 5_000)).job(look_up("a")).quiet();
    table.job(read("a", 0, 5_000));
    assert!(table.run().iter().all(Result::is_ok));
    assert_eq!(table.used[0].count(0x2a) + table.used[0].count(0x35), 0);
}

#[test]
fn sticks_without_the_command_for_the_cache_work() {
    for (cache, count) in [(Cache::Unknown, 1), (Cache::Hangs, 1)] {
        let mut stick = image::plain(FAT16);
        stick.cache = cache;
        let mut table = Table::new(stick);
        table.job(make("a")).write("a", None, b"x").quiet();
        assert!(table.run().iter().all(Result::is_ok), "{:?}", table.log);
        let stick = &table.used[0];
        assert_eq!(stick.count(0x35), count);
        assert_eq!(stick.resets, usize::from(cache == Cache::Hangs));
        assert_eq!(table.log.len(), 2);
        image::assert_clean(&stick.bytes);
    }
}

#[test]
fn a_stick_can_refuse_the_command_for_the_cache_in_a_way_that_needs_a_reset() {
    for cache in [
        Cache::Refuses,
        Cache::LosesStep(2),
        Cache::LosesStep(3),
        Cache::LosesStep(255),
    ] {
        let mut stick = image::plain(FAT16);
        stick.cache = cache;
        let mut table = Table::new(stick);
        table.job(make("a")).write("a", None, b"x").quiet();
        table.write("a", None, b"y").quiet().job(read("a", 0, 9));
        let results = table.run();
        assert!(results.iter().all(Result::is_ok), "{:?}", table.log);
        assert_eq!(results[3].as_ref().unwrap().1, b"xy");
        // Twice in a row, and never again.
        assert_eq!((table.used[0].count(0x35), table.used[0].resets), (2, 2));
        assert_eq!(table.log.len(), 2, "{:?}", table.log);
        image::assert_clean(&table.used[0].bytes);
    }
}

/// Lets the next commands for the cache go wrong like this, one after the other. Each of them is
/// known by the number of its order: the first comes `distance` orders from now.
fn spoil(stick: &mut Stick, distance: usize, missteps: &[Misstep]) {
    for (index, misstep) in missteps.iter().enumerate() {
        // After the command that has failed comes the reset, and then the next one.
        let order = stick.orders + distance + 2 * index;
        stick.missteps.insert(order, *misstep);
    }
}

/// How many orders come before the command for the cache if a file is overwritten in place: one
/// WRITE.
const BEFORE: usize = 3;

#[test]
fn one_refusal_of_the_command_for_the_cache_is_not_enough() {
    let mut table = Table::new(image::plain(FAT16));
    table.job(make("a")).write("a", None, &[1; 512]);
    for byte in [2, 3] {
        table.change(|stick| spoil(stick, BEFORE, &[Misstep::Refuses]));
        table.write("a", Some(0), &[byte; 512]);
    }
    table.change(|stick| {
        assert_eq!((stick.resets, stick.missteps.len()), (2, 0));
        stick.commands.clear();
    });
    table.write("a", Some(0), &[4; 512]);
    // It still gets the command.
    table.change(|stick| assert_eq!(stick.count(0x35), 1));
    assert!(table.run().iter().all(Result::is_ok), "{:?}", table.log);
}

#[test]
fn a_bad_line_says_nothing_about_the_command_for_the_cache() {
    for missteps in [
        [Misstep::Line, Misstep::Line],
        [Misstep::Line, Misstep::Refuses],
        [Misstep::Refuses, Misstep::Line],
    ] {
        let mut table = Table::new(image::plain(FAT16));
        table.job(make("a")).write("a", None, &[1; 512]);
        table.change(move |stick| spoil(stick, BEFORE, &missteps));
        table.write("a", Some(0), &[2; 512]);
        let results = table.run();
        assert_eq!(values(&results[2]), Err(DISK_FAILED));
        let last = table.log.last().unwrap();
        assert!(last.starts_with("WARN stick: given up: "), "{last}");
    }
    // No answer is reason enough, also after a refusal.
    let mut table = Table::new(image::plain(FAT16));
    table.job(make("a")).write("a", None, &[1; 512]);
    table.change(|stick| spoil(stick, BEFORE, &[Misstep::Refuses, Misstep::TooLong]));
    table.write("a", Some(0), &[2; 512]);
    table.change(|stick| stick.commands.clear());
    table.write("a", Some(0), &[3; 512]);
    assert!(table.run().iter().all(Result::is_ok), "{:?}", table.log);
    assert_eq!(table.used[0].count(0x35), 0);
}

#[test]
fn a_cache_that_cannot_be_stored_is_an_error() {
    let mut table = Table::new(image::plain(FAT16));
    table.job(make("a")).change(|stick| {
        stick.reasons.push_back((Some(0x35), 3, 0x0c));
    });
    table.write("a", None, b"x").write("a", Some(0), b"y");
    let results = table.run();
    assert_eq!(values(&results[1]), Err(DISK_FAILED));
    assert!(results[2].is_ok());
}

#[test]
fn writes_that_follow_each_other_are_joined() {
    let mut table = Table::new(image::plain(FAT16));
    table.job(make("a")).write("a", None, &[7; 65_536]);
    table.change(|stick| stick.commands.clear());
    // The clusters are there already, and size and time stay the same. So there is only data.
    table.write("a", Some(0), &[8; 65_536]);
    table.change(|stick| {
        let writes = stick.commands.iter().filter(|command| command[0] == 0x2a);
        let counts: Vec<_> = writes.map(|command| command[8]).collect();
        assert_eq!(counts, [128]);
    });
    table.job(read("a", 0, 65_536));
    let results = table.run();
    assert_eq!(results[3].as_ref().unwrap().1, vec![8; 65_536]);
}

#[test]
fn a_failed_write_leaves_no_wrong_number_in_ram() {
    let mut table = Table::new(image::plain(FAT32));
    table.job(make("a"));
    table.change(|stick| {
        // The second command is the first write: it gives the file its cluster.
        let next = stick.commands.len();
        stick.reasons_at.insert(next + 1, (3, 0x0c));
    });
    table.write("a", None, b"x").job(make("b")).quiet();
    let results = table.run();
    assert_eq!(values(&results[1]), Err(DISK_FAILED));
    assert!(results[2].is_ok());
    let bytes = &table.used[0].bytes;
    // The library had counted this cluster as used.
    let (text, _) = image::check(bytes);
    assert!(
        !text.contains("summary") && !text.contains("chain"),
        "{text}"
    );
    // A part of a write can be there. So it does not say any more that all is clean.
    let (place, bit) = mark(FAT32);
    assert_eq!(bytes[place] & bit, bit);
}

/// `docs/design/stick.md` has these commands as its example.
#[test]
fn the_example_of_the_design_page_is_true() {
    let mut table = Table::new(image::in_mbr(FAT32));
    table.job(make("notes.txt"));
    table.change(|stick| stick.commands.clear());
    table.write("notes.txt", None, b"hello");
    table.change(|stick| {
        let expected = [
            (0x28, 616, 8),
            (0x2a, 96, 1),
            (0x2a, 619, 1),
            (0x2a, 1_143, 1),
            (0x2a, 1_142, 1),
            (0x35, 0, 0),
        ];
        assert_eq!(numbers(stick), expected);
        let sector = |number: usize| &stick.bytes[number * 512..][..512];
        // The file has cluster 3, and that is its last one.
        assert_eq!(sector(96)[12..16], [0xff, 0xff, 0xff, 0x0f]);
        assert_eq!(sector(96), sector(619));
        assert!(sector(1_143).starts_with(b"hello\0"));
        // The label is the first entry, and the name fits into the short form.
        let entry = sector(1_142)
            .chunks(32)
            .find(|entry| entry.starts_with(b"NOTES   TXT"));
        assert_eq!(entry.unwrap()[26..], [3, 0, 5, 0, 0, 0]);
        stick.commands.clear();
    });
    table.quiet();
    assert!(table.run().iter().all(Result::is_ok));
    let clean = [(0x2a, 65, 1), (0x2a, 64, 1), (0x35, 0, 0)];
    assert_eq!(numbers(&table.used[0]), clean);
}

/// The operation, the first sector, and the number of sectors of each command.
fn numbers(stick: &Stick) -> Vec<(u8, u32, u16)> {
    let commands = stick.commands.iter();
    let numbers = commands.map(|command| {
        let first = u32::from_be_bytes(command[2..6].try_into().unwrap());
        (
            command[0],
            first,
            u16::from_be_bytes([command[7], command[8]]),
        )
    });
    numbers.collect()
}
