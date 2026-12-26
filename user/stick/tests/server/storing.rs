//! What is on the stick when an answer comes, and the mark for "clean".

use protocol::files::{Create, DISK_FAILED, EntryKind};

use super::image::{self, FAT12, FAT16, FAT32, Kind};
use super::paper::{Cache, Misstep, Part, Stick};
use super::table::{
    Table, look_up, make, make_folder, open, read, remove, rename, values, writing,
};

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
        // One for each job, and one for the mark before the first.
        assert_eq!(table.used[0].count(0x35), 6);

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

/// A name for messages, and what adds the job.
type Change = (&'static str, fn(&mut Table));

/// One job for each kind of change, for a stick that [`furnished`] has made.
const CHANGES: [Change; 13] = [
    ("make a file", |table| {
        table.job(make("new file"));
    }),
    ("make a folder", |table| {
        table.job(make_folder("new"));
    }),
    ("write to an empty file", |table| {
        table.write("empty", None, b"hello");
    }),
    ("write behind the end", |table| {
        table.write("a", None, &[3; 5_000]);
    }),
    ("write in the middle", |table| {
        table.write("a", Some(700), &[4; 100]);
    }),
    ("leave a gap", |table| {
        table.write("a", Some(20_000), b"x");
    }),
    ("make a file empty", |table| {
        table.job(open("a", writing(Create::Never, true)));
    }),
    ("remove a file", |table| {
        table.job(remove("a", EntryKind::File));
    }),
    ("remove a folder", |table| {
        table.job(remove("d", EntryKind::Folder));
    }),
    ("rename", |table| {
        table.job(rename("a", "b"));
    }),
    ("change the case", |table| {
        table.job(rename("a", "A"));
    }),
    ("move", |table| {
        table.job(rename("a", "d/a"));
    }),
    ("replace", |table| {
        table.job(rename("a", "empty"));
    }),
];

/// A clean stick with a file, an empty file and an empty folder.
fn furnished(kind: Kind) -> Stick {
    let mut table = Table::new(image::plain(kind));
    table.job(make("a")).write("a", None, &[2; 3_000]);
    table.job(make("empty")).job(make_folder("d")).quiet();
    assert!(table.run().iter().all(Result::is_ok));
    let stick = table.used.pop().unwrap().plugged_in_again();
    image::assert_clean(&stick.bytes);
    stick
}

#[test]
fn the_mark_comes_before_every_kind_of_change() {
    for kind in [FAT12, FAT16, FAT32] {
        let stick = furnished(kind);
        for (name, change) in CHANGES {
            for cache in [Cache::Stores, Cache::Unknown] {
                let mut stick = Stick::new(stick.bytes.clone(), 512, stick.writable.clone());
                stick.cache = cache;
                let mut table = Table::new(stick);
                change(&mut table);
                table.change(|stick| stick.commands.push([0; 10])).quiet();
                assert!(table.run().iter().all(Result::is_ok), "{name}");
                let commands = numbers(&table.used[0]);
                let commands = commands.into_iter();
                let changes =
                    commands.filter(|(operation, ..)| [0x2a, 0x35, 0].contains(operation));
                let changes: Vec<_> = changes.collect();
                let case = format!("{name}, {}, {changes:?}", kind.name);
                let mark = (0x2a, 0, 1);
                let store = (0x35, 0, 0);
                // The first of the empty commands comes from TEST UNIT READY.
                let begin = changes.iter().position(|one| *one == mark).unwrap();
                assert!(changes[..begin].iter().all(|one| one.0 == 0), "{case}");
                assert_eq!(changes[begin + 1], store, "{case}");
                let end = changes.iter().rposition(|one| one.0 == 0).unwrap();
                let work = &changes[begin + 2..end];
                assert!(!work.is_empty(), "{case}");
                assert!(!work.contains(&mark), "{case}");
                // Afterwards, it leaves alone, and after everything else is stored.
                let clean = &changes[end + 1..];
                match cache {
                    Cache::Stores => {
                        assert_eq!(work.last(), Some(&store), "{case}");
                        assert!(clean.ends_with(&[mark, store]), "{case}");
                        assert!(matches!(clean.len(), 2 | 4), "{case}");
                        assert!(clean.len() == 2 || clean[1] == store, "{case}");
                    }
                    _ => assert_eq!(clean.last(), Some(&mark), "{case}"),
                }
            }
        }
    }
}

#[test]
fn the_mark_is_there_whenever_something_differs() {
    for kind in [FAT12, FAT32] {
        let (place, bit) = mark(kind);
        let old = furnished(kind);
        for (name, change) in CHANGES {
            let run = |cut: usize| {
                let mut stick = Stick::new(old.bytes.clone(), 512, old.writable.clone());
                stick.stored = Some(old.bytes.clone());
                stick.gone_at = Some(cut);
                let mut table = Table::new(stick);
                change(&mut table);
                table.quiet().run();
                table.used.pop().unwrap()
            };
            let right = run(usize::MAX);
            assert_eq!(right.bytes[place] & bit, 0);
            let mut different = 0;
            // The image with FAT32 is large. So there, this cuts only after the orders that change
            // something.
            let parts = right.parts.iter().enumerate();
            let parts = parts.filter(|(_, part)| kind.name != "FAT32" || **part == Part::DataOut);
            let cuts = parts.map(|(index, _)| index + 1);
            for cut in [0].into_iter().chain(cuts) {
                let stick = run(cut);
                let case = format!("{name}, {}, order {cut}", kind.name);
                let stored = stick.stored.as_ref().unwrap();
                let is_marked = stick.bytes[place] & bit != 0;
                let is_same = stick.bytes == old.bytes;
                if is_same || is_marked {
                    // If anything but the mark differs, not even the loss of the cache takes it
                    // away.
                    let differences = stick.bytes.iter().zip(&old.bytes);
                    let mut differences = differences.enumerate().filter(|(_, (a, b))| a != b);
                    let has_changed = differences.any(|(index, _)| index != place);
                    assert!(!has_changed || stored[place] & bit != 0, "{case}");
                    different += usize::from(has_changed);
                    continue;
                }
                // It is clean again. Everything has arrived, and all but the mark is stored.
                assert!(stick.bytes == right.bytes, "{case}");
                let mut stored = stored.clone();
                stored[place] &= !bit;
                assert!(stored == right.bytes, "{case}");
            }
            assert!(different > 0, "{name}");
        }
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
    table.job(make("notes.txt")).quiet();
    table.change(|stick| stick.commands.clear());
    table.write("notes.txt", None, b"hello");
    table.change(|stick| {
        let expected = [
            (0x2a, 64, 1),
            (0x35, 0, 0),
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
    let clean = [(0x2a, 65, 1), (0x35, 0, 0), (0x2a, 64, 1), (0x35, 0, 0)];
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
