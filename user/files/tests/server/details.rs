//! `look_at`, `set_time`, `entries` and `space_at`.

use protocol::Error;
use protocol::files::NOT_A_FOLDER;
use runtime::stand_in::StandIn;

use crate::common::*;
use crate::place::{self, ON_DISK};

/// The first number of seconds that is too large.
const END: u64 = 1 << 48;

/// The first number of billionths that is too large.
const BILLION: u64 = 1_000_000_000;

#[test]
fn look_at_returns_all_about_something() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    world.clock.set_exactly(5_000_000_000, 999_999_999);
    init.fill("/file", b"abc");
    init.make_folder("/folder").unwrap();
    init.make_link("file", "/link").unwrap();
    let time = (5_000_000_000, 999_999_999);
    let facts = |path: &str, itself| {
        let look = init.look_at(path, itself).unwrap();
        assert_eq!((look.time, look.place, look.may_change), (time, MAIN, true));
        assert_eq!(look.number >> 63 == 1, !ON_DISK);
        (look.kind, look.size, look.number)
    };
    // For what is no link, word 3 makes no difference.
    let file = facts("/file", false);
    assert_eq!(facts("/file", true), file);
    assert_eq!((file.0, file.1), (FILE, 3));
    let folder = facts("/folder", true);
    assert_eq!(facts("/folder/", false), folder);
    assert_eq!((folder.0, folder.1), (FOLDER_KIND, 0));
    assert_eq!(facts("/link", false), file);
    let link = facts("/link", true);
    assert_eq!((link.0, link.1), (LINK, 4));
    // The same as `look_up`, and `/` works too.
    for (path, look) in [("/file", file), ("/folder", folder), ("/link", file)] {
        let expected = [look.0, look.1, time.0, look.2];
        assert_eq!(init.look_up(path), Ok(expected));
    }
    assert_eq!(facts("/", false).2, init.number_of("/"));
}

#[test]
fn look_at_works_for_streams() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    init.fill("/bin/tool", b"12345");
    init.fill("/tmp/t", b"");
    let paths = [("/a", MAIN), ("/bin/tool", BIN), ("/tmp/t", TMP)];
    for (path, place) in paths {
        for how in [FOR_READING, FOR_WRITING] {
            let (stream, _) = init.open(path, how).unwrap();
            let look = init.look_at_stream(stream).unwrap();
            assert_eq!(Ok(look), init.look_at(path, false));
            assert_eq!((look.kind, look.place), (FILE, place));
        }
    }
    // "A stream also works if its file was renamed or removed."
    let (stream, _) = init.open("/a", FOR_WRITING).unwrap();
    let before = init.look_at_stream(stream).unwrap();
    init.rename("/a", "/home/b").unwrap();
    assert_eq!(init.look_at_stream(stream), Ok(before));
    init.remove("/home/b", FILE).unwrap();
    assert_eq!(init.look_at_stream(stream), Ok(before));
    world.clock.set_exactly(2_000, 5);
    init.write_all(stream, b"abcd").unwrap();
    let after = init.look_at_stream(stream).unwrap();
    assert_eq!((after.size, after.time), (4, (2_000, 5)));
    assert_eq!((after.number, after.place), (before.number, MAIN));
    // "Or for a removed file where it was."
    let (stream, _) = init.open("/tmp/t", FOR_READING).unwrap();
    init.remove("/tmp/t", FILE).unwrap();
    assert_eq!(init.look_at_stream(stream).unwrap().place, TMP);
    let (stream, _) = init.open("/bin/tool", FOR_READING).unwrap();
    init.remove("/bin/tool", FILE).unwrap();
    init.remove("/bin", FOLDER_KIND).unwrap();
    assert_eq!(init.look_at_stream(stream).unwrap().place, BIN);
}

/// "1 if the caller may change something at this place, otherwise 0. If the caller sees nothing,
/// 0."
#[test]
fn look_at_says_who_may_change_something() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/usr").unwrap();
    let places = [
        ("/a", true),
        ("/tmp/a", true),
        ("/bin/a", false),
        ("/usr/a", false),
    ];
    let writer = world.child(20, &init, ("/", "/"), READ_WRITE);
    let reader = world.child(21, &init, ("/", "/"), READ_ONLY);
    let blind = world.program(22, 1);
    for (path, is_open) in places {
        init.fill(path, b"");
        assert!(init.look_at(path, false).unwrap().may_change);
        assert_eq!(writer.look_at(path, false).unwrap().may_change, is_open);
        assert!(!reader.look_at(path, false).unwrap().may_change);
        // For a stream, it is not a question of whether the stream is for writing.
        for how in [FOR_READING, FOR_WRITING] {
            let (stream, _) = init.open(path, how).unwrap();
            for number in [20, 21, 22] {
                init.let_in(stream, number).unwrap();
            }
            assert!(init.look_at_stream(stream).unwrap().may_change);
            assert_eq!(writer.look_at_stream(stream).unwrap().may_change, is_open);
            assert!(!reader.look_at_stream(stream).unwrap().may_change);
            assert!(!blind.look_at_stream(stream).unwrap().may_change);
        }
        assert_eq!(blind.look_at(path, false), Err(Error::NotAllowed));
    }
    for (folder, is_open) in [
        ("/", true),
        ("/bin", false),
        ("/usr", false),
        ("/tmp", true),
    ] {
        assert_eq!(writer.look_at(folder, true).unwrap().may_change, is_open);
    }
}

#[test]
fn errors_of_look_at_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    let without = world.new_program(20, 1);
    init.let_in(stream, 20).unwrap();
    for program in [&init, &without] {
        for word in [2, 3, 1 << 32, u64::MAX] {
            for words in [[0, 0, word], [1, 1, word], [2_000, 0, word], [0, 77, word]] {
                assert_eq!(program.ask(LOOK_AT, &words), Err(wrong(3)));
            }
        }
        for itself in [0, 1] {
            for words in [[0, 0, itself], [1, stream, itself], [2_000, 1, itself]] {
                assert_eq!(program.ask(LOOK_AT, &words), Err(wrong(2)));
            }
        }
    }
    // "For a stream: the caller has no buffer: `NotAllowed`. It is no user: `NotFound`."
    for number in [stream, stream + 100] {
        let answer = without.ask(LOOK_AT, &[0, number]);
        assert_eq!(answer, Err(Error::NotAllowed));
    }
    assert_eq!(init.look_at_stream(stream + 100), Err(Error::NotFound));
    init.make_link("none", "/link").unwrap();
    for (path, error) in [
        ("a:b", wrong(1)),
        ("/none", Error::NotFound),
        ("/none/x", Error::NotFound),
        ("/a/x", NOT_A_FOLDER),
        ("/a/", NOT_A_FOLDER),
        ("/link/x", Error::NotFound),
    ] {
        for itself in [false, true] {
            assert_eq!(init.look_at(path, itself), Err(error), "{path}");
        }
    }
    assert_eq!(init.look_at("/link", false), Err(Error::NotFound));
    assert!(init.look_at("/link", true).is_ok());
}

#[test]
fn set_time_changes_only_the_time() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/file", b"abc");
    init.make_folder("/folder").unwrap();
    init.make_link("file", "/link").unwrap();
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    // "The time of `/home`, `/tmp` and the top folder can be changed."
    let paths = ["/file", "/folder", "/folder/", "/home", "/tmp", "/"];
    for (path, itself) in paths.iter().flat_map(|path| [(path, false), (path, true)]) {
        let before = program.look_at(path, false).unwrap();
        for time in [(0, 0), (0, 1), (END - 1, 999_999_999), (77, 0)] {
            let done = if itself {
                program.set_time_itself(path, time.0, time.1)
            } else {
                program.set_time(path, time.0, time.1)
            };
            assert_eq!(done, Ok(()));
            let after = Look { time, ..before };
            assert_eq!(program.look_at(path, false), Ok(after), "{path}");
            assert_eq!(program.time_of(path), time.0);
        }
    }
    // Nothing above it has changed.
    program.set_time("/folder", 5, 6).unwrap();
    assert_eq!(program.look_at("/", false).unwrap().time, (77, 0));

    // A link, or what it leads to.
    let link = program.look_at("/link", true).unwrap();
    assert_eq!(program.set_time("/link", 10, 11), Ok(()));
    assert_eq!(program.look_at("/link", true), Ok(link));
    assert_eq!(program.look_at("/file", true).unwrap().time, (10, 11));
    assert_eq!(program.set_time_itself("/link", 12, 13), Ok(()));
    assert_eq!(program.look_at("/link", true).unwrap().time, (12, 13));
    assert_eq!(program.look_at("/link", false).unwrap().time, (10, 11));

    // The next change counts again, also if the clock is behind.
    world.clock.set_exactly(3, 4);
    program.fill("/file", b"new");
    assert_eq!(program.look_at("/file", true).unwrap().time, (3, 4));
    program.fill("/folder/x", b"");
    assert_eq!(program.look_at("/folder", true).unwrap().time, (3, 4));
}

#[test]
fn set_time_works_for_streams() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_WRITING).unwrap();
    init.move_to(stream, 2).unwrap();
    assert_eq!(init.set_time_of_stream(stream, (7, 8)), Ok(()));
    assert_eq!(init.look_at("/a", false).unwrap().time, (7, 8));
    assert_eq!(init.position(stream), 2);
    init.remove("/a", FILE).unwrap();
    assert_eq!(init.set_time_of_stream(stream, (9, 10)), Ok(()));
    assert_eq!(init.look_at_stream(stream).unwrap().time, (9, 10));
    // A user of the stream needs neither a buffer nor a right to see the file.
    init.let_in(stream, 20).unwrap();
    let other = world.new_program(20, 1);
    assert_eq!(other.set_time_of_stream(stream, (11, 12)), Ok(()));
    assert_eq!(init.look_at_stream(stream).unwrap().time, (11, 12));
}

#[test]
fn errors_of_set_time_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"");
    init.fill("/bin/a", b"");
    let (reader, _) = init.open("/a", FOR_READING).unwrap();
    let (writer, _) = init.open("/a", FOR_WRITING).unwrap();
    let without = world.new_program(20, 1);
    let blind = world.program(21, 1);
    let odd = [
        BILLION,
        BILLION | THE_LINK_ITSELF,
        1 << 33,
        (1 << 32) - 1,
        u64::MAX,
    ];
    for program in [&init, &without, &blind] {
        // 1. The words, one after the other.
        for words in [
            [0, 0, END, u64::MAX],
            [1, 1, END, u64::MAX],
            [2_000, writer, 0, 0],
        ] {
            assert_eq!(program.ask(SET_TIME, &words), Err(wrong(2)));
        }
        for (one, two) in [(2_000, 0), (0, writer + 100), (0, writer)] {
            for seconds in [END, END + 1, u64::MAX] {
                let words = [one, two, seconds, u64::MAX];
                assert_eq!(program.ask(SET_TIME, &words), Err(wrong(3)));
            }
            for rest in odd {
                let words = [one, two, END - 1, rest];
                assert_eq!(program.ask(SET_TIME, &words), Err(wrong(4)));
            }
        }
        // "Or 2^32 is set for a stream."
        let words = [0, writer + 100, 5, THE_LINK_ITSELF];
        assert_eq!(program.ask(SET_TIME, &words), Err(wrong(4)));
    }
    // 2. A stream.
    assert_eq!(
        init.set_time_of_stream(writer + 100, (5, 5)),
        Err(Error::NotFound)
    );
    assert_eq!(
        init.set_time_of_stream(reader, (5, 5)),
        Err(Error::NotAllowed)
    );
    // 3. A path.
    let program = world.child(22, &init, ("/", "/"), READ_WRITE);
    let looker = world.child(23, &init, ("/", "/"), READ_ONLY);
    assert_eq!(
        without.ask(SET_TIME, &[2_000, 0, 5, 5]),
        Err(Error::NotAllowed)
    );
    assert_eq!(blind.set_time("a:b", 5, 5), Err(wrong(1)));
    assert_eq!(blind.set_time("/none/x", 5, 5), Err(Error::NotAllowed));
    for (path, error) in [
        ("/none/x", Error::NotFound),
        ("/a/x", NOT_A_FOLDER),
        ("/bin/none", Error::NotFound),
        ("/bin/a/", NOT_A_FOLDER),
        ("/bin/a", Error::NotAllowed),
        ("/bin", Error::NotAllowed),
    ] {
        assert_eq!(program.set_time(path, 5, 5), Err(error), "{path}");
        assert_eq!(looker.set_time_itself(path, 5, 5), Err(error), "{path}");
    }
    assert_eq!(looker.set_time("/", 5, 5), Err(Error::NotAllowed));
    assert_eq!(looker.set_time("/a", 5, 5), Err(Error::NotAllowed));
    // Nothing of this has changed anything.
    for path in ["/a", "/bin/a", "/bin", "/"] {
        assert_eq!(init.time_of(path), START, "{path}");
    }
    assert_eq!(init.set_time("/bin/a", 5, 5), Ok(()));
}

/// "The size, as for `look_at`", and all the rest of the table.
#[test]
fn entries_say_the_same_as_look_at() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/f").unwrap();
    for (number, name) in ["é", "b", "B", "a b", "..."].iter().enumerate() {
        world
            .clock
            .set_exactly(2_000 + number as u64, 1_000 - number as u32);
        let path = format!("/f/{name}");
        match number {
            0 => init.make_folder(&path).unwrap(),
            1 => init.make_link("/home/nowhere", &path).unwrap(),
            _ => init.fill(&path, &vec![b'x'; number]),
        }
    }
    for folder in ["/f", "/", "/home/../f/"] {
        let members = init.entries(folder).unwrap();
        for member in &members {
            let name = str::from_utf8(&member.name).unwrap();
            let look = init.look_at(&format!("{folder}/{name}"), true).unwrap();
            assert_eq!(
                (member.kind, member.size, member.time, member.number),
                (look.kind, look.size, look.time, look.number)
            );
        }
        let names: Vec<_> = members
            .iter()
            .map(|member| str::from_utf8(&member.name).unwrap())
            .collect();
        // "In the order of the bytes of their names."
        let expected = match folder {
            "/" => &["bin", "f", "home", "tmp"][..],
            _ => &["...", "B", "a b", "b", "é"],
        };
        assert_eq!(names, expected);
    }
}

#[test]
fn entries_begin_behind_a_name() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    for name in ["a", "b", "ba", "c"] {
        init.make_link("x", &format!("/home/{name}")).unwrap();
    }
    let names = |after| {
        let (members, more) = init.entries_once("/home", after).unwrap();
        assert!(!more);
        members
            .into_iter()
            .map(|member| String::from_utf8(member.name).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(""), ["a", "b", "ba", "c"]);
    assert_eq!(names("a"), ["b", "ba", "c"]);
    // The name need not exist.
    assert_eq!(names("aa"), ["b", "ba", "c"]);
    assert_eq!(names("b"), ["ba", "c"]);
    assert_eq!(names("c"), Vec::<String>::new());
    assert_eq!(names(&"z".repeat(252)), Vec::<String>::new());
    let words = init.put_both(b"/home", b"c");
    assert_eq!(init.ask(ENTRIES, &words), Ok([0; 4]));
}

/// The errors are "those of `list`".
#[test]
fn errors_of_entries_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/file", b"");
    init.make_link("none", "/link").unwrap();
    let blind = world.program(20, 1);
    let without = world.new_program(21, 1);
    let long = "n".repeat(253);
    for label in [LIST, ENTRIES] {
        let ask = |program: &Program<'_, '_>, path: &str, after: &str| {
            let words = program.put_both(path.as_bytes(), after.as_bytes());
            program.ask(label, &words)
        };
        assert_eq!(without.ask(label, &[0, 0]), Err(Error::NotAllowed));
        assert_eq!(ask(&init, "", "a/b"), Err(wrong(1)));
        assert_eq!(init.ask(label, &[1_025, 1]), Err(wrong(1)));
        for after in [".", "..", "a/b", "a:b", "a\0", &long] {
            for program in [&init, &blind] {
                assert_eq!(ask(program, "/none/x", after), Err(wrong(2)));
            }
        }
        for length in [253, 1_025, 1 << 32, u64::MAX] {
            assert_eq!(init.ask(label, &[1, length]), Err(wrong(2)));
        }
        assert_eq!(ask(&blind, "/none/x", "a"), Err(Error::NotAllowed));
        assert_eq!(ask(&init, "/none/x", "a"), Err(Error::NotFound));
        assert_eq!(ask(&init, "/none", "a"), Err(Error::NotFound));
        assert_eq!(ask(&init, "/link", "a"), Err(Error::NotFound));
        assert_eq!(ask(&init, "/file/x", "a"), Err(NOT_A_FOLDER));
        assert_eq!(ask(&init, "/file", "a"), Err(NOT_A_FOLDER));
        assert_eq!(ask(&init, "/file/", "a"), Err(NOT_A_FOLDER));
    }
}

/// "`/bin` and `/usr` have as many as they use, and none are free."
#[test]
fn space_at_says_it_for_each_place() {
    let root = StandIn::root();
    let world = World::with_tmp(&root, 100, Some(20), place::files(100));
    let init = world.init();
    let space = |path: &str| init.space_at(path).unwrap();
    let whole = init.ask(SPACE, &[]).unwrap();
    // For the main part, it says the same as `space`.
    for path in ["/", "/home", "/home/", "/home/.."] {
        assert_eq!(space(path), [whole[0], whole[1], MAIN]);
    }
    assert_eq!(space("/bin"), [1, 0, BIN]);
    assert_eq!(space("/tmp"), [20, 19, TMP]);
    assert_eq!(init.space_at("/usr"), Err(Error::NotFound));
    init.make_folder("/usr").unwrap();
    assert_eq!(space("/usr"), [1, 0, USR]);

    init.fill("/bin/a", &[b'x'; 5_000]);
    init.make_folder("/usr/lib").unwrap();
    init.make_link("x", "/usr/link").unwrap();
    init.fill("/tmp/a", b"x");
    init.make_folder("/tmp/f").unwrap();
    init.make_link("x", "/tmp/f/link").unwrap();
    for path in ["/bin", "/bin/a", "/bin/../bin"] {
        assert_eq!(space(path), [4, 0, BIN]);
    }
    assert_eq!(space("/usr/lib"), [3, 0, USR]);
    assert_eq!(space("/tmp/f"), [20, 15, TMP]);
    // "They do not count" for `space`, "also if there is no disk".
    assert_eq!(init.ask(SPACE, &[]), Ok(whole));
    // "A file that is removed counts as long as a stream leads to it."
    let (stream, _) = init.open("/tmp/a", FOR_READING).unwrap();
    init.remove("/tmp/a", FILE).unwrap();
    assert_eq!(space("/tmp"), [20, 15, TMP]);
    init.close(stream).unwrap();
    assert_eq!(space("/tmp"), [20, 17, TMP]);
    // Everybody who sees the place can ask.
    let reader = world.child(20, &init, ("/tmp", "/tmp"), READ_ONLY);
    assert_eq!(reader.space_at("/"), Ok([20, 17, TMP]));

    init.fill("/file", b"");
    init.make_link("/tmp", "/link").unwrap();
    init.make_link("none", "/nowhere").unwrap();
    assert_eq!(space("/link"), [20, 17, TMP]);
    assert_eq!(space("/file")[2], MAIN);
    assert_eq!(init.space_at("/file/"), Err(NOT_A_FOLDER));
    assert_eq!(init.space_at("/nowhere"), Err(Error::NotFound));
    assert_eq!(init.space_at("/none"), Err(Error::NotFound));
}
