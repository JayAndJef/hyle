//! Sticks that are damaged, or made to do harm. Nothing on them may crash the server, hold it up
//! for ever, or make it write outside of the file system. The stick on paper checks the last.

use std::cell::Cell;
use std::rc::Rc;

use protocol::Error;
use protocol::files::{DISK_FAILED, EntryKind};
use protocol::stick::END;

use crate::client::{EMPTY, Files, NEW};
use crate::device::{MS, Stick};
use crate::driver::Driver;
use crate::fat::{ARCHIVE, Builder, FOLDER, Kind, Shape, checksum, long_entries, put, read};
use crate::images::{pattern, plain, small, usual, volume};
use crate::random::Random;
use crate::start::{DRIVER, all_are_refused, with_stick};
use crate::world::run;

/// How many folders a walk looks into.
const MOST_FOLDERS: usize = 30;

/// Looks at everything, and then changes something everywhere. Whatever fails, fails. Returns how
/// many requests have worked.
async fn use_everything(files: &Files) -> usize {
    let mut worked = 0;
    let mut folders = vec![String::new()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        seen += 1;
        if seen > MOST_FOLDERS {
            break;
        }
        let entries = files.list(&folder).await.unwrap_or_default();
        worked += entries.len().min(1);
        for entry in entries.iter().take(20) {
            assert_name(&entry.name);
            let path = if folder.is_empty() {
                entry.name.clone()
            } else {
                format!("{folder}/{}", entry.name)
            };
            if entry.is_folder {
                if path.len() < 600 {
                    folders.push(path);
                }
            } else {
                let end = entry.size.saturating_sub(700);
                for position in [0, end] {
                    let read = files.read(&path, position, 9_000).await;
                    worked += usize::from(read.is_ok());
                }
            }
        }
        for entry in entries.iter().rev().take(3) {
            let path = format!("{folder}/{}", entry.name);
            let path = path.trim_start_matches('/');
            let kind = if entry.is_folder {
                EntryKind::Folder
            } else {
                EntryKind::File
            };
            let results = [
                files.append(path, &pattern(1_500, 1)).await.map(drop),
                files.rename(path, "moved here").await,
                files.open("moved here", EMPTY).await.map(drop),
                files.remove(path, kind).await,
            ];
            worked += results.iter().filter(|result| result.is_ok()).count();
        }
        let new = format!("{folder}/new file");
        let new = new.trim_start_matches('/');
        let _ = files.copy(new, &pattern(3_000, 2)).await;
        let _ = files.make_folder(&format!("{new} folder")).await;
    }
    worked
}

/// "A name has 1 to 252 bytes of UTF-8, without `/`, without `:` and without the byte 0. It is not
/// `.` or `..`", on the page of `files`.
fn assert_name(name: &str) {
    assert!((1..=252).contains(&name.len()), "{name:?}");
    assert!(!name.contains(['/', ':', '\0']), "{name:?}");
    assert!(name != "." && name != "..", "{name:?}");
}

/// Uses a stick that can be anything. Afterwards, a good one must work. Returns how many requests
/// have worked.
fn survive(stick: Stick) -> usize {
    let worked = Rc::new(Cell::new(0));
    let count = worked.clone();
    run(|world| async move {
        let files = Files::new(&world).await;
        let driver = Driver::new(&world, DRIVER);
        let stick = driver.plug(stick);
        let start = world.now();
        while files.state().await.0 == 0 && !stick.borrow().is_forgotten {
            world.sleep(10 * MS).await;
            assert!(
                world.now() - start < 95_000 * MS,
                "neither used nor refused"
            );
        }
        let (number, _) = files.state().await;
        if number != 0 {
            files.set_stick(number);
            count.set(use_everything(&files).await);
            world.sleep(3_000 * MS).await;
        }
        if !stick.borrow().is_forgotten {
            driver.pull(&stick);
            files.wait_until_gone().await;
        }
        let good = driver.plug(usual());
        files.find(&good).await;
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
    });
    worked.get()
}

/// Numbers in the first sector that make no sense. None of these is a file system.
#[test]
fn a_first_sector_that_lies() {
    let mut sticks = Vec::new();
    let changes: &[(usize, &[u8])] = &[
        // Bytes in a sector: other ones than the stick has, and none.
        (11, &[0, 0]),
        (11, &[0, 4]),
        (11, &[0, 16]),
        (11, &[1, 2]),
        // Sectors in a cluster.
        (13, &[0]),
        (13, &[3]),
        (13, &[255]),
        // Sectors before the first table, and how many tables there are.
        (14, &[0, 0]),
        (14, &[0xff, 0xff]),
        (16, &[0]),
        // Entries of the top folder: more than there is room for.
        (17, &[0xf0, 0xff]),
        // All sectors: more than the stick has, none, and only the first ones.
        (19, &[1, 32]),
        (19, &[3, 0]),
        // The length of a table: too short for all clusters, too long, and none.
        (22, &[1, 0]),
        (22, &[0xff, 0xff]),
        (22, &[0, 0]),
        // Without the signature at the end.
        (510, &[0, 0]),
    ];
    for (place, new) in changes {
        let mut bytes = small(Kind::Fat16);
        // The number of sectors is either in this place or in the other one.
        assert_eq!(bytes[19..21], [0, 32]);
        put(&mut bytes, *place, new);
        sticks.push(plain(bytes));
    }
    for (place, new) in [
        // The first cluster of the top folder: none, and one that does not exist.
        (44, [0, 0, 0, 0]),
        (44, [1, 0, 0, 0]),
        (44, [0xff, 0xff, 0xff, 0x0f]),
        // All sectors, and the length of a table.
        (32, [0xff, 0xff, 0xff, 0xff]),
        (32, [0, 0, 0, 0]),
        (36, [0, 0, 0, 0]),
        (36, [0xff, 0xff, 0xff, 0xff]),
        (36, [1, 0, 0, 0]),
        // A version of the file system that nobody knows.
        (42, [1, 0, 2, 0]),
    ] {
        let mut bytes = small(Kind::Fat32);
        let new = if place == 42 { &new[..2] } else { &new[..] };
        put(&mut bytes, place, new);
        sticks.push(plain(bytes));
    }
    for stick in sticks {
        // Some of these can still be used by the rules of the page. Then nothing else may happen.
        survive(stick);
    }
}

/// Those of them that lead outside of the stick or of the file system are never used.
#[test]
fn a_file_system_that_is_larger_than_its_room() {
    let mut sticks = Vec::new();
    for (kind, place, new) in [
        (Kind::Fat16, 19, &[1, 32][..]),
        (Kind::Fat16, 19, &[0xff, 0xff]),
        (Kind::Fat32, 32, &[0xff, 0xff, 0xff, 0xff]),
        (Kind::Fat32, 32, &[1, 0x20, 0x12, 0]),
        (Kind::Fat16, 14, &[0xff, 0xff]),
        (Kind::Fat16, 22, &[0xff, 0xff]),
        (Kind::Fat32, 36, &[0xff, 0xff, 0xff, 0x7f]),
        (Kind::Fat32, 36, &[0, 0, 0, 0x80]),
        (Kind::Fat16, 13, &[0]),
        (Kind::Fat16, 16, &[0]),
        (Kind::Fat16, 11, &[0, 0]),
    ] {
        let mut bytes = small(kind);
        put(&mut bytes, place, new);
        sticks.push(plain(bytes));
    }
    all_are_refused(sticks);
}

/// Chains that never end, lead outside, or belong to several files.
#[test]
fn chains_that_lead_astray() {
    for kind in [Kind::Fat12, Kind::Fat16, Kind::Fat32] {
        for case in 0..10 {
            let mut builder = Builder::new(small(kind));
            builder
                .file("first", &pattern(4_000, 1))
                .file("second", &pattern(4_000, 2))
                .make_folder("folder")
                .file("folder/in it", b"in it")
                .make_folder("folder/deeper");
            let mut bytes = builder.finish();
            let shape = builder.shape;
            let tree = read(&bytes);
            let first = tree.nodes["first"].first;
            let second = tree.nodes["second"].first;
            let folder = tree.nodes["folder"].first;
            let deeper = tree.nodes["folder/deeper"].place;
            match case {
                0 => shape.set_entry(&mut bytes, first + 3, first),
                1 => shape.set_entry(&mut bytes, first + 3, second + 2),
                2 => shape.set_entry(&mut bytes, first + 3, 0),
                3 => shape.set_entry(&mut bytes, first + 3, 1),
                4 => shape.set_entry(&mut bytes, first + 3, shape.clusters + 2),
                5 => shape.set_entry(&mut bytes, first + 3, shape.end() - 2),
                // A folder that is its own child, and one whose chain is a loop.
                6 => put(&mut bytes, deeper + 26, &folder.to_le_bytes()[..2]),
                7 => {
                    shape.set_entry(&mut bytes, folder, folder);
                    // It is full, so the end is not in it either.
                    let start = shape.place(folder);
                    for place in (start..start + shape.cluster).step_by(32) {
                        if bytes[place] == 0 {
                            bytes[place] = 0xe5;
                        }
                    }
                }
                // A folder that begins outside, and one that begins in the table of clusters.
                8 => put(&mut bytes, deeper + 26, &[0xf0, 0xff]),
                _ => put(&mut bytes, deeper + 26, &[1, 0]),
            }
            survive(plain(bytes));
        }
    }
}

/// "If it is damaged, requests that meet the damage fail." Everything else works.
#[test]
fn only_the_damaged_file_fails() {
    let mut builder = Builder::new(small(Kind::Fat16));
    builder
        .file("bad", &pattern(4_000, 1))
        .file("good", &pattern(4_000, 2));
    let mut bytes = builder.finish();
    let first = read(&bytes).nodes["bad"].first;
    builder.shape.set_entry(&mut bytes, first + 3, 0);
    with_stick(plain(bytes), |files, _, stick| async move {
        let is_wrong = files.read_all("bad").await == Err(DISK_FAILED);
        assert!(is_wrong, "a chain that leads to a free cluster is damaged");
        assert_eq!(files.read_all("good").await, Ok(pattern(4_000, 2)));
        files.copy("new", &pattern(9_000, 3)).await.unwrap();
        // The cluster behind the damage was marked as free. So `bad` may lead to `new` now, and
        // nobody could know better.
        assert_eq!(files.read_all("new").await, Ok(pattern(9_000, 3)));
        let tree = read(&volume(&stick.borrow()));
        assert_eq!(tree.file("good"), Some(&pattern(4_000, 2)[..]));
        assert_eq!(tree.file("new"), Some(&pattern(9_000, 3)[..]));
        assert!(!stick.borrow().is_forgotten);
    });
}

/// A folder without an end: every request for it ends all the same, in time, and with an error.
#[test]
fn a_folder_without_an_end() {
    let mut builder = Builder::new(small(Kind::Fat16));
    builder.make_folder("loop").file("other", b"other");
    let folder = builder.folder("loop");
    for number in 0..14 {
        let name = format!("F{number:07}TXT");
        let short = name.as_bytes().try_into().unwrap();
        builder.add_as(folder, &[], short, ARCHIVE, &[]);
    }
    let mut bytes = builder.finish();
    builder.shape.set_entry(&mut bytes, folder, folder);
    with_stick(plain(bytes), |files, _, _| async move {
        let start = files.world().now();
        let error = files.list_from("loop", "").await;
        assert_eq!(error, Err(DISK_FAILED));
        assert!(files.world().now() - start < 95_000 * MS);
        if files.state().await.0 == files.stick() {
            let error = files.look_up("loop/nothing").await;
            assert_eq!(error, Err(DISK_FAILED));
        }
    });
}

/// Names that must not lead a program somewhere else, or that contradict themselves.
#[test]
fn hostile_names() {
    let names: [&[u16]; 12] = [
        &[0x2e],
        &[0x2e, 0x2e],
        &[0x2e, 0x2e, 0x2f, 0x61],
        &[0x2f],
        &[0x61, 0x2f, 0x62],
        &[0x5c],
        // Half of a pair, and a pair the wrong way round.
        &[0xd800],
        &[0xdc00, 0xd800],
        &[0xfffe, 0xfeff],
        &[0x20],
        &[0x1b, 0x5b, 0x32, 0x4a],
        &[0x61, 0x3a, 0x62],
    ];
    let mut builder = Builder::new(small(Kind::Fat16));
    builder.make_folder("f");
    let folder = builder.folder("f");
    for name in names {
        let short = builder.new_short();
        builder.add_as(folder, name, short, ARCHIVE, b"x");
        let short = builder.new_short();
        builder.add_as(folder, name, short, FOLDER, &[]);
    }
    // Long names whose parts are missing, wrong, or belong to another short name.
    let long: Vec<u16> = "a name with more than two parts, so three"
        .encode_utf16()
        .collect();
    let short = builder.new_short();
    let good = long_entries(&long, checksum(&short));
    let end = builder.entry(short, ARCHIVE, 0, 0);
    for case in 0..5 {
        let mut entries = good.clone();
        match case {
            0 => drop(entries.remove(1)),
            1 => entries.swap(0, 1),
            2 => entries.iter_mut().for_each(|entry| entry[13] ^= 1),
            3 => entries[0][0] = 0x7f,
            _ => entries[0][0] = 0x40,
        }
        entries.push(end);
        builder.add_entries(folder, &entries);
    }
    // Short names with bytes that no name has.
    for short in [
        *b"../../..   ",
        *b"A/B     C/D",
        [0x20; 11],
        [0xff; 11],
        [0x05; 11],
    ] {
        let entry = builder.entry(short, ARCHIVE, 0, 0);
        builder.add_entries(folder, &[entry]);
    }
    builder.file("other", b"other");
    let bytes = builder.finish();
    with_stick(plain(bytes.clone()), |files, _, _| async move {
        for entry in files.list("f").await.unwrap() {
            assert_name(&entry.name);
            // What is in a list can be used, or is refused. It never leads to something else.
            if let Ok(found) = files.look_up(&format!("f/{}", entry.name)).await {
                assert_eq!(found.path, format!("f/{}", entry.name));
            }
        }
        assert_eq!(files.read_all("other").await.unwrap(), b"other");
    });
    survive(plain(bytes));
}

/// Paths that `files` never sends: "A path has no `.` and no `..`."
#[test]
fn no_way_out_of_a_folder() {
    with_stick(usual(), |files, _, _| async move {
        for path in [
            ".",
            "..",
            "Photos/..",
            "Photos/../Readme",
            "./Readme",
            "Photos/.",
        ] {
            let error = files.look_up(path).await.unwrap_err();
            assert!(
                matches!(error, Error::InvalidArgument(_)),
                "{path}: {error:?}"
            );
            let error = files.open(path, NEW).await.unwrap_err();
            assert!(
                matches!(error, Error::InvalidArgument(_)),
                "{path}: {error:?}"
            );
        }
    });
}

/// Sizes in an entry that do not fit to its chain.
#[test]
fn sizes_that_lie() {
    for size in [0_u32, 1, 4_096, 4_097, 1 << 20, 1 << 31, u32::MAX] {
        for has_cluster in [false, true] {
            let mut builder = Builder::new(small(Kind::Fat16));
            builder
                .file("lies", &pattern(4_000, 1))
                .file("other", b"other");
            let mut bytes = builder.finish();
            let place = read(&bytes).nodes["lies"].place;
            put(&mut bytes, place + 28, &size.to_le_bytes());
            if !has_cluster {
                put(&mut bytes, place + 26, &[0, 0]);
            }
            with_stick(plain(bytes.clone()), move |files, _, _| async move {
                assert_eq!(files.look_up("lies").await.unwrap().size, size.into());
                let _ = files.read("lies", 0, 65_536).await;
                let end = u64::from(size).saturating_sub(10);
                let _ = files.read("lies", end, 65_536).await;
                let _ = files.write("lies", END, &pattern(5_000, 3)).await;
                let _ = files.write("lies", end, &pattern(5_000, 3)).await;
                assert_eq!(files.read_all("other").await.unwrap(), b"other");
            });
            survive(plain(bytes));
        }
    }
}

/// Damaged bytes at random, most of them where the tables and folders are.
#[test]
fn damage_at_random() {
    let mut worked = 0;
    for (index, kind) in [Kind::Fat12, Kind::Fat16, Kind::Fat32]
        .into_iter()
        .enumerate()
    {
        let mut builder = Builder::new(small(kind));
        builder
            .file("Readme", b"read me")
            .file("a long name.text", &pattern(5_000, 3))
            .make_folder("folder")
            .file("folder/x", &pattern(1_300, 4))
            .make_folder("folder/deeper")
            .file("folder/deeper/y", &pattern(9_000, 5));
        let image = builder.finish();
        let shape = Shape::new(&image);
        for seed in 0..60 {
            let mut random = Random::new(index as u64 * 1_000 + seed);
            let mut bytes = image.clone();
            for _ in 0..1 + random.below(12) {
                let place = match random.below(4) {
                    0 => 11 + random.below(60),
                    1 => shape.table + random.below(80),
                    // The folders and the files are in the first clusters.
                    2 => shape.data + random.below(60 * shape.cluster),
                    _ => shape.root + random.below(600),
                };
                bytes[place] = u8::try_from(random.below(256)).unwrap();
            }
            worked += survive(plain(bytes));
        }
    }
    // Otherwise, nothing was tried.
    assert!(worked > 500, "{worked}");
}
