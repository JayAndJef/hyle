//! Every job, with its errors.

use protocol::Error;
use protocol::files::{
    Create, DISK_FAILED, EntryKind, FULL, How, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, TOO_FAR,
};
use stick::Job;

use super::image::{self, FAT12, FAT16, FAT32, KINDS, LARGE_SECTORS};
use super::table::{
    DATE, Table, list, listed, look_up, make, make_folder, open, read, remove, rename, values,
    writing,
};

const FILE: EntryKind = EntryKind::File;
const FOLDER: EntryKind = EntryKind::Folder;

/// A stick with the folders `d` and `d/e`, the file `d/f` with 3 bytes, and the empty file `g`.
fn furnished() -> Table {
    let mut table = Table::new(image::plain(FAT16));
    table.job(make_folder("d")).job(make_folder("d/e"));
    table.job(make("d/f")).write("d/f", Some(0), b"abc");
    table.job(make("g"));
    assert!(table.run().iter().all(Result::is_ok));
    table.again();
    table
}

/// Checks how jobs end on that stick. Each one begins with the same stick.
fn assert_errors(cases: &[(Job, Error)]) {
    let stick = furnished();
    let bytes = stick.sticks[0].bytes.clone();
    let mut table = stick;
    for (job, _) in cases {
        table.job(job.clone());
    }
    let results = table.run();
    for (result, (job, error)) in results.iter().zip(cases) {
        assert_eq!(values(result), Err(*error), "{job:?}");
    }
    assert_eq!(results.len(), cases.len());
    assert!(
        table.used[0].bytes == bytes,
        "a job that fails has changed something"
    );
}

#[test]
fn the_example_of_the_specification_works() {
    for kind in KINDS {
        let mut table = Table::new(image::in_mbr(kind));
        table.job(make("a.txt")).write("a.txt", Some(0), b"hello");
        table.job(read("a.txt", 0, 65_536)).job(read("a.txt", 5, 1));
        let results = table.run();
        assert_eq!(values(&results[0]), Ok(([1, 0, DATE], Some("a.txt"))));
        assert_eq!(values(&results[1]), Ok(([5, 5, 0], None)));
        assert_eq!(values(&results[2]), Ok(([5, 0, 0], None)));
        assert_eq!(results[2].as_ref().unwrap().1, b"hello");
        assert_eq!(values(&results[3]), Ok(([0, 0, 0], None)));

        // Another computer can read it.
        let stick = &table.used[0];
        let place = stick.writable.start as usize * stick.sector;
        let size = (stick.writable.end - stick.writable.start) as usize * stick.sector;
        let (text, has_worked) = image::with_file(&stick.bytes[place..place + size], |path| {
            image::run("mtype", &["-i", path, "::a.txt"])
        });
        assert!(has_worked && text == "hello", "{text}");
    }
}

#[test]
fn files_of_another_computer_can_be_read() {
    let image = image::make(FAT32);
    let content = image::junk(200_000);
    let image = image::with_file(&content, |file| {
        image::with_file(&image, |path| {
            for arguments in [
                &["-i", path, "::Ordner"][..],
                &["-i", path, "::Ordner/zwei"],
            ] {
                let (text, has_worked) = image::run("mmd", arguments);
                assert!(has_worked, "{text}");
            }
            let to = "::Ordner/zwei/Ein langer Name für eine Datei.bin";
            let (text, has_worked) = image::run("mcopy", &["-i", path, file, to]);
            assert!(has_worked, "{text}");
            std::fs::read(path).unwrap()
        })
    });
    let sectors = image.len() as u64 / 512;
    let mut table = Table::new(super::paper::Stick::new(image, 512, 0..sectors));
    table.job(list("Ordner/zwei"));
    let names = listed(&table.run_one());
    assert_eq!(names.len(), 1);
    // `mcopy` converts names by the language of the computer, so only the start is certain.
    assert!(names[0].starts_with("Ein langer Name f"), "{names:?}");
    let path = format!("Ordner/zwei/{}", names[0]);
    table.again();
    for position in (0..200_000).step_by(65_536) {
        table.job(read(&path, position, 65_536));
    }
    let read: Vec<u8> = table
        .run()
        .iter()
        .flat_map(|result| result.as_ref().unwrap().1.clone())
        .collect();
    assert!(read == content);
}

#[test]
fn look_up_describes() {
    let mut table = furnished();
    for path in ["", "d", "D/E", "d/F", "G"] {
        table.job(look_up(path));
    }
    let results = table.run();
    let results: Vec<_> = results
        .iter()
        .map(|result| values(result).unwrap())
        .collect();
    assert_eq!(
        results,
        [
            ([2, 0, 0], Some("")),
            ([2, 0, DATE], Some("d")),
            ([2, 0, DATE], Some("d/e")),
            ([1, 3, DATE], Some("d/f")),
            ([1, 0, DATE], Some("g")),
        ]
    );
    assert_errors(&[
        (look_up("x"), Error::NotFound),
        (look_up("d/x"), Error::NotFound),
        (look_up("x/d"), Error::NotFound),
        (look_up("g/x"), NOT_A_FOLDER),
        (look_up("d/f/x/y"), NOT_A_FOLDER),
    ]);
}

#[test]
fn list_shows_everything_in_order() {
    let mut table = furnished();
    table.job(list("")).job(list("D")).job(list("d/e"));
    let after = |after: &str| Job::List {
        path: String::new(),
        after: Some(after.into()),
    };
    table.job(after("d")).job(after("a")).job(after("g"));
    let results = table.run();
    let lists: Vec<_> = results.iter().map(listed).collect();
    assert_eq!(lists[0], ["d/", "g"]);
    assert_eq!(lists[1], ["e/", "f"]);
    assert!(lists[2].is_empty());
    assert_eq!(lists[3], ["g"]);
    assert_eq!(lists[4], ["d/", "g"]);
    assert!(lists[5].is_empty());
    let entries = results[1].as_ref().unwrap();
    let mut entries = protocol::files::Entries::new(&entries.1).map(Option::unwrap);
    let entry = entries.nth(1).unwrap();
    assert_eq!((entry.size, entry.time), (3, DATE));
    assert_errors(&[
        (list("x"), Error::NotFound),
        (list("g"), NOT_A_FOLDER),
        (list("g/x"), NOT_A_FOLDER),
    ]);
}

#[test]
fn a_long_list_comes_in_parts() {
    let mut table = Table::new(image::plain(FAT32));
    let end = "x".repeat(200);
    // In another order than that of the names.
    let mut names: Vec<_> = (0..350)
        .map(|i| format!("{:03}{end}", i * 37 % 350))
        .collect();
    for name in &names {
        table.job(make(name));
    }
    assert!(table.run().iter().all(Result::is_ok));
    names.sort();

    let mut found = Vec::new();
    let mut after = None;
    for part in 0.. {
        table.again().job(Job::List {
            path: String::new(),
            after: after.take(),
        });
        let result = table.run_one();
        let ([size, more, _], _) = values(&result).unwrap();
        assert_eq!(size, result.as_ref().unwrap().1.len() as u64);
        found.extend(listed(&result));
        after = found.last().cloned();
        if more == 0 {
            assert_eq!(part, 1);
            break;
        }
        // Not one more had fitted.
        assert!(size <= 65_536 && size + 18 + 203 > 65_536);
    }
    assert!(found == names);
}

#[test]
fn make_folder_makes() {
    let mut table = furnished();
    table.job(make_folder("d/e/New")).job(make("d/e/New/x"));
    table.job(list("d/e"));
    let results = table.run();
    assert_eq!(values(&results[0]), Ok(([0; 3], None)));
    assert!(results[1].is_ok());
    assert_eq!(listed(&results[2]), ["New/"]);
    image::assert_clean(&table.used[0].bytes);
    assert_errors(&[
        (make_folder(""), Error::AlreadyExists),
        (make_folder("D"), Error::AlreadyExists),
        (make_folder("g"), Error::AlreadyExists),
        (make_folder("g/x"), NOT_A_FOLDER),
        (make_folder("x/x"), Error::NotFound),
    ]);
}

#[test]
fn remove_removes() {
    let mut table = furnished();
    table.job(remove("D/F", FILE)).job(remove("d/e", FOLDER));
    table.job(list("d")).job(remove("d", FOLDER)).job(list(""));
    let results = table.run();
    assert!(results.iter().all(Result::is_ok));
    assert!(listed(&results[2]).is_empty());
    assert_eq!(listed(&results[4]), ["g"]);
    image::assert_clean(&table.used[0].bytes);
    assert_errors(&[
        (remove("", FILE), IS_A_FOLDER),
        (remove("", FOLDER), Error::NotAllowed),
        (remove("d", FILE), IS_A_FOLDER),
        (remove("g", FOLDER), NOT_A_FOLDER),
        (remove("d", FOLDER), NOT_EMPTY),
        (remove("x", FOLDER), Error::NotFound),
        (remove("g/x", FILE), NOT_A_FOLDER),
    ]);
}

#[test]
fn rename_renames() {
    let mut table = furnished();
    table.job(rename("d/f", "h")).job(rename("d", "moved"));
    table.job(rename("moved", "moved")).job(rename("h", "H"));
    table.job(rename("H", "g")).job(read("g", 0, 10));
    table.job(list("")).job(list("moved"));
    let results = table.run();
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert_eq!(results[5].as_ref().unwrap().1, b"abc");
    assert_eq!(listed(&results[6]), ["g", "moved/"]);
    assert_eq!(listed(&results[7]), ["e/"]);
    image::assert_clean(&table.used[0].bytes);

    let inside = Error::InvalidArgument(protocol::Argument::Word2);
    assert_errors(&[
        (rename("x", "y"), Error::NotFound),
        (rename("", "y"), Error::NotAllowed),
        (rename("g", ""), IS_A_FOLDER),
        (rename("d", ""), NOT_EMPTY),
        (rename("g", "d"), IS_A_FOLDER),
        (rename("d/e", "g"), NOT_A_FOLDER),
        (rename("d/e", "d"), NOT_EMPTY),
        (rename("d", "d/x"), inside),
        (rename("d", "D/e"), inside),
        (rename("d", "D/E/x"), inside),
        (rename("g", "x/y"), Error::NotFound),
        (rename("g", "d/f/y"), NOT_A_FOLDER),
        (rename("g", "a:b"), Error::NotAllowed),
    ]);
}

#[test]
fn rename_replaces_an_empty_folder() {
    let mut table = furnished();
    table.job(make_folder("full")).job(make("full/x"));
    table
        .job(rename("full", "d/e"))
        .job(list("d/e"))
        .job(list(""));
    let results = table.run();
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(listed(&results[3]), ["x"]);
    assert_eq!(listed(&results[4]), ["d/", "g"]);
    image::assert_clean(&table.used[0].bytes);
}

#[test]
fn open_follows_how() {
    let both = |create, empty| writing(create, empty);
    let mut table = furnished();
    table.job(open("d/F", How::Read));
    table.job(open("d/f", both(Create::Never, false)));
    table.job(open("d/f", both(Create::IfMissing, false)));
    table.job(open("d/f", both(Create::IfMissing, true)));
    table.job(open("new", both(Create::MustBeNew, false)));
    table.job(open("NEW", both(Create::IfMissing, true)));
    let results = table.run();
    let results: Vec<_> = results
        .iter()
        .map(|result| values(result).unwrap())
        .collect();
    assert_eq!(results[..3], [([1, 3, DATE], Some("d/f")); 3]);
    assert_eq!(results[3], ([1, 0, DATE], Some("d/f")));
    assert_eq!(results[4..], [([1, 0, DATE], Some("new")); 2]);
    image::assert_clean(&table.used[0].bytes);
    assert_errors(&[
        (open("", How::Read), IS_A_FOLDER),
        (open("d", How::Read), IS_A_FOLDER),
        (open("d", both(Create::MustBeNew, false)), IS_A_FOLDER),
        (open("x", How::Read), Error::NotFound),
        (open("x", both(Create::Never, true)), Error::NotFound),
        (
            open("g", both(Create::MustBeNew, false)),
            Error::AlreadyExists,
        ),
        (open("x/y", both(Create::IfMissing, false)), Error::NotFound),
        (open("g/y", both(Create::IfMissing, false)), NOT_A_FOLDER),
        (read("", 0, 1), IS_A_FOLDER),
        (read("d", 0, 1), IS_A_FOLDER),
        (read("x", 0, 1), Error::NotFound),
    ]);
}

#[test]
fn a_write_can_leave_a_gap() {
    let mut table = furnished();
    table.write("d/f", Some(10), b"xy").job(read("d/f", 0, 99));
    table.write("d/f", None, b"z").write("d/f", Some(1), b"-");
    table.job(read("d/f", 0, 99)).job(read("d/f", 100, 9));
    table.write("g", Some(1 << 20), b"end");
    table.write("g", Some((2 << 20) + 4), b"no");
    let results = table.run();
    assert_eq!(values(&results[0]), Ok(([2, 12, 0], None)));
    assert_eq!(results[1].as_ref().unwrap().1, b"abc\0\0\0\0\0\0\0xy");
    assert_eq!(values(&results[2]), Ok(([1, 13, 0], None)));
    assert_eq!(values(&results[3]), Ok(([1, 13, 0], None)));
    assert_eq!(results[4].as_ref().unwrap().1, b"a-c\0\0\0\0\0\0\0xyz");
    assert_eq!(values(&results[5]), Ok(([0; 3], None)));
    assert_eq!(values(&results[6]), Ok(([3, (1 << 20) + 3, 0], None)));
    assert_eq!(values(&results[7]), Err(TOO_FAR));
    image::assert_clean(&table.used[0].bytes);
}

#[test]
fn a_full_stick_says_so() {
    for kind in [FAT12, LARGE_SECTORS] {
        let mut table = Table::new(image::plain(kind));
        table.job(make("a")).job(make("b"));
        let piece = vec![7; 65_536];
        let pieces = kind.size as usize / 64 + 2;
        for _ in 0..pieces {
            table.write("a", None, &piece);
        }
        let results = table.run();
        let mut total = 0;
        let mut errors = 0;
        for result in &results[2..] {
            match values(result) {
                Ok(([count, size, _], _)) => {
                    total += count;
                    assert_eq!(size, total);
                    assert_eq!(errors, 0);
                }
                Err(error) => {
                    assert_eq!(error, FULL);
                    errors += 1;
                }
            }
        }
        assert!(errors > 0 && total > kind.size * 1_000);

        // Neither a gap nor a folder leaves anything behind.
        table.again();
        table.write("b", Some(100_000), b"x").job(look_up("b"));
        table.job(make_folder("c")).job(look_up("c"));
        table.write("b", Some(0), b"x").job(look_up("a"));
        let results = table.run();
        assert_eq!(values(&results[0]), Err(FULL));
        assert_eq!(values(&results[1]).unwrap().0[1], 0);
        assert_eq!(values(&results[2]), Err(FULL));
        assert_eq!(values(&results[3]), Err(Error::NotFound));
        assert_eq!(values(&results[4]), Err(FULL));
        assert_eq!(values(&results[5]).unwrap().0[1], total);
        image::assert_clean(&table.used.last().unwrap().bytes);
    }
}

#[test]
fn a_full_top_folder_costs_no_cluster() {
    // It has room for 224 entries.
    let mut table = Table::new(image::plain(FAT12));
    for number in 0..224 {
        table.job(make(&format!("{number}")));
    }
    table.job(make_folder("folder")).quiet();
    let results = table.run();
    assert_eq!(values(&results[223]), Err(FULL));
    assert_eq!(values(&results[224]), Err(FULL));
    image::assert_clean(&table.used[0].bytes);
}

#[test]
fn a_file_ends_before_four_gibibytes() {
    // The size in the entry is a lie, which only a check would notice.
    let mut table = Table::new(image::plain(FAT32));
    table.job(make("big")).write("big", None, b"x");
    assert!(table.run().iter().all(Result::is_ok));
    let stick = table.used.last_mut().unwrap();
    let place = stick
        .bytes
        .windows(11)
        .position(|name| name == b"BIG        ")
        .unwrap();
    stick.bytes[place + 28..place + 32].copy_from_slice(&u32::MAX.to_le_bytes());
    table.again();
    table.job(look_up("big")).write("big", None, b"x");
    table
        .write("big", Some(1 << 32), b"x")
        .write("big", Some(1 << 40), b"x");
    table.write("big", Some(u64::MAX - 1), b"x");
    table
        .job(read("big", 1 << 31, 10))
        .job(read("big", u64::MAX, 10));
    let results = table.run();
    assert_eq!(values(&results[0]).unwrap().0[1], 0xffff_ffff);
    assert_eq!(values(&results[1]), Err(FULL));
    assert_eq!(values(&results[2]), Err(FULL));
    assert_eq!(values(&results[3]), Err(TOO_FAR));
    assert_eq!(values(&results[4]), Err(TOO_FAR));
    // Its chain ends long before.
    assert_eq!(values(&results[5]), Err(DISK_FAILED));
    assert_eq!(values(&results[6]), Ok(([0; 3], None)));
}

#[test]
fn times_are_local_on_the_stick() {
    let mut table = Table::new(image::plain(FAT12));
    table.date = (Some(DATE), 60);
    table.job(make("a"));
    assert_eq!(values(&table.run_one()).unwrap().0[2], DATE);
    let (text, _) = image::with_file(&table.used[0].bytes, |path| {
        image::run("mdir", &["-i", path, "::"])
    });
    assert!(text.contains("2026-12-26  13:34"), "{text}");

    // Without a clock, it is the start of 1980.
    table.again().date = (None, 0);
    table.write("a", None, b"x").job(look_up("a"));
    let results = table.run();
    assert_eq!(values(&results[1]).unwrap().0[2], 315_532_800);
}

#[test]
fn a_time_that_does_not_exist_counts_as_none() {
    let mut table = Table::new(image::plain(FAT12));
    table.job(make("aaa"));
    assert!(table.run().iter().all(Result::is_ok));
    let stick = table.used.last_mut().unwrap();
    let place = stick
        .bytes
        .windows(11)
        .position(|name| name == b"AAA        ")
        .unwrap();
    for (time, date) in [(0_u16, 0_u16), (0xffff, 0xffff), (0, 13 << 5 | 1)] {
        let stick = table.used.last_mut().unwrap();
        stick.bytes[place + 22..place + 24].copy_from_slice(&time.to_le_bytes());
        stick.bytes[place + 24..place + 26].copy_from_slice(&date.to_le_bytes());
        table.again().job(look_up("aaa"));
        assert_eq!(values(&table.run_one()), Ok(([1, 0, 0], Some("aaa"))));
    }
}
