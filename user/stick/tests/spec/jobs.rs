//! The jobs, on sticks that work.

use protocol::files::{
    Create, DISK_FAILED, EntryKind, FULL, How, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, TOO_FAR,
};
use protocol::stick::{END, Outcome, Request};
use protocol::{Argument, Error};

use crate::client::{EMPTY, Files, NEW, OLD, ONLY_NEW};
use crate::device::{MS, READ, SYNCHRONIZE, WRITE};
use crate::fat::{ARCHIVE, Builder, Kind, Shape, seconds};
use crate::images::{huge, mkfs, pattern, plain, small, usual, volume};
use crate::start::{check_later, with_stick};

/// The time of everything in the images, from the day and the time in their entries.
const OLD_TIME: u64 = 1_714_731_630;

/// "`look_up`, `open` | 1 for a file, 2 for a folder | The size of a file, 0 for a folder | The time
/// of the last change | The path as it is written on the stick"
#[test]
fn look_up_says_what_is_there() {
    assert_eq!(
        seconds((44 << 9 | 5 << 5 | 3, 10 << 11 | 20 << 5 | 15)),
        OLD_TIME
    );
    with_stick(usual(), |files, _, _| async move {
        for (path, written, is_folder, size) in [
            ("Readme", "Readme", false, 7),
            ("README", "Readme", false, 7),
            ("LONG name.TEXT", "long name.text", false, 5_000),
            ("photos", "Photos", true, 0),
            ("PHOTOS/ONE.JPG", "Photos/One.jpg", false, 1_300),
        ] {
            let found = files.look_up(path).await.unwrap();
            assert_eq!(found.path, written);
            assert_eq!((found.is_folder, found.size), (is_folder, size));
            assert_eq!(found.time, OLD_TIME);
        }
        // "The top of the stick has none, which counts as 0."
        let top = files.look_up("").await.unwrap();
        assert_eq!((top.is_folder, top.size, top.time), (true, 0, 0));
        assert_eq!(top.path, "");
    });
}

/// "`NotFound` | The path does not exist, or a folder on the way", and "`NotAFolder` […] As in
/// `files`": "A path leads through a file"
#[test]
fn paths_that_lead_nowhere() {
    with_stick(usual(), |files, _, stick| async move {
        let cases = [
            ("nothing", Error::NotFound),
            ("Photos/nothing", Error::NotFound),
            ("nothing/One.jpg", Error::NotFound),
            ("nothing/at/all", Error::NotFound),
            ("Readme/x", NOT_A_FOLDER),
            ("Readme/x/y", NOT_A_FOLDER),
            ("Photos/One.jpg/x", NOT_A_FOLDER),
        ];
        for (path, error) in cases {
            assert_eq!(files.look_up(path).await, Err(error), "{path}");
            assert_eq!(files.list_from(path, "").await, Err(error), "{path}");
            assert_eq!(files.read(path, 0, 1).await, Err(error), "{path}");
            assert_eq!(files.write(path, 0, b"x").await, Err(error), "{path}");
            assert_eq!(files.open(path, OLD).await, Err(error), "{path}");
            for kind in [EntryKind::File, EntryKind::Folder] {
                assert_eq!(files.remove(path, kind).await, Err(error), "{path}");
            }
            assert_eq!(files.rename(path, "new").await, Err(error), "{path}");
            if path != "nothing" && path != "Photos/nothing" {
                assert_eq!(files.make_folder(path).await, Err(error), "{path}");
                assert_eq!(files.open(path, NEW).await, Err(error), "{path}");
                assert_eq!(files.rename("Readme", path).await, Err(error), "{path}");
            }
        }
        assert_eq!(files.list_from("Readme", "").await, Err(NOT_A_FOLDER));
        assert_eq!(files.read("Photos", 0, 1).await, Err(IS_A_FOLDER));
        assert_eq!(files.write("Photos", 0, b"x").await, Err(IS_A_FOLDER));
        assert_eq!(files.open("Photos", How::Read).await, Err(IS_A_FOLDER));
        assert_eq!(files.open("Photos", NEW).await, Err(IS_A_FOLDER));
        assert_eq!(files.open("", How::Read).await, Err(IS_A_FOLDER));
        assert_eq!(files.make_folder("").await, Err(Error::AlreadyExists));
        assert_eq!(files.make_folder("photos").await, Err(Error::AlreadyExists));
        assert_eq!(files.make_folder("README").await, Err(Error::AlreadyExists));
        files.world().sleep(3_000 * MS).await;
        assert_eq!(stick.borrow().disk.changed().count(), 0);
    });
}

/// `open` with each `how`, for files that exist and for new ones.
#[test]
fn open_makes_and_empties() {
    with_stick(usual(), |files, _, stick| async move {
        assert_eq!(files.open("Readme", How::Read).await.unwrap().size, 7);
        assert_eq!(files.open("README", OLD).await.unwrap().size, 7);
        assert_eq!(files.open("readme", NEW).await.unwrap().path, "Readme");
        assert_eq!(
            files.open("readme", ONLY_NEW).await,
            Err(Error::AlreadyExists)
        );
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
        assert_eq!(files.open("new", How::Read).await, Err(Error::NotFound));
        assert_eq!(files.open("new", OLD).await, Err(Error::NotFound));
        let only_empty = How::Write {
            also_read: true,
            append: false,
            create: Create::Never,
            empty: true,
        };
        assert_eq!(files.open("new", only_empty).await, Err(Error::NotFound));
        assert_eq!(
            files.open("NEW one", ONLY_NEW).await.unwrap().path,
            "NEW one"
        );
        let folder = files.open("photos/new two", NEW).await.unwrap();
        assert_eq!((&*folder.path, folder.size), ("Photos/new two", 0));
        let emptied = files.open("LONG NAME.TEXT", only_empty).await.unwrap();
        assert_eq!((&*emptied.path, emptied.size), ("long name.text", 0));
        assert_eq!(files.read_all("long name.text").await.unwrap(), b"");
        let tree = check_later(&files, &stick).await;
        assert_eq!(tree.file("long name.text"), Some(&b""[..]));
        assert_eq!(
            tree.nodes["long name.text"].first, 0,
            "an empty file has no cluster"
        );
        assert_eq!(tree.file("NEW one"), Some(&b""[..]));
        assert_eq!(tree.nodes.len(), 6);
    });
}

/// "The entries, as in `list` of `files`": "in the order of the bytes of their names", "only those
/// behind it are returned", "Only whole ones are returned, and at least one if there is one."
#[test]
fn a_list_in_pieces() {
    let mut builder = Builder::new(small(Kind::Fat16));
    builder.make_folder("many").make_folder("empty");
    let folder = builder.folder("many");
    // 750 names with 120 bytes need more than 65,536.
    let mut names = Vec::new();
    for number in 0..750 {
        let name = format!("{:03}{}é", number * 7 % 750, "x".repeat(115));
        builder.add(folder, &name, ARCHIVE, &[]);
        names.push(name);
    }
    names.sort();
    with_stick(plain(builder.finish()), move |files, _, _| async move {
        assert_eq!(files.names("many").await.unwrap(), names);
        let (first, goes_on) = files.list_from("many", "").await.unwrap();
        assert!(goes_on && first.len() < 750);
        // As many as there is room for.
        assert!((first.len() + 1) * (18 + 120) > 65_536, "{}", first.len());
        assert!(
            first
                .iter()
                .all(|entry| entry.time == OLD_TIME && entry.size == 0)
        );

        // Behind a name that is not there, and behind the last one.
        let behind =
            |entries: Vec<crate::client::Entry>| entries.first().map(|entry| entry.name.clone());
        let (rest, _) = files.list_from("many", "3").await.unwrap();
        assert_eq!(behind(rest).as_deref(), Some(&*names[300]));
        let (rest, _) = files.list_from("many", &names[740]).await.unwrap();
        assert_eq!(rest.len(), 9);
        let end = files.list_from("many", &names[749]).await;
        assert_eq!(end, Ok((Vec::new(), false)));
        assert_eq!(files.list_from("empty", "").await, Ok((Vec::new(), false)));
        assert_eq!(
            files.list_from("empty", "zzz").await,
            Ok((Vec::new(), false))
        );
        let (all, _) = files.list_from("", "").await.unwrap();
        assert!(all.iter().all(|entry| entry.is_folder && entry.size == 0));
        assert_eq!(all.len(), 2);
    });
}

/// "`read` | How many bytes there are. 0 is the end", at every border of a cluster.
#[test]
fn read_at_every_place() {
    with_stick(usual(), |files, _, _| async move {
        let all = pattern(5_000, 3);
        let places = [
            0,
            1,
            511,
            512,
            513,
            1_024,
            4_607,
            4_608,
            4_999,
            5_000,
            5_001,
            1 << 32,
        ];
        for position in places.into_iter().chain([u64::MAX, u64::MAX - 1, 1 << 63]) {
            for bytes in [1, 2, 511, 512, 513, 5_000, 65_536] {
                let read = files.read("long name.text", position, bytes).await.unwrap();
                let start = usize::try_from(position).unwrap_or(usize::MAX).min(5_000);
                let rest = &all[start..];
                assert!(read.len() <= rest.len() && rest.starts_with(&read));
                // A small piece could always have been larger.
                assert_eq!(read.is_empty(), rest.is_empty());
            }
        }
        assert_eq!(files.read_all("long name.text").await.unwrap(), all);
    });
}

/// "`write` | How many bytes were written | The new size of the file", with gaps that are full of
/// zeros also where the stick has held something else before.
#[test]
fn write_at_every_place() {
    for kind in [Kind::Fat12, Kind::Fat16, Kind::Fat32] {
        let mut builder = Builder::new(small(kind));
        builder
            .file("file", &pattern(3_000, 1))
            .file("other", &pattern(700, 2));
        // Old bytes are in all free clusters.
        let shape = builder.shape;
        for cluster in 2..600 {
            if shape.entry(&builder.bytes, 0, cluster) == 0 {
                let place = shape.place(cluster);
                builder.bytes[place..place + shape.cluster].fill(0xdd);
            }
        }
        with_stick(plain(builder.finish()), |files, _, stick| async move {
            let mut model = pattern(3_000, 1);
            let steps = [
                (0, 1),
                (511, 2),
                (2_999, 1),
                (2_999, 2),
                (3_001, 1),
                (3_071, 1),
                (3_073, 10),
                (5_000, 1_024),
                (0, 9_000),
                (20_000, 1),
                (30_208, 512),
                (END, 1),
                (END, 700),
                (1_024, 512),
                (100, 65_536),
            ];
            for (seed, (position, count)) in steps.into_iter().enumerate() {
                let data = pattern(count, seed + 10);
                let start = if position == END {
                    model.len()
                } else {
                    usize::try_from(position).unwrap()
                };
                let (written, size) = files.write("FILE", position, &data).await.unwrap();
                assert_eq!(written, count as u64);
                model.resize(model.len().max(start + count), 0);
                model[start..start + count].copy_from_slice(&data);
                assert_eq!(size, model.len() as u64);
                assert_eq!(files.look_up("file").await.unwrap().size, size);
            }
            assert!(files.read_all("file").await.unwrap() == model);
            let tree = check_later(&files, &stick).await;
            assert!(tree.file("file") == Some(&model[..]));
            assert_eq!(tree.file("other"), Some(&pattern(700, 2)[..]));
        });
    }
}

/// "104 `TooFar` | The position is more than 1 MiB behind the end of the file"
#[test]
fn a_gap_has_a_limit() {
    let mut builder = Builder::new(small(Kind::Fat32));
    let bytes = builder.file("file", &pattern(100, 1)).finish();
    with_stick(plain(bytes), |files, _, stick| async move {
        let limit = 100 + (1 << 20);
        for position in [limit + 1, 1 << 31, 1 << 32, u64::MAX - 1] {
            let error = files.write("file", position, b"x").await;
            assert_eq!(error, Err(TOO_FAR), "{position}");
        }
        assert_eq!(files.look_up("file").await.unwrap().size, 100);
        assert_eq!(files.write("file", limit, b"x").await, Ok((1, limit + 1)));
        let tree = check_later(&files, &stick).await;
        let mut model = pattern(100, 1);
        model.resize(100 + (1 << 20), 0);
        model.push(b'x');
        assert!(tree.file("file") == Some(&model[..]));
    });
}

/// "103 `Full` | There is no room", and what was there before stays.
#[test]
fn a_full_stick() {
    for kind in [Kind::Fat12, Kind::Fat16] {
        let mut builder = Builder::new(small(kind));
        builder
            .file("old", &pattern(2_000, 1))
            .make_folder("folder");
        let shape = builder.shape;
        let used = |cluster: &u32| shape.entry(&builder.bytes, 0, *cluster) != 0;
        let used = (2..shape.clusters + 2).filter(used).count();
        let free = shape.clusters as usize - used;
        with_stick(plain(builder.finish()), move |files, _, stick| async move {
            files.open("large", NEW).await.unwrap();
            let mut size = 0;
            loop {
                match files.write("large", END, &pattern(65_536, 5)).await {
                    Ok((written, now)) => {
                        size += written;
                        assert_eq!(now, size);
                    }
                    Err(error) => {
                        assert_eq!(error, FULL);
                        break;
                    }
                }
            }
            // "`write` takes what fits, or fails"
            let rest = free * shape.cluster - usize::try_from(size).unwrap();
            assert!(rest < 65_536, "{rest} bytes would still fit");
            if rest > 0 {
                let data = pattern(rest, 6);
                let (written, now) = files.write("large", END, &data).await.unwrap();
                size += written;
                assert_eq!((written, now), (rest as u64, size));
            }
            assert_eq!(files.write("large", END, b"x").await, Err(FULL));
            assert_eq!(files.write("old", 5_000, b"x").await, Err(FULL));
            assert_eq!(files.make_folder("no room").await, Err(FULL));
            assert_eq!(files.write("old", 0, b"y").await, Ok((1, 2_000)));
            let tree = check_later(&files, &stick).await;
            assert_eq!(tree.file("large").unwrap().len() as u64, size);
            assert_eq!(tree.file("old").unwrap()[1..], pattern(2_000, 1)[1..]);
            assert_eq!(tree.nodes.len(), 3);

            // There is room again.
            files.remove("large", EntryKind::File).await.unwrap();
            files.make_folder("room").await.unwrap();
            files.copy("again", &pattern(300_000, 7)).await.unwrap();
            let tree = check_later(&files, &stick).await;
            assert!(tree.file("again") == Some(&pattern(300_000, 7)[..]));
        });
    }
}

/// The top folder of FAT12 and FAT16 has a fixed size. That is `Full` too, and nothing is lost.
#[test]
fn a_full_top_folder() {
    let bytes = mkfs(4_096, "-F 16 -s 1 -r 64");
    let places = Shape::new(&bytes).root_size / 32;
    with_stick(plain(bytes), move |files, _, stick| async move {
        let mut names = Vec::new();
        let error = loop {
            // Each of these needs three places.
            let name = format!("a name with 20 {:05}", names.len());
            match files.copy(&name, b"contents").await {
                Ok(()) => names.push(name),
                Err(error) => break error,
            }
            assert!(names.len() <= places);
        };
        assert_eq!(error, FULL);
        assert!(names.len() >= places / 4, "{} in {places}", names.len());
        assert_eq!(files.names("").await.unwrap(), names);
        let tree = check_later(&files, &stick).await;
        assert_eq!(tree.nodes.len(), names.len());
        // Those that are gone make room.
        files.remove(&names[0], EntryKind::File).await.unwrap();
        files.make_folder("a name with 20 again").await.unwrap();
        check_later(&files, &stick).await;
    });
}

/// "the file would have 4 GiB or more", with "`write` takes what fits, or fails with `Full`" on the
/// page of `files`.
#[test]
fn a_file_of_4_gib() {
    let mut stick = huge(8_192);
    let mut builder = Builder::new(stick.disk.bytes()[..8 << 20].to_vec());
    let cluster = builder.shape.cluster;
    let size = (1_usize << 32) - 10;
    let chain = builder.take(size.div_ceil(cluster));
    let short = *b"LARGE      ";
    let entry = builder.entry(short, ARCHIVE, chain[0], size);
    builder.add_entries(0, &[entry]);
    builder.modified = (0x21, 0);
    let sectors = stick.disk.sectors;
    stick.disk = crate::device::Disk::new(builder.finish(), 512);
    stick.disk.sectors = sectors;
    with_stick(stick, move |files, _, _| async move {
        let size = size as u64;
        assert_eq!(files.look_up("LARGE").await.unwrap().size, size);
        assert_eq!(files.read("LARGE", size - 3, 65_536).await.unwrap(), [0; 3]);
        assert_eq!(files.read("LARGE", size, 65_536).await.unwrap(), b"");
        assert_eq!(files.read("LARGE", 1 << 32, 1).await.unwrap(), b"");
        // 9 bytes still fit: the largest file has 2^32 - 1.
        match files.write("LARGE", END, &pattern(20, 1)).await {
            Ok((written, now)) => {
                assert!(written <= 9 && now == size + written);
                assert!(files.look_up("LARGE").await.unwrap().size == now);
            }
            Err(error) => assert_eq!(error, FULL),
        }
        let now = files.look_up("LARGE").await.unwrap().size;
        assert!(now < 1 << 32);
        for position in [(1 << 32) - 1, 1 << 32, (1 << 32) + 5] {
            assert_eq!(files.write("LARGE", position, b"x").await, Err(FULL));
        }
        assert_eq!(
            files.write("LARGE", (1 << 32) - 2, b"x").await,
            Ok((1, (1 << 32) - 1))
        );
        assert_eq!(files.write("LARGE", END, b"x").await, Err(FULL));
        assert_eq!(files.look_up("LARGE").await.unwrap().size, (1 << 32) - 1);
    });
}

/// "**`stick` keeps the last file open between jobs,** because a job in the middle of a long file
/// would otherwise follow its chain in the table from the start each time."
#[test]
fn a_long_file_is_read_without_the_table() {
    let mut builder = Builder::new(small(Kind::Fat32));
    let data = pattern(3 << 20, 1);
    let bytes = builder.file("long", &data).finish();
    let tables = 0..builder.shape.data as u64 / 512;
    with_stick(plain(bytes), move |files, _, stick| async move {
        assert!(files.read_all("long").await.unwrap() == data);
        let stick = stick.borrow();
        let reads = stick.commands.iter().filter(|command| command.code == READ);
        let reads: Vec<_> = reads.collect();
        // 6,144 clusters fill 48 sectors of the table.
        let table = reads
            .iter()
            .filter(|command| tables.contains(&command.first));
        assert!(table.count() < 100, "{} commands to read", reads.len());
        assert!(reads.len() < 3_000, "{} commands to read", reads.len());
    });
}

/// "`remove` | A job: removes a file or an empty folder"
#[test]
fn remove_checks_what_it_removes() {
    with_stick(usual(), |files, _, stick| async move {
        let (file, folder) = (EntryKind::File, EntryKind::Folder);
        assert_eq!(files.remove("Readme", folder).await, Err(NOT_A_FOLDER));
        assert_eq!(files.remove("Photos", file).await, Err(IS_A_FOLDER));
        assert_eq!(files.remove("Photos", folder).await, Err(NOT_EMPTY));
        files.remove("PHOTOS/one.jpg", file).await.unwrap();
        assert_eq!(files.look_up("Photos/One.jpg").await, Err(Error::NotFound));
        files.remove("photos", folder).await.unwrap();
        files.remove("readme", file).await.unwrap();
        assert_eq!(files.names("").await.unwrap(), ["long name.text"]);
        let tree = check_later(&files, &stick).await;
        assert_eq!(tree.nodes.len(), 1);
        // The names can be used again, with other cases.
        files.make_folder("README").await.unwrap();
        files.copy("photos", b"now a file").await.unwrap();
        let tree = check_later(&files, &stick).await;
        assert_eq!(tree.file("photos"), Some(&b"now a file"[..]));
        assert!(tree.nodes.contains_key("README"));
    });
}

/// "`rename` replaces a file, or an empty folder", and its rules in `files`.
#[test]
fn rename_moves_and_replaces() {
    let mut builder = Builder::new(small(Kind::Fat32));
    builder
        .file("a", b"file a")
        .file("b", b"file b")
        .make_folder("empty")
        .make_folder("full")
        .file("full/x", b"file x")
        .make_folder("full/inner");
    with_stick(plain(builder.finish()), |files, _, stick| async move {
        // Into another folder, and back under another name.
        files.rename("a", "FULL/moved").await.unwrap();
        assert_eq!(
            files.look_up("full/MOVED").await.unwrap().path,
            "full/moved"
        );
        files.rename("full/moved", "a2").await.unwrap();
        // A file replaces a file.
        files.rename("a2", "B").await.unwrap();
        assert_eq!(files.read_all("b").await.unwrap(), b"file a");
        assert_eq!(files.look_up("a2").await, Err(Error::NotFound));

        let word = Err(Error::InvalidArgument(Argument::Word2));
        assert_eq!(files.rename("full", "full/inner/x").await, word);
        assert_eq!(files.rename("full", "FULL/new").await, word);
        assert_eq!(files.rename("full", "empty").await, Ok(()));
        // Now `empty` is what `full` was.
        assert_eq!(files.read_all("empty/x").await.unwrap(), b"file x");
        assert_eq!(files.make_folder("empty/inner/deep").await, Ok(()));
        assert_eq!(files.rename("empty/inner", "empty").await, Err(NOT_EMPTY));
        assert_eq!(
            files.rename("empty/x", "empty/inner").await,
            Err(IS_A_FOLDER)
        );
        assert_eq!(
            files.rename("empty/inner", "empty/x").await,
            Err(NOT_A_FOLDER)
        );
        // A folder that has gone somewhere else knows where it is.
        files.rename("empty/inner", "inner").await.unwrap();
        let tree = check_later(&files, &stick).await;
        let paths: Vec<_> = tree.nodes.keys().map(String::as_str).collect();
        assert_eq!(paths.len(), 5, "{paths:?}");
        assert!(tree.nodes.contains_key("inner/deep"));
        assert_eq!(tree.file("empty/x"), Some(&b"file x"[..]));
    });
}

/// "The time […] changes, and not that of what is renamed", in `files`.
#[test]
fn rename_keeps_the_time() {
    with_stick(usual(), |files, _, _| async move {
        files.rename("Readme", "Photos/other").await.unwrap();
        let time = files.look_up("Photos/other").await.unwrap().time;
        assert_eq!(time, OLD_TIME);
        files.rename("photos", "images").await.unwrap();
        assert_eq!(files.look_up("images/other").await.unwrap().time, OLD_TIME);
    });
}

/// "If both paths are the same entry, nothing changes, or only the case of the letters if that
/// differs."
#[test]
fn rename_to_the_same_name() {
    with_stick(usual(), |files, _, stick| async move {
        for path in ["Readme", "Photos", "Photos/One.jpg"] {
            files.rename(path, path).await.unwrap();
        }
        files.world().sleep(3_000 * MS).await;
        let changed = stick.borrow().disk.changed().count();
        assert_eq!(changed, 0, "nothing has changed");
        files.rename("readme", "README").await.unwrap();
        files
            .rename("Photos/One.jpg", "photos/ONE.jpg")
            .await
            .unwrap();
        files.rename("photos", "photoS").await.unwrap();
        files
            .rename("LONG NAME.TEXT", "Long Name.Text")
            .await
            .unwrap();
        let names = files.names("").await.unwrap();
        assert_eq!(names, ["Long Name.Text", "README", "photoS"]);
        assert_eq!(files.names("photos").await.unwrap(), ["ONE.jpg"]);
        assert_eq!(files.read_all("readme").await.unwrap(), b"read me");
        let tree = check_later(&files, &stick).await;
        assert_eq!(tree.nodes.len(), 4);
        assert_eq!(tree.file("Long Name.Text"), Some(&pattern(5_000, 3)[..]));
    });
}

/// "**1 second after the last change, `stick` also marks the file system as clean**", and before
/// that everything is there already.
#[test]
fn clean_after_one_second() {
    with_stick(usual(), |files, _, stick| async move {
        for round in 0..3 {
            files.make_folder(&format!("folder {round}")).await.unwrap();
            let last = files.world().now();
            let before = stick.borrow().count(WRITE);
            files.world().sleep(900 * MS).await;
            assert_eq!(stick.borrow().count(WRITE), before, "too early");
            files.world().sleep(1_100 * MS).await;
            let stick = stick.borrow();
            let bytes = volume(&stick);
            assert!(Shape::new(&bytes).is_clean(&bytes));
            assert!(stick.unstored.is_empty(), "the mark is only in the cache");
            for command in stick.commands.iter().filter(|command| command.at > last) {
                assert!([WRITE, SYNCHRONIZE, READ].contains(&command.code));
                assert!(command.at - last < 1_500 * MS);
            }
        }
        // Then it rests.
        let orders = stick.borrow().orders;
        files.world().sleep(60_000 * MS).await;
        assert!(stick.borrow().orders <= orders + 1);
    });
}

/// "**The time of the last change** is stored in local time, with steps of 2 seconds."
#[test]
fn times_are_local() {
    with_stick(usual(), |files, _, stick| async move {
        let world = files.world().clone();
        for (minutes, name) in [(0, "a"), (60, "b"), (-300, "c"), (345, "d"), (840, "e")] {
            // 29 February 2028, 23:59:57.
            let now = 1_835_481_597;
            world.set_date(Some(now), minutes);
            files.open(name, NEW).await.unwrap();
            let found = files.look_up(name).await.unwrap();
            assert!(
                (now - 2..=now + 2).contains(&found.time),
                "{name}: {found:?}"
            );
            assert_eq!(found.time % 2, 0);
            // On the stick, it is the time of the clock on the wall.
            let bytes = volume(&stick.borrow());
            let tree = crate::fat::read(&bytes);
            let local = seconds(tree.nodes[name].modified);
            assert_eq!(
                local,
                found
                    .time
                    .checked_add_signed(i64::from(minutes) * 60)
                    .unwrap()
            );
        }
        // Old files move with the zone.
        world.set_date(Some(1_835_481_597), 60);
        let time = files.look_up("Readme").await.unwrap().time;
        assert_eq!(time, OLD_TIME - 3_600);
        // "FAT has no time before 1980: an earlier one is stored as the start of 1980."
        let start = 315_532_800;
        for (date, name) in [(Some(0), "f"), (Some(start - 7_200), "g"), (None, "h")] {
            world.set_date(None, 0);
            if date.is_some() {
                world.set_date(Some(date.unwrap_or(0) + 200), 0);
            }
            files.open(name, NEW).await.unwrap();
            assert_eq!(files.look_up(name).await.unwrap().time, start, "{name}");
        }
        check_later(&files, &stick).await;
    });
}

/// A change of the contents changes the time, and reading does not.
#[test]
fn writing_changes_the_time() {
    with_stick(usual(), |files, _, _| async move {
        files.read_all("Readme").await.unwrap();
        assert_eq!(files.look_up("Readme").await.unwrap().time, OLD_TIME);
        files.write("Readme", 0, b"R").await.unwrap();
        let now = files.world().seconds().unwrap();
        let time = files.look_up("Readme").await.unwrap().time;
        assert!((now - 3..=now).contains(&time), "{time}, {now}");
        files.world().sleep(10_000 * MS).await;
        files.open("long name.text", EMPTY).await.unwrap();
        let later = files.look_up("long name.text").await.unwrap().time;
        assert!(later >= time + 8, "{later}, {time}");
    });
}

/// "Without a job, the error is `NotFound`", and "nobody has fetched the result of the last one:
/// `AlreadyExists`".
#[test]
fn one_job_at_a_time() {
    with_stick(usual(), |files, _, _| async move {
        assert_eq!(files.result().await, Err(Error::NotFound));
        files.put(0, b"Photos");
        let stick = files.stick();
        let look_up = Request::LookUp { stick, path: 6 };
        let list = Request::List {
            stick,
            path: 6,
            after: 0,
        };
        files.begin(look_up).await.unwrap();
        assert_eq!(files.begin(look_up).await, Err(Error::AlreadyExists));
        assert_eq!(files.begin(list).await, Err(Error::AlreadyExists));
        // Also when it is finished, as long as nobody has asked.
        files.world().sleep(1_000 * MS).await;
        assert_eq!(files.begin(list).await, Err(Error::AlreadyExists));
        assert_eq!(files.finish().await.unwrap().first, 2);
        assert_eq!(files.result().await, Err(Error::NotFound));
        // A job that has failed is over with its error.
        files.put(0, b"nobody");
        files.begin(look_up).await.unwrap();
        assert_eq!(files.finish().await, Err(Error::NotFound));
        assert_eq!(files.result().await, Err(Error::NotFound));
        files.put(0, b"Photos");
        files.begin(list).await.unwrap();
        assert_ne!(files.finish().await.unwrap(), Outcome::default());
    });
}

/// Damage only fails the jobs that meet it.
#[test]
fn a_sector_that_cannot_be_read() {
    let mut builder = Builder::new(small(Kind::Fat16));
    let bytes = builder
        .file("good", &pattern(3_000, 1))
        .file("bad", &pattern(3_000, 2))
        .finish();
    let first = crate::fat::read(&bytes).nodes["bad"].first;
    let sector = builder.shape.place(first + 4) as u64 / 512;
    let mut stick = plain(bytes);
    stick.bad_sectors = sector..sector + 1;
    with_stick(stick, |files, _, stick| async move {
        assert_eq!(files.read_all("bad").await, Err(DISK_FAILED));
        // "An error that only concerns a sector […] fails only this job."
        assert_eq!(files.read_all("good").await, Ok(pattern(3_000, 1)));
        assert_eq!(files.read("bad", 0, 1_024).await, Ok(pattern(1_024, 2)));
        assert_eq!(
            files.read("bad", 2_560, 440).await,
            Ok(pattern(3_000, 2)[2_560..].to_vec())
        );
        files.copy("new", b"new").await.unwrap();
        files.remove("bad", EntryKind::File).await.unwrap();
        assert!(!stick.borrow().is_forgotten);
        assert_eq!(files.world().count_lines("given up"), 0);
        check_later(&files, &stick).await;
    });
}

/// Checks the size and the end of a file that somebody appends to in many steps.
#[test]
fn many_small_writes() {
    with_stick(usual(), |files, _, stick| async move {
        let mut model = Vec::new();
        files.open("log", NEW).await.unwrap();
        for round in 0..60 {
            let line = format!("line {round}\n");
            model.extend(line.as_bytes());
            let answer = files.append("log", line.as_bytes()).await;
            assert_eq!(answer, Ok((line.len() as u64, model.len() as u64)));
        }
        assert_eq!(files.read_all("log").await.unwrap(), model);
        let tree = check_later(&files, &stick).await;
        assert_eq!(tree.file("log"), Some(&model[..]));
        look_at_describe(&files).await;
    });
}

async fn look_at_describe(files: &Files) {
    let answer = files.describe().await;
    assert_eq!(answer, protocol::Message::success([16, 1, 0, 0]));
}
