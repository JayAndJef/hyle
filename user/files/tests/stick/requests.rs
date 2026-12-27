//! Every operation on a stick, and the order of its errors.

use protocol::Error;
use protocol::files::{
    DISK_FAILED, FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, OTHER_PLACE, PATH_TOO_LONG, TOO_FAR,
};
use protocol::stick::Request;

use crate::tree::Tree;
use crate::world::{BUFFER, LOOK_UP, OPEN, READ, World, wrong};

fn usual() -> Tree {
    Tree::default()
        .file("Readme", b"read me")
        .folder("Photos")
        .file("Photos/One.jpg", &[7; 1_300])
        .folder("empty")
}

/// A program that opens, writes, moves, reads and closes, as on the disk.
#[test]
fn a_file_from_front_to_back() {
    let world = World::with(usual());
    let init = world.init();
    let (stream, size) = init.open("/usb/photos/New.txt", 3 | 8).unwrap();
    assert_eq!(size, 0);
    assert_eq!(init.write(stream, b"hello"), Ok(5));
    assert_eq!(init.write(stream, b" stick"), Ok(6));
    assert_eq!(init.read(stream, 9).unwrap(), b"");
    assert_eq!(init.move_to(stream, 1), Ok(11));
    assert_eq!(init.read(stream, 4).unwrap(), b"ello");
    assert_eq!(init.write(stream, b"!"), Ok(1));
    assert_eq!(init.read(stream, 65_536).unwrap(), b"stick");
    assert_eq!(init.move_to(stream, 100), Ok(11));
    assert_eq!(init.read(stream, 5).unwrap(), b"");
    assert_eq!(init.write(stream, b"end"), Ok(3));
    assert_eq!(init.close(stream), Ok(()));
    let mut expected = b"hello!stick".to_vec();
    expected.resize(100, 0);
    expected.extend(b"end");
    let node = world.stick.get().tree().find("photos/new.txt").unwrap();
    assert_eq!(
        node.path, "Photos/New.txt",
        "the folder as it is written there"
    );
    assert_eq!(node.bytes.unwrap(), expected);
}

/// "Every write goes to the end of the file, wherever the position is", also if somebody else has
/// made the file longer meanwhile.
#[test]
fn writing_at_the_end() {
    let world = World::with(usual());
    let init = world.init();
    let (first, size) = init.open("/usb/readme", 2 | 4).unwrap();
    assert_eq!(size, 7);
    let (second, _) = init.open("/usb/README", 3 | 4).unwrap();
    assert_ne!(first, second);
    init.write(first, b"1").unwrap();
    init.write(second, b"2").unwrap();
    init.move_to(first, 0).unwrap();
    init.write(first, b"3").unwrap();
    // After a write, the position is behind what was written.
    init.write(second, b"4").unwrap();
    assert_eq!(init.read(second, 9).unwrap(), b"");
    assert_eq!(init.contents("/usb/Readme").unwrap(), b"read me1234");
}

/// "Writing there fills the gap with zeros, up to 1 MiB of them. Beyond that, `write` fails with
/// `TooFar`."
#[test]
fn gaps() {
    let world = World::with(usual());
    let init = world.init();
    let (stream, _) = init.open("/usb/Readme", 3).unwrap();
    init.move_to(stream, 7 + (1 << 20) + 1).unwrap();
    assert_eq!(init.write(stream, b"x"), Err(TOO_FAR));
    init.move_to(stream, 7 + (1 << 20)).unwrap();
    assert_eq!(init.write(stream, b"x"), Ok(1));
    assert_eq!(init.move_to(stream, (1 << 48) - 1), Ok(8 + (1 << 20)));
    assert_eq!(init.read(stream, 1).unwrap(), b"");
    assert_eq!(init.write(stream, b"x"), Err(TOO_FAR));
    assert_eq!(
        init.ask_now(crate::world::MOVE_TO, &[stream, 1 << 48]),
        Err(wrong(2))
    );
}

/// "A file has less than 4 GiB. Beyond that, `write` takes what fits, or fails with `Full`." What
/// fits is a matter of `stick`, and the program hears how much that was.
#[test]
fn a_part_of_a_write() {
    let world = World::with(usual());
    let init = world.init();
    let (stream, _) = init.open("/usb/new", 3 | 8).unwrap();
    world.stick.get().limit(Some(4));
    assert_eq!(init.write(stream, b"0123456789"), Ok(4));
    assert_eq!(init.write(stream, b"456789"), Ok(4));
    world.stick.get().limit(Some(0));
    assert_eq!(init.write(stream, b"89"), Err(FULL));
    world.stick.get().limit(None);
    // A failed write leaves the position where it was.
    assert_eq!(init.write(stream, b"89"), Ok(2));
    assert_eq!(init.contents("/usb/new").unwrap(), b"0123456789");
}

/// Reads and writes with the whole buffer, and with wrong lengths.
#[test]
fn sizes_of_reads_and_writes() {
    let world = World::with(usual());
    let init = world.init();
    let data: Vec<u8> = (0..200_000_u32)
        .map(|n| u8::try_from(n % 251).unwrap())
        .collect();
    init.fill("/usb/large", &data);
    assert_eq!(init.contents("/usb/large").unwrap(), data);
    // "A place on the stick takes at most 64 KiB of each request."
    let (stream, _) = init.open("/usb/large", 3).unwrap();
    assert_eq!(init.write(stream, &data), Ok(65_536));
    assert_eq!(init.write(stream, &data[65_536..]), Ok(65_536));
    init.close(stream).unwrap();
    assert_eq!(init.contents("/usb/large").unwrap(), data);
    let (stream, _) = init.open("/usb/large", 1).unwrap();
    let jobs = world.stick.get().jobs().len();
    for most in [0, BUFFER as u64 + 1, u64::MAX] {
        assert_eq!(init.read(stream, most), Err(wrong(2)));
    }
    // "The stream is not for writing", and neither needs the stick.
    assert_eq!(
        init.ask(crate::world::WRITE, &[stream, 1]),
        Err(Error::NotAllowed)
    );
    assert_eq!(init.ask(READ, &[stream + 1, 1]), Err(Error::NotFound));
    assert_eq!(world.stick.get().jobs().len(), jobs);
    let (stream, _) = init.open("/usb/large", 2).unwrap();
    assert_eq!(init.read(stream, 1), Err(Error::NotAllowed));
}

/// The errors of `open`, in order.
#[test]
fn errors_of_open() {
    let world = World::with(usual());
    let init = world.init();
    let reader = world.child(2, &init, "/", "/usb", 1);
    for how in [0, 4, 8, 64, 1 | 4, 1 | 16, 2 | 32, 1 | 4 | 8, 128 | 1] {
        // "`how` has an unknown bit, […]" counts before the path.
        assert_eq!(
            init.ask_now(OPEN, &[init.put(b"/usb/no/x"), how]),
            Err(wrong(2)),
            "{how}"
        );
    }
    // There are no links here, so 64 changes nothing.
    assert_eq!(init.open("/usb/no/x", 1 | 64), Err(Error::NotFound));
    assert_eq!(init.open("/usb/photos", 1 | 64), Err(IS_A_FOLDER));
    assert_eq!(init.open("/usb/no/x", 3 | 8), Err(Error::NotFound));
    assert_eq!(init.open("/usb/Readme/x", 3 | 8), Err(NOT_A_FOLDER));
    assert_eq!(init.open("/usb/photos", 1), Err(IS_A_FOLDER));
    assert_eq!(init.open("/usb/photos/", 3 | 8 | 32), Err(IS_A_FOLDER));
    assert_eq!(init.open("/usb/new/", 3 | 8), Err(NOT_A_FOLDER));
    assert_eq!(init.open("/usb/new", 3), Err(Error::NotFound));
    assert_eq!(
        init.open("/usb/README", 3 | 8 | 32),
        Err(Error::AlreadyExists)
    );
    // Whether it exists counts before the rights.
    assert_eq!(reader.open("new", 3), Err(Error::NotFound));
    assert_eq!(reader.open("readme", 3 | 8 | 32), Err(Error::AlreadyExists));
    assert_eq!(reader.open("photos", 3), Err(IS_A_FOLDER));
    assert_eq!(reader.open("new", 3 | 8), Err(Error::NotAllowed));
    assert_eq!(reader.open("readme", 3), Err(Error::NotAllowed));
    assert_eq!(reader.open("readme", 3 | 16), Err(Error::NotAllowed));
    let (stream, size) = reader.open("readme", 1).unwrap();
    assert_eq!(size, 7);
    reader.close(stream).unwrap();
    assert_eq!(
        world.stick.get().tree(),
        usual(),
        "a failed request has changed something"
    );
}

/// 8 in `how` needs no 2. "The caller may not change something here, and `how` has 2, or the file
/// would have to be made: `NotAllowed`."
#[test]
fn a_file_can_be_made_only_to_be_read() {
    let world = World::with(usual());
    let init = world.init();
    let reader = world.child(2, &init, "/", "/usb", 1);
    let (stream, size) = init.open("/usb/new", 1 | 8).unwrap();
    assert_eq!((size, init.read(stream, 1).unwrap()), (0, Vec::new()));
    assert_eq!(init.write(stream, b"x"), Err(Error::NotAllowed));
    assert_eq!(init.look_up("/usb/new").unwrap()[..2], [1, 0]);
    let (stream, _) = init.open("/usb/README", 1 | 8).unwrap();
    assert_eq!(init.read(stream, 9).unwrap(), b"read me");
    let again = init.open("/usb/new", 1 | 8 | 32);
    assert_eq!(again, Err(Error::AlreadyExists));
    assert_eq!(reader.open("newer", 1 | 8), Err(Error::NotAllowed));
    assert_eq!(reader.open("new", 1 | 8 | 32), Err(Error::AlreadyExists));
    assert!(reader.open("readme", 1 | 8).is_ok());
}

/// "The caller is a user of 64 streams: `LimitReached`." Then no file was made or emptied.
#[test]
fn too_many_streams() {
    let world = World::with(usual());
    let init = world.init();
    let streams: Vec<_> = (0..64)
        .map(|_| init.open("/usb/Readme", 1).unwrap().0)
        .collect();
    assert_eq!(init.open("/usb/new", 3 | 8), Err(Error::LimitReached));
    assert_eq!(
        init.open("/usb/photos/one.jpg", 3 | 16),
        Err(Error::LimitReached)
    );
    assert_eq!(
        init.open("/usb/no", 1),
        Err(Error::NotFound),
        "counts first"
    );
    assert_eq!(world.stick.get().tree(), usual());
    init.close(streams[3]).unwrap();
    init.open("/usb/new", 3 | 8).unwrap();
}

/// "Some characters are not allowed: `NotAllowed`."
#[test]
fn names_that_fat_does_not_allow() {
    let world = World::with(usual());
    let init = world.init();
    for name in [
        "a*b", "a\"", "a?", "a<b", "a>b", "a|b", "a\\b", "end.", "end ", "\u{1}",
    ] {
        let path = format!("/usb/photos/{name}");
        let refused = Err(Error::NotAllowed);
        assert_eq!(init.make_folder(&path), refused, "{name:?}");
        assert_eq!(init.open(&path, 3 | 8).map(drop), refused, "{name:?}");
        assert_eq!(init.rename("/usb/Readme", &path), refused, "{name:?}");
        assert_eq!(init.look_up(&path), Err(Error::NotFound), "{name:?}");
    }
    // This one is not allowed anywhere.
    let error = init.make_folder("/usb/a:b");
    assert_eq!(error, Err(wrong(1)));
    assert_eq!(world.stick.get().tree(), usual());
}

/// The errors of `make_folder` and `remove`, in order.
#[test]
fn errors_of_make_folder_and_remove() {
    let world = World::with(usual());
    let init = world.init();
    let reader = world.child(2, &init, "/", "/usb", 1);
    let walled = world.child(3, &init, "/usb/empty", "/usb/empty", 3);
    assert_eq!(init.make_folder("/usb/no/x"), Err(Error::NotFound));
    assert_eq!(init.make_folder("/usb/readme/x"), Err(NOT_A_FOLDER));
    assert_eq!(reader.make_folder("PHOTOS"), Err(Error::AlreadyExists));
    assert_eq!(reader.make_folder("readme"), Err(Error::AlreadyExists));
    assert_eq!(reader.make_folder("new"), Err(Error::NotAllowed));

    assert_eq!(init.remove("/usb/no", 3), Err(wrong(2)));
    assert_eq!(reader.remove("no", 1), Err(Error::NotFound));
    assert_eq!(reader.remove("photos", 1), Err(IS_A_FOLDER));
    assert_eq!(reader.remove("readme", 2), Err(NOT_A_FOLDER));
    assert_eq!(init.remove("/usb/readme/", 1), Err(NOT_A_FOLDER));
    assert_eq!(
        reader.remove("photos", 2),
        Err(Error::NotAllowed),
        "before `NotEmpty`"
    );
    assert_eq!(reader.remove("readme", 1), Err(Error::NotAllowed));
    assert_eq!(init.remove("/usb/photos", 2), Err(NOT_EMPTY));
    // "It is the top folder of the caller"
    assert_eq!(walled.remove("/", 2), Err(Error::NotAllowed));
    assert_eq!(world.stick.get().tree(), usual());

    init.make_folder("/usb/photos/new/").unwrap();
    assert_eq!(
        world.stick.get().tree().find("photos/new").unwrap().path,
        "Photos/new"
    );
    init.remove("/usb/photos/NEW/", 2).unwrap();
    init.remove("/usb/PHOTOS/ONE.jpg", 1).unwrap();
    init.remove("/usb/photos", 2).unwrap();
    assert_eq!(init.names("/usb").unwrap(), ["Readme", "empty"]);
}

/// The errors of `rename`, in order.
#[test]
fn errors_of_rename() {
    let world = World::with(usual());
    let init = world.init();
    let reader = world.child(2, &init, "/", "/usb", 1);
    assert_eq!(
        init.rename("/usb/no/a", "/usb/Readme/b"),
        Err(Error::NotFound)
    );
    assert_eq!(
        init.rename("/usb/no", "/usb/Readme/b"),
        Err(NOT_A_FOLDER),
        "both ways first"
    );
    assert_eq!(reader.rename("no", "new"), Err(Error::NotFound));
    assert_eq!(init.rename("/usb/readme/", "/usb/new"), Err(NOT_A_FOLDER));
    assert_eq!(reader.rename("readme", "new"), Err(Error::NotAllowed));
    assert_eq!(reader.rename("photos", "photos/x"), Err(Error::NotAllowed));
    assert_eq!(init.rename("/usb/photos", "/usb/PHOTOS/x"), Err(wrong(2)));
    assert_eq!(init.rename("/usb/readme", "/usb/photos"), Err(IS_A_FOLDER));
    assert_eq!(init.rename("/usb/photos", "/usb/readme"), Err(NOT_A_FOLDER));
    assert_eq!(init.rename("/usb/readme", "/usb/new/"), Err(NOT_A_FOLDER));
    assert_eq!(init.rename("/usb/empty", "/usb/photos"), Err(NOT_EMPTY));
    assert_eq!(world.stick.get().tree(), usual());

    init.rename("/usb/photos", "/usb/empty").unwrap();
    init.rename("/usb/readme", "/usb/EMPTY/one.JPG").unwrap();
    let tree = world.stick.get().tree();
    let paths: Vec<_> = tree.nodes.values().map(|node| &*node.path).collect();
    assert_eq!(paths, ["empty", "empty/one.JPG"]);
    assert_eq!(init.contents("/usb/empty/One.jpg").unwrap(), b"read me");
}

/// "Both name the same file or folder: no error, and nothing changes", but on a stick "only the
/// case of the letters if that differs".
#[test]
fn renaming_changes_the_case() {
    let world = World::with(usual());
    let init = world.init();
    init.rename("/usb/readme", "/usb/README").unwrap();
    init.rename("/usb/photos", "/usb/PhOtOs").unwrap();
    assert_eq!(init.names("/usb").unwrap(), ["PhOtOs", "README", "empty"]);
    assert_eq!(init.names("/usb/photos").unwrap(), ["One.jpg"]);
    init.rename("/usb/README", "/usb/README").unwrap();
    assert_eq!(init.contents("/usb/readme").unwrap(), b"read me");
}

/// "**Nothing can be renamed from `/usb` to another place or back:** `OtherPlace`."
#[test]
fn nothing_moves_between_places() {
    let world = World::with(usual());
    let init = world.init();
    init.fill("/home/a", b"a");
    init.make_folder("/home/f").unwrap();
    for (old, new) in [
        ("/usb/Readme", "/home/new"),
        ("/usb/photos", "/home/new"),
        ("/home/a", "/usb/new"),
        ("/home/f", "/usb/new"),
        ("/home/a", "/usb/readme"),
        ("/usb/readme", "/home/a"),
        ("/usb/photos/../readme", "/home/../home/new"),
    ] {
        assert_eq!(init.rename(old, new), Err(OTHER_PLACE), "{old} to {new}");
    }
    // "The old one does not exist" and what is on the way count first.
    assert_eq!(init.rename("/usb/no", "/home/new"), Err(Error::NotFound));
    assert_eq!(init.rename("/home/no", "/usb/new"), Err(Error::NotFound));
    assert_eq!(init.rename("/home/a", "/usb/no/new"), Err(Error::NotFound));
    assert_eq!(world.stick.get().tree(), usual());
    assert_eq!(init.contents("/home/a").unwrap(), b"a");
}

/// "**What is open cannot be removed, renamed, replaced or lie in a folder that is renamed:**
/// `NotAllowed`." In every way to write the path, and until the last user has closed it.
#[test]
fn what_is_open_stays() {
    let world = World::with(usual());
    let init = world.init();
    let other = world.child(2, &init, "/", "/usb", 3);
    for how in [1, 2, 3 | 4] {
        let (stream, _) = init.open("/usb/photos/ONE.jpg", how).unwrap();
        // It counts for all programs.
        for program in [&init, &other] {
            let refused = Err(Error::NotAllowed);
            assert_eq!(program.remove("/usb/PHOTOS/one.JPG", 1), refused);
            assert_eq!(program.rename("/usb/Photos/One.jpg", "/usb/x"), refused);
            assert_eq!(
                program.rename("/usb/readme", "/usb/photos/one.jpg"),
                refused
            );
            assert_eq!(program.rename("/usb/PHOTOS", "/usb/x"), refused);
            // Everything beside it can change, also with a name that begins alike.
            program.fill("/usb/Photos/One.jpg2", b"2");
            program
                .rename("/usb/Photos/one.jpg2", "/usb/Photos/One")
                .unwrap();
            program.remove("/usb/Photos/One", 1).unwrap();
        }
        // It can be opened again, and emptied: the page forbids only the four.
        let (again, _) = other.open("photos/one.jpg", 1).unwrap();
        init.close(stream).unwrap();
        assert_eq!(
            init.remove("/usb/photos/one.jpg", 1),
            Err(Error::NotAllowed)
        );
        other.close(again).unwrap();
        init.rename("/usb/photos", "/usb/x").unwrap();
        init.rename("/usb/x", "/usb/Photos").unwrap();
    }
    // The end of a program closes its streams.
    other.open("photos/one.jpg", 1).unwrap();
    assert_eq!(
        init.remove("/usb/photos/one.jpg", 1),
        Err(Error::NotAllowed)
    );
    world.end(&other);
    init.remove("/usb/photos/one.jpg", 1).unwrap();
}

/// A file that is opened while the request to remove it waits, and the other way round.
#[test]
fn opening_during_a_remove() {
    for removes_first in [false, true] {
        let world = World::with(usual());
        let init = world.init();
        let other = world.child(2, &init, "/", "/usb", 3);
        let remove = |p: &crate::world::Program<'_>| {
            p.begin(crate::world::REMOVE, &[p.put(b"/usb/readme"), 1])
        };
        let open = |p: &crate::world::Program<'_>| p.begin(OPEN, &[p.put(b"/usb/README"), 1]);
        let (removing, opening) = if removes_first {
            (remove(&init), open(&other))
        } else {
            let opening = open(&other);
            (remove(&init), opening)
        };
        world.work();
        let is_there = world.stick.get().tree().find("Readme").is_ok();
        if removes_first {
            assert_eq!(removing.result(), Some(Ok([0; 4])));
            assert_eq!(opening.result(), Some(Err(Error::NotFound)));
            assert!(!is_there);
        } else {
            let [stream, ..] = opening.result().unwrap().unwrap();
            assert_eq!(removing.result(), Some(Err(Error::NotAllowed)));
            assert_eq!(other.read(stream, 10).unwrap(), b"read me");
        }
    }
}

/// "The stick cannot be written": `NotAllowed` for each change, and reading works.
#[test]
fn a_protected_stick() {
    let world = World::with(usual());
    world.stick.get().protect();
    let init = world.init();
    let refused = Err(Error::NotAllowed);
    assert_eq!(init.make_folder("/usb/new"), refused);
    assert_eq!(init.remove("/usb/readme", 1), refused);
    assert_eq!(init.rename("/usb/readme", "/usb/new"), refused);
    assert_eq!(init.open("/usb/readme", 3).map(drop), refused);
    assert_eq!(init.open("/usb/new", 2 | 8).map(drop), refused);
    assert_eq!(init.contents("/usb/readme").unwrap(), b"read me");
    assert_eq!(init.make_folder("/usb/photos"), Err(Error::AlreadyExists));
    assert_eq!(world.stick.get().tree(), usual());
}

/// Every job of every operation can fail with `DiskFailed`, and that is what the program hears. The
/// next request works.
#[test]
fn every_job_can_fail() {
    type Step = fn(&crate::world::Program<'_>) -> Result<(), Error>;
    let steps: [Step; 9] = [
        |p| p.look_up("/usb/photos/one.jpg").map(drop),
        |p| p.names("/usb/photos").map(drop),
        |p| p.make_folder("/usb/photos/new"),
        |p| p.remove("/usb/readme", 1),
        |p| p.rename("/usb/photos", "/usb/new"),
        |p| p.open("/usb/readme", 3 | 16).map(drop),
        |p| p.contents("/usb/readme").map(drop),
        |p| p.set_folder("/usb/photos"),
        |p| p.let_into(9, "/usb", "/usb/photos", 1),
    ];
    for (index, step) in steps.into_iter().enumerate() {
        for skip in 0..20 {
            let world = World::with(usual());
            let init = world.init();
            world.stick.get().fail(skip, DISK_FAILED);
            let result = step(&init);
            let jobs = world.stick.get().jobs().len();
            if jobs <= skip {
                assert_eq!(result, Ok(()), "{index}");
                assert!(skip > 0, "{index} needs no job");
                break;
            }
            assert_eq!(result, Err(DISK_FAILED), "{index}, job {skip}");
            assert_eq!(jobs, skip + 1, "{index} goes on after a failure");
            assert_eq!(init.look_up("/usb/readme").unwrap()[1], 7);
        }
    }
}

/// `list` in pieces, "in the order of the bytes of their names", with names behind which a list
/// begins that do not exist.
#[test]
fn long_lists() {
    let mut tree = Tree::default().folder("many");
    let mut names = Vec::new();
    for number in 0..700 {
        // Upper case comes before lower case.
        let letter = if number % 2 == 0 { 'A' } else { 'a' };
        let name = format!("{letter}{number:04}{}", "x".repeat(200));
        tree = tree.file(&format!("many/{name}"), b"");
        names.push(name);
    }
    names.sort_unstable();
    let world = World::with(tree);
    let init = world.init();
    assert_eq!(init.names("/usb/MANY").unwrap(), names);
    let (items, more) = init.list_once("/usb/many", "Z").unwrap();
    assert!(more);
    assert_eq!(items[0].name, names[350]);
    assert_eq!(init.list_once("/usb/many", "z"), Ok((Vec::new(), false)));
    // "the name is not valid: `InvalidArgument` with 2"
    for name in ["a/b", "..", "a:b"] {
        assert_eq!(init.list_once("/usb/no", name), Err(wrong(2)), "{name}");
    }
}

/// "**If a path leads through `/usb`, the server removes `.` and `..` with the name before it
/// first,** and only then looks whether the folders exist."
#[test]
fn dots_in_paths() {
    let world = World::with(usual());
    let init = world.init();
    init.fill("/home/a", b"home");
    for path in [
        "/usb/x/../readme",
        "/usb/./readme",
        "/usb/x/y/../../readme",
        "/usb/readme/../readme",
        "/usb//photos/.././/readme",
        "/home/../usb/readme",
        "/../../usb/readme",
        "/usb/photos/../../usb/readme",
    ] {
        assert_eq!(init.contents(path).unwrap(), b"read me", "{path}");
    }
    assert_eq!(init.contents("/usb/../home/a").unwrap(), b"home");
    assert_eq!(init.contents("/usb/x/../../home/a").unwrap(), b"home");
    init.set_folder("/usb/photos").unwrap();
    assert_eq!(init.contents("../readme").unwrap(), b"read me");
    assert_eq!(init.contents("x/../one.jpg").unwrap().len(), 1_300);
    assert_eq!(init.contents("../../home/a").unwrap(), b"home");
    assert_eq!(init.look_up(".").unwrap()[0], 2);
    // Elsewhere, each folder must exist.
    assert_eq!(init.look_up("/home/x/../a"), Err(Error::NotFound));
}

/// The current folder is there as it is written, and is a text like everywhere.
#[test]
fn the_current_folder() {
    let world = World::with(usual());
    let init = world.init();
    init.set_folder("/usb/PHOTOS/").unwrap();
    assert_eq!(init.folder().unwrap(), "/usb/Photos");
    assert_eq!(init.look_up("ONE.jpg").unwrap()[1], 1_300);
    init.rename("/usb/photos", "/usb/other").unwrap();
    assert_eq!(init.look_up("one.jpg"), Err(Error::NotFound));
    init.make_folder("/usb/photos").unwrap();
    assert_eq!(init.names(".").unwrap(), Vec::<String>::new());
    // "The folder need not exist any more."
    world.stick.get().pull();
    assert_eq!(init.folder().unwrap(), "/usb/Photos");
    assert_eq!(init.look_up("x"), Err(Error::NotFound));
    assert_eq!(init.set_folder("/home"), Ok(()));
}

/// "Written from the top of the tree and without `.` and `..`, it can have 4,096 bytes". And the
/// way counts before it.
#[test]
fn paths_that_are_too_long() {
    let world = World::with(usual());
    let init = world.init();
    let name = "n".repeat(250);
    init.set_folder("/usb").unwrap();
    while init.folder().unwrap().len() + 251 <= 4_096 {
        init.make_folder(&name).unwrap();
        init.set_folder(&name).unwrap();
    }
    let room = 4_096 - init.folder().unwrap().len() - 1;
    let fits = "f".repeat(room);
    let is_too_long = "f".repeat(room + 1);
    init.make_folder(&fits).unwrap();
    assert_eq!(init.make_folder(&is_too_long), Err(PATH_TOO_LONG));
    assert_eq!(init.look_up(&is_too_long), Err(PATH_TOO_LONG));
    assert_eq!(
        init.look_up(&format!("no/{is_too_long}")),
        Err(Error::NotFound)
    );
    // What is removed does not count.
    assert_eq!(
        init.look_up(&format!("{is_too_long}/../{fits}")).unwrap()[0],
        2
    );
}

/// Files that somebody has only looked at do not change, and `files` does not ask for more than it
/// needs: "The server gets them from the program `stick`, and keeps nothing of them itself."
#[test]
fn nothing_is_kept() {
    let world = World::with(usual());
    let init = world.init();
    assert_eq!(init.contents("/usb/readme").unwrap(), b"read me");
    world.stick.get().change(|tree| {
        *tree = tree.clone().file("Readme", b"changed").file("more", b"");
    });
    assert_eq!(init.contents("/usb/readme").unwrap(), b"changed");
    assert_eq!(init.names("/usb").unwrap().len(), 4);
    let (stream, _) = init.open("/usb/readme", 3).unwrap();
    world
        .stick
        .get()
        .change(|tree| *tree = tree.clone().file("Readme", b"again, and longer"));
    assert_eq!(init.move_to(stream, 0), Ok(17));
    assert_eq!(init.read(stream, 100).unwrap(), b"again, and longer");
    let changes = world.stick.get().jobs();
    let changes = changes.iter().filter(|job| {
        !matches!(
            job.request,
            Request::LookUp { .. }
                | Request::List { .. }
                | Request::Read { .. }
                | Request::Open { .. }
        )
    });
    assert_eq!(changes.count(), 0);
}

/// "Every request with a path": the errors that need no stick come at once.
#[test]
fn errors_that_need_no_stick() {
    let world = World::with(usual());
    let init = world.init();
    let nobody = world.program(5, 1);
    let unready = world.new_program(6, 1);
    assert_eq!(unready.ask_now(LOOK_UP, &[4]), Err(Error::NotAllowed));
    assert_eq!(
        nobody.ask_now(LOOK_UP, &[nobody.put(b"/usb")]),
        Err(Error::NotAllowed)
    );
    assert_eq!(nobody.ask_now(LOOK_UP, &[0]), Err(wrong(1)));
    assert_eq!(init.ask_now(LOOK_UP, &[1_025]), Err(wrong(1)));
    assert_eq!(
        init.ask_now(LOOK_UP, &[init.put(b"/usb/a:b")]),
        Err(wrong(1))
    );
    assert_eq!(
        init.ask_now(LOOK_UP, &[init.put(b"/usb/\xff")]),
        Err(wrong(1))
    );
    assert!(world.stick.get().jobs().is_empty());
}

/// What is open cannot lie in a folder that is removed: `NotAllowed`, "which counts before
/// `NotEmpty`".
#[test]
fn removing_a_folder_with_an_open_file() {
    let world = World::with(usual());
    let init = world.init();
    init.open("/usb/photos/one.jpg", 1).unwrap();
    assert_eq!(init.remove("/usb/photos", 2), Err(Error::NotAllowed));
}

/// A program with a small buffer, because 16 others have a large one, can do the same at `/usb`.
#[test]
fn a_program_with_a_small_buffer() {
    let world = World::with(usual());
    let init = world.init();
    for number in 100..115 {
        world.program(number, 1);
    }
    let small = world.child(200, &init, "/", "/", 3);
    assert_eq!(small.ask(0x6_0001, &[]).unwrap()[1], 16);
    let bytes: Vec<u8> = (0..150_000_u32).map(|n| (n % 251) as u8).collect();
    let (stream, _) = small.open("/usb/new", 3 | 8).unwrap();
    let mut rest = bytes.as_slice();
    while !rest.is_empty() {
        let part = &rest[..rest.len().min(65_536)];
        let taken = small.write(stream, part).unwrap() as usize;
        assert!((1..=part.len()).contains(&taken));
        rest = &rest[taken..];
    }
    assert_eq!(small.read(stream, 65_537), Err(wrong(2)));
    assert_eq!(small.close(stream), Ok(()));
    assert!(small.contents("/usb/new").unwrap() == bytes);
    assert!(init.contents("/usb/new").unwrap() == bytes);
    // More entries than fit into its buffer.
    let names: Vec<_> = (0..400).map(|n| format!("{n:0200}")).collect();
    for name in &names {
        small.make_folder(&format!("/usb/empty/{name}")).unwrap();
    }
    assert!(small.list_once("/usb/empty", "").unwrap().1);
    assert_eq!(small.names("/usb/empty").unwrap(), names);
}
