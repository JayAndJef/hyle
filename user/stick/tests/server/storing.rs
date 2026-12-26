//! What is on the stick when an answer comes, and the mark for "clean".

use protocol::files::{DISK_FAILED, EntryKind};

use super::image::{self, FAT12, FAT16, FAT32, Kind};
use super::paper::Cache;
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
