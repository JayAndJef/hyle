//! The operations of version 3 on a stick, and the order of their errors.

use protocol::Error;
use protocol::files::{FULL, NOT_A_FOLDER, NOT_A_LINK, TOO_FAR};

use crate::tree::Tree;
use crate::world::{
    ENTRIES, LOOK_AT, MAKE_LINK, OPEN, Program, READ_AT, READ_LINK, READ_NOW, READY, SEEK,
    SET_SIZE, SET_TIME, SPACE_AT, WRITE_AT, WRITE_NOW, World, wrong,
};

/// The first number that is too large for a place, a size or a time.
const TOO_LARGE: u64 = 1 << 48;

fn usual() -> Tree {
    Tree::default()
        .file("Readme", b"read me")
        .folder("Photos")
        .file("Photos/One.jpg", &[7; 1_300])
}

/// Asks with a path and two more words.
fn ask(program: &Program<'_>, label: u64, path: &str, words: [u64; 2]) -> Result<[u64; 4], Error> {
    let [second, third] = words;
    program.ask(label, &[program.put(path.as_bytes()), 0, second, third])
}

/// "`set_size` and `set_time` fail with `NotAllowed`."
#[test]
fn sizes_and_times_stay() {
    let world = World::with(usual());
    let init = world.init();
    let reader = world.child(2, &init, "/", "/usb", 1);
    let (stream, _) = init.open("/usb/Readme", 3).unwrap();
    let (reads, _) = init.open("/usb/Readme", 1).unwrap();
    let refused = Err(Error::NotAllowed);
    for size in [0, 3, 7, 8, 1 << 40] {
        assert_eq!(init.ask(SET_SIZE, &[stream, size]), refused, "{size}");
    }
    assert_eq!(init.ask(SET_SIZE, &[reads, 0]), refused);
    // These count before.
    let size = init.ask(SET_SIZE, &[stream, TOO_LARGE]);
    assert_eq!(size, Err(wrong(2)));
    let nobody = reader.ask(SET_SIZE, &[stream, 0]);
    assert_eq!(nobody, Err(Error::NotFound));

    for path in ["/usb", "/usb/", "/usb/readme", "/usb/photos/"] {
        assert_eq!(ask(&init, SET_TIME, path, [5, 0]), refused, "{path}");
        assert_eq!(ask(&init, SET_TIME, path, [5, 1 << 32]), refused, "{path}");
    }
    assert_eq!(init.ask(SET_TIME, &[0, stream, 5, 0]), refused);
    assert_eq!(init.ask(SET_TIME, &[0, reads, 5, 0]), refused);
    assert_eq!(ask(&reader, SET_TIME, "readme", [5, 0]), refused);
    for (path, words, error) in [
        ("/usb/no", [TOO_LARGE, 0], wrong(3)),
        ("/usb/no", [5, 1_000_000_000], wrong(4)),
        ("/usb/no/x", [5, 0], Error::NotFound),
        ("/usb/no", [5, 0], Error::NotFound),
        ("/usb/readme/x", [5, 0], NOT_A_FOLDER),
        ("/usb/readme/", [5, 0], NOT_A_FOLDER),
    ] {
        assert_eq!(ask(&init, SET_TIME, path, words), Err(error), "{path}");
    }
    let nobody = reader.ask(SET_TIME, &[0, stream, 5, 0]);
    assert_eq!(nobody, Err(Error::NotFound));
    assert_eq!(world.stick.get().tree(), usual());
    // "A file can still be made empty when it is opened."
    assert_eq!(init.open("/usb/readme", 2 | 16).unwrap().1, 0);
}

/// "On a stick there are none."
#[test]
fn there_are_no_links() {
    let world = World::with(usual());
    let init = world.init();
    let make = |target: &str, path: &str| init.ask(MAKE_LINK, &init.put_both(target, path));
    for (target, path, error) in [
        ("", "/usb/no/x", wrong(1)),
        ("x", "/usb/no/x", Error::NotFound),
        ("x", "/usb/readme/x", NOT_A_FOLDER),
        ("x", "/usb", Error::AlreadyExists),
        ("x", "/usb/README", Error::AlreadyExists),
        ("x", "/usb/photos/", Error::AlreadyExists),
        ("x", "/usb/new/", NOT_A_FOLDER),
        ("x", "/usb/new", Error::NotAllowed),
        ("readme", "/usb/photos/new", Error::NotAllowed),
    ] {
        assert_eq!(make(target, path), Err(error), "{path}");
    }
    let read = |path: &str| init.ask(READ_LINK, &[init.put(path.as_bytes())]);
    for (path, error) in [
        ("/usb", NOT_A_LINK),
        ("/usb/photos", NOT_A_LINK),
        ("/usb/readme", NOT_A_LINK),
        ("/usb/no", Error::NotFound),
        ("/usb/readme/x", NOT_A_FOLDER),
    ] {
        assert_eq!(read(path), Err(error), "{path}");
    }
    assert_eq!(world.stick.get().tree(), usual());
    // So 64 in `how` changes nothing.
    let how = 1 | 64;
    let [stream, size, ..] = init.ask(OPEN, &[init.put(b"/usb/readme"), how]).unwrap();
    assert_eq!(
        (size, init.read(stream, 9).unwrap()),
        (7, b"read me".to_vec())
    );
}

/// Without a stick, `NotAllowed` counts as for `make_folder`.
#[test]
fn nobody_makes_a_link_named_usb() {
    let world = World::new();
    let init = world.init();
    let make = |path: &str| init.ask(MAKE_LINK, &init.put_both("/home", path));
    assert_eq!(make("/usb"), Err(Error::NotAllowed));
    assert_eq!(make("/home/../usb"), Err(Error::NotAllowed));
    assert_eq!(make("/usb/x"), Err(Error::NotFound));
    init.make_link("x", "/home/l");
    assert_eq!(init.rename("/home/l", "/usb"), Err(Error::NotAllowed));
    for label in [LOOK_AT, SPACE_AT, ENTRIES, SET_TIME, READ_LINK] {
        let result = ask(&init, label, "/usb", [0, 0]);
        assert_eq!(result, Err(Error::NotFound), "{label:x}");
    }
}

#[test]
fn seek_moves_the_position() {
    let world = World::with(usual());
    let init = world.init();
    let (stream, _) = init.open("/usb/readme", 3).unwrap();
    let seek = |by: i64, from: u64| init.ask(SEEK, &[stream, by.cast_unsigned(), from]);
    assert_eq!(seek(5, 0), Ok([5, 7, 0, 0]));
    assert_eq!(seek(-2, 1), Ok([3, 7, 0, 0]));
    assert_eq!(init.read(stream, 1).unwrap(), b"d");
    assert_eq!(seek(0, 1), Ok([4, 7, 0, 0]));
    assert_eq!(seek(-1, 2), Ok([6, 7, 0, 0]));
    assert_eq!(seek(-7, 1), Err(wrong(2)));
    assert_eq!(seek(-8, 2), Err(wrong(2)));
    assert_eq!(seek(1 << 48, 0), Err(wrong(2)));
    assert_eq!(seek((1 << 48) - 7, 2), Err(wrong(2)));
    // After an error, the position is the same.
    assert_eq!(init.read(stream, 9).unwrap(), b"e");
    assert_eq!(init.write(stream, b"!"), Ok(1));
    assert_eq!(seek(0, 2), Ok([8, 8, 0, 0]));
    assert_eq!(seek(2, 2), Ok([10, 8, 0, 0]));
    // The number of the operation first, then the stream, then the position.
    assert_eq!(init.ask(SEEK, &[stream + 1, 0, 3]), Err(wrong(3)));
    let nobody = init.ask(SEEK, &[stream + 1, u64::MAX, 0]);
    assert_eq!(nobody, Err(Error::NotFound));
}

/// "They […] begin at this place, and leave the position as it is."
#[test]
fn a_place_does_not_move_the_position() {
    for how in [3, 3 | 4] {
        let world = World::with(usual());
        let init = world.init();
        let (stream, _) = init.open("/usb/readme", how).unwrap();
        init.move_to(stream, 2).unwrap();
        assert_eq!(init.ask(READ_AT, &[stream, 3, 4]), Ok([3, 0, 0, 0]));
        assert_eq!(init.get(3), b" me");
        assert_eq!(init.ask(READ_AT, &[stream, 9, 7]), Ok([0; 4]));
        assert_eq!(init.ask(READ_AT, &[stream, 9, TOO_LARGE - 1]), Ok([0; 4]));
        let count = init.put(b"lead");
        assert_eq!(init.ask(WRITE_AT, &[stream, count, 0]), Ok([4, 0, 0, 0]));
        // Behind the end, there are zeros between.
        let count = init.put(b"!");
        assert_eq!(init.ask(WRITE_AT, &[stream, count, 9]), Ok([1, 0, 0, 0]));
        assert_eq!(init.read(stream, 20).unwrap(), b"ad me\0\0!", "{how}");
        assert_eq!(init.contents("/usb/readme").unwrap(), b"lead me\0\0!");
        // "A place on the stick takes at most 64 KiB of each request."
        let count = init.put(&[5; 100_000]);
        let taken = init.ask(WRITE_AT, &[stream, count, 1]).unwrap()[0];
        assert!((1..=65_536).contains(&taken));
        assert_eq!(init.look_up("/usb/readme").unwrap()[1], 1 + taken);
    }
}

#[test]
fn errors_of_a_place_come_in_the_order_of_the_page() {
    let world = World::with(usual());
    let init = world.init();
    let (reads, _) = init.open("/usb/readme", 1).unwrap();
    let (writes, _) = init.open("/usb/readme", 2).unwrap();
    for label in [READ_AT, WRITE_AT] {
        let wrong_way = if label == READ_AT { writes } else { reads };
        for (words, error) in [
            ([99, 0, TOO_LARGE], wrong(2)),
            ([99, 262_145, TOO_LARGE], wrong(2)),
            ([99, 1, TOO_LARGE], wrong(3)),
            ([99, 1, 0], Error::NotFound),
            ([wrong_way, 1, 0], Error::NotAllowed),
        ] {
            assert_eq!(init.ask(label, &words), Err(error), "{label:x} {words:?}");
        }
    }
    let count = init.put(b"x");
    let far = init.ask(WRITE_AT, &[writes, count, 7 + (1 << 20) + 1]);
    assert_eq!(far, Err(TOO_FAR));
    world.stick.get().limit(Some(0));
    let count = init.put(b"x");
    assert_eq!(init.ask(WRITE_AT, &[writes, count, 0]), Err(FULL));
    assert_eq!(world.stick.get().tree(), usual());
}

/// Returns the numbers at these bytes.
fn number<const SIZE: usize>(bytes: &[u8], place: usize) -> u64 {
    let mut all = [0; 8];
    all[..SIZE].copy_from_slice(&bytes[place..place + SIZE]);
    u64::from_le_bytes(all)
}

/// The table of `look_at`, with 5 for `/usb`.
#[test]
fn look_at_says_the_same_as_look_up() {
    let world = World::with(usual());
    let init = world.init();
    let reader = world.child(2, &init, "/usb", "/usb", 1);
    let check = |bytes: &[u8], [kind, size, time, file]: [u64; 4], can_change: u64| {
        assert_eq!(number::<8>(bytes, 0), size);
        assert_eq!(number::<8>(bytes, 8), time);
        assert_eq!(number::<8>(bytes, 16), file);
        assert!(number::<4>(bytes, 24) < 1_000_000_000);
        assert_eq!(number::<4>(bytes, 28), kind);
        assert_eq!(number::<4>(bytes, 32), 5);
        assert_eq!(number::<4>(bytes, 36), can_change);
        assert_eq!(number::<8>(bytes, 40), 0);
    };
    for path in ["/usb", "/usb/README", "/usb/photos/", "/usb/photos/one.jpg"] {
        let expected = init.look_up(path).unwrap();
        for itself in [0, 1] {
            assert_eq!(ask(&init, LOOK_AT, path, [itself, 0]), Ok([48, 0, 0, 0]));
            check(&init.get(48), expected, 1);
        }
        let inside = path.strip_prefix("/usb").unwrap();
        let inside = if inside.is_empty() { "/" } else { inside };
        assert_eq!(ask(&reader, LOOK_AT, inside, [0, 0]), Ok([48, 0, 0, 0]));
        check(&reader.get(48), expected, 0);
    }
    for (path, itself, error) in [
        ("/usb/no", 2, wrong(3)),
        ("/usb/no", 1, Error::NotFound),
        ("/usb/readme/", 0, NOT_A_FOLDER),
        ("/usb/readme/x", 0, NOT_A_FOLDER),
    ] {
        assert_eq!(ask(&init, LOOK_AT, path, [itself, 0]), Err(error), "{path}");
    }
    // A stream, whose file has grown since it was opened.
    let (stream, _) = init.open("/usb/readme", 2 | 4).unwrap();
    init.write(stream, b"!").unwrap();
    assert_eq!(init.ask(LOOK_AT, &[0, stream]), Ok([48, 0, 0, 0]));
    let bytes = init.get(48);
    check(&bytes, init.look_up("/usb/readme").unwrap(), 1);
    assert_eq!(number::<8>(&bytes, 0), 8);
    // "If the caller sees nothing, 0", also here.
    let blind = world.program(3, 1);
    init.ask(0x5_0013, &[stream, 3]).unwrap();
    assert_eq!(blind.ask(LOOK_AT, &[0, stream]), Ok([48, 0, 0, 0]));
    assert_eq!(number::<4>(&blind.get(48), 36), 0);
    let nobody = reader.ask(LOOK_AT, &[0, stream]);
    assert_eq!(nobody, Err(Error::NotFound));
}

/// "For a stick, both numbers are 0, because the server does not know them."
#[test]
fn nobody_knows_the_space_of_a_stick() {
    let world = World::with(usual());
    let init = world.init();
    for path in ["/usb", "/usb/", "/usb/photos", "/usb/readme"] {
        assert_eq!(ask(&init, SPACE_AT, path, [0, 0]), Ok([0, 0, 5, 0]));
    }
    for (path, error) in [
        ("/usb/no", Error::NotFound),
        ("/usb/no/x", Error::NotFound),
        ("/usb/readme/", NOT_A_FOLDER),
    ] {
        assert_eq!(ask(&init, SPACE_AT, path, [0, 0]), Err(error), "{path}");
    }
}

/// "Files are always ready, also those on a stick, where the four requests can take as long as the
/// stick does."
#[test]
fn a_file_on_a_stick_is_always_ready() {
    let world = World::with(usual());
    let init = world.init();
    let (both, _) = init.open("/usb/readme", 3).unwrap();
    let (reads, _) = init.open("/usb/readme", 1).unwrap();
    assert_eq!(init.ask(READY, &[both, 3]), Ok([3, 0, 0, 0]));
    assert_eq!(init.ask(READY, &[both, 2]), Ok([2, 0, 0, 0]));
    assert_eq!(init.ask(READY, &[reads, 3]), Ok([1, 0, 0, 0]));
    assert_eq!(init.ask(READY, &[reads, 2]), Ok([0; 4]));
    assert_eq!(init.ask(READY, &[99, 0]), Err(wrong(2)));
    assert_eq!(init.ask(READY, &[99, 1]), Err(Error::NotFound));

    assert_eq!(init.ask(READ_NOW, &[both, 4]), Ok([4, 0, 0, 0]));
    assert_eq!(init.get(4), b"read");
    let count = init.put(b"ing");
    assert_eq!(init.ask(WRITE_NOW, &[both, count]), Ok([3, 0, 0, 0]));
    // At the end it is ready too, and never answers `NotYet`.
    assert_eq!(init.ask(READ_NOW, &[both, 4]), Ok([0; 4]));
    assert_eq!(init.ask(READY, &[both, 1]), Ok([1, 0, 0, 0]));
    assert_eq!(init.contents("/usb/readme").unwrap(), b"reading");
    for (label, words, error) in [
        (READ_NOW, [99, 0], wrong(2)),
        (READ_NOW, [99, 1], Error::NotFound),
        (WRITE_NOW, [99, 262_145], wrong(2)),
        (WRITE_NOW, [reads, 1], Error::NotAllowed),
    ] {
        assert_eq!(init.ask(label, &words), Err(error), "{label:x} {words:?}");
    }
    // They wait in the same queue as all others.
    let other = world.child(2, &init, "/", "/", 3);
    let slow = other.begin(LOOK_AT, &[other.put(b"/usb/readme")]);
    let reading = init.begin(READ_NOW, &[reads, 1]);
    assert!(slow.is_waiting() && reading.is_waiting());
    world.work();
    assert_eq!(reading.result(), Some(Ok([1, 0, 0, 0])));
}

/// An entry of `entries`: size, time, number, kind and name.
type Entry = (u64, u64, u64, u64, String);

/// Splits what `entries` has put into the buffer.
fn split(mut bytes: &[u8]) -> Vec<Entry> {
    let mut entries = Vec::new();
    while !bytes.is_empty() {
        let end = 32 + usize::from(bytes[29]);
        assert_eq!(bytes[30..32], [0; 2]);
        assert!(number::<4>(bytes, 24) < 1_000_000_000);
        let [size, time, file] = [0, 8, 16].map(|place| number::<8>(bytes, place));
        let name = String::from_utf8(bytes[32..end].to_vec()).unwrap();
        entries.push((size, time, file, bytes[28].into(), name));
        bytes = &bytes[end..];
    }
    entries
}

/// Returns all entries, and how many requests that took.
fn entries(program: &Program<'_>, path: &str, buffer: u64) -> (Vec<Entry>, usize) {
    let mut all: Vec<Entry> = Vec::new();
    let mut requests = 0;
    loop {
        let after = all.last().map_or("", |entry| &entry.4);
        let lengths = program.put_both(path, after);
        let [bytes, more, a, b] = program.ask(ENTRIES, &lengths).unwrap();
        assert!(bytes <= buffer && more <= 1 && [a, b] == [0; 2]);
        requests += 1;
        let new = split(&program.get(bytes));
        assert!(more == 0 || !new.is_empty(), "nothing, but more");
        all.extend(new);
        if more == 0 {
            return (all, requests);
        }
    }
}

/// "The words, the order and the errors are those of `list`", for each size of a buffer.
#[test]
fn entries_fit_into_every_buffer() {
    let mut tree = usual().folder("Long");
    // The longest names, and short ones between them.
    for number in 0..200 {
        let long = format!("Long/{number:03}{}", "n".repeat(249));
        tree = tree.file(&long, &vec![1; number]);
        tree = tree.folder(&format!("Long/{number:03}"));
    }
    let world = World::with(tree);
    let init = world.init();
    let mut others = Vec::new();
    let mut expected = None;
    for (number, pages) in [(2, 64), (100, 16), (200, 4)] {
        // "If 16 programs have such a large one already, […] it has 16. If 64 programs have a
        // buffer, it has 4."
        while others.len() < [0, 16, 64][usize::from(pages < 64) + usize::from(pages < 16)] {
            others.push(world.program(300 + others.len() as u64, 1));
        }
        let program = world.child(number, &init, "/", "/", 3);
        assert_eq!(program.ask(0x6_0001, &[]).unwrap()[1], pages);
        let (all, requests) = entries(&program, "/usb/long", pages * 4_096);
        assert_eq!(all.len(), 400);
        // They need 200 × (284 + 35) bytes.
        assert!(requests as u64 >= 63_800_u64.div_ceil(pages * 4_096));
        let listed = program.names("/usb/long").unwrap();
        assert!(all.iter().map(|entry| &entry.4).eq(&listed));
        for (size, time, file, kind, name) in all.iter().step_by(37) {
            let found = program.look_up(&format!("/usb/Long/{name}")).unwrap();
            assert_eq!(found, [*kind, *size, *time, *file]);
        }
        let first = expected.get_or_insert_with(|| all.clone());
        assert!(*first == all, "{pages}");
        // Files work with this buffer too.
        let path = format!("/usb/new{pages}");
        let bytes: Vec<u8> = (0..70_000_u32).map(|n| (n % 251) as u8).collect();
        let (stream, _) = program.open(&path, 3 | 8).unwrap();
        for part in bytes.chunks(16_384) {
            assert_eq!(program.write(stream, part), Ok(part.len() as u64));
        }
        program.close(stream).unwrap();
        assert!(program.contents(&path).unwrap() == bytes);
        assert_eq!(ask(&program, LOOK_AT, &path, [0, 0]), Ok([48, 0, 0, 0]));
    }
}

/// "An entry has 32 bytes and the name", also in `/`, where `usb` stands among the others.
#[test]
fn entries_of_the_top_have_the_stick() {
    let world = World::with(usual());
    let init = world.init();
    init.make_link("/usb", "/a");
    let (all, _) = entries(&init, "/", 262_144);
    let kinds: Vec<_> = all.iter().map(|entry| (&*entry.4, entry.3)).collect();
    let expected = [("a", 3), ("bin", 2), ("home", 2), ("tmp", 2), ("usb", 2)];
    assert_eq!(kinds, expected);
    let usb = init.look_up("/usb").unwrap();
    assert_eq!([all[4].3, all[4].0, all[4].1, all[4].2], usb);
    let (stick, _) = entries(&init, "/a", 262_144);
    let names: Vec<_> = stick.iter().map(|entry| &*entry.4).collect();
    assert_eq!(names, ["Photos", "Readme"]);
    for (path, after, error) in [
        ("/usb/no", ".", wrong(2)),
        ("/usb/no", "", Error::NotFound),
        ("/usb/readme", "", NOT_A_FOLDER),
    ] {
        let result = init.ask(ENTRIES, &init.put_both(path, after));
        assert_eq!(result, Err(error), "{path} {after}");
    }
}
