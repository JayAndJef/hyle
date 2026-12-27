//! `list`, `make_folder`, `remove`, `rename` and `look_up`.

use protocol::Error;
use protocol::files::{FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY};
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn list_returns_entries_in_the_order_of_their_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    // `é` has bytes above all of ASCII, and `B` comes before `a`.
    for (index, name) in ["é", "b", "a", "B", "ab", "a.b", "~"].iter().enumerate() {
        world.clock.set(2_000 + index as u64);
        init.fill(&format!("/a/{name}"), &vec![b'x'; index]);
    }
    world.clock.set(1 << 33);
    init.make_folder("/a/c").unwrap();
    let (items, more) = init.list_once("/a", "").unwrap();
    assert!(!more);
    let found: Vec<_> = items
        .iter()
        .map(|item| {
            let name = str::from_utf8(&item.name).unwrap();
            (name, item.kind, item.size, item.time)
        })
        .collect();
    let expected = [
        ("B", 1, 3, 2_003),
        ("a", 1, 2, 2_002),
        ("a.b", 1, 5, 2_005),
        ("ab", 1, 4, 2_004),
        ("b", 1, 1, 2_001),
        ("c", 2, 0, 1 << 33),
        ("~", 1, 6, 2_006),
        ("é", 1, 0, 2_000),
    ];
    assert_eq!(found, expected);
}

#[test]
fn list_goes_on_behind_a_name() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    for name in ["b", "d", "dd", "f"] {
        init.fill(&format!("/home/{name}"), b"");
    }
    let behind = |after: &str| {
        let (items, more) = init.list_once("/home", after).unwrap();
        assert!(!more);
        let names = items
            .into_iter()
            .map(|item| String::from_utf8(item.name).unwrap());
        names.collect::<Vec<_>>()
    };
    assert_eq!(behind("d"), ["dd", "f"]);
    // The name need not exist.
    assert_eq!(behind("a"), ["b", "d", "dd", "f"]);
    assert_eq!(behind("c"), ["d", "dd", "f"]);
    assert_eq!(behind("d\u{1}"), ["dd", "f"]);
    assert_eq!(behind("f"), Vec::<String>::new());
    assert_eq!(behind(&"z".repeat(252)), Vec::<String>::new());
}

#[test]
fn a_long_folder_comes_in_pieces() {
    let root = StandIn::root();
    let world = World::new(&root, 4_000);
    let init = world.init();
    // Each entry takes 270 bytes, so the buffer has room for 970 of them.
    let name = |number: u64| format!("{number:04}{}", "n".repeat(248));
    for number in 0..2_400 {
        init.make_folder(&format!("/home/{}", name(number)))
            .unwrap();
    }
    let mut after = String::new();
    let mut found = Vec::new();
    let mut pieces = 0;
    loop {
        let (items, more) = init.list_once("/home", &after).unwrap();
        assert!(!items.is_empty() && items.len() <= 970);
        let names = items
            .into_iter()
            .map(|item| String::from_utf8(item.name).unwrap());
        found.extend(names);
        after = found.last().unwrap().clone();
        pieces += 1;
        if pieces == 1 {
            // What is added or removed meanwhile can be missing, but nothing comes twice.
            init.remove(&format!("/home/{}", name(0)), FOLDER_KIND)
                .unwrap();
            init.make_folder("/home/0").unwrap();
        }
        if !more {
            break;
        }
    }
    assert!(pieces >= 3);
    assert_eq!(found, (0..2_400).map(name).collect::<Vec<_>>());
}

#[test]
fn errors_of_list_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/file", b"");
    let blind = world.program(20, 1);
    let list = |program: &Program<'_, '_>, path: &[u8], after: &[u8]| {
        let lengths = program.put_both(path, after);
        program.ask(LIST, &lengths).map(|_| ())
    };
    assert_eq!(
        list(&world.new_program(21, 1), b"", b"."),
        Err(Error::NotAllowed)
    );
    let long = [b'n'; 253];
    for after in [
        &b"."[..],
        b"..",
        b"a/b",
        b"/",
        b"a:b",
        b"a\0",
        b"\xff",
        &long,
    ] {
        // Before that, only a mistake in the path itself counts.
        assert_eq!(list(&init, b"", after), Err(wrong(1)));
        assert_eq!(list(&init, b"/", after), Err(wrong(2)));
        assert_eq!(list(&init, b"file/x", after), Err(wrong(2)));
        assert_eq!(list(&init, b"none", after), Err(wrong(2)));
        assert_eq!(list(&blind, b"/", after), Err(wrong(2)));
    }
    init.put(b"/");
    for length in [253, 65_535, 65_536, u64::MAX] {
        assert_eq!(init.ask(LIST, &[1, length]), Err(wrong(2)));
    }
    assert_eq!(list(&blind, b"/", b"a"), Err(Error::NotAllowed));
    assert_eq!(list(&init, b"none", b"a"), Err(Error::NotFound));
    assert_eq!(list(&init, b"file", b""), Err(NOT_A_FOLDER));
    assert_eq!(list(&init, b"file/", b""), Err(NOT_A_FOLDER));
}

#[test]
fn make_folder_makes_an_empty_folder() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    world.clock.set(2_000);
    assert_eq!(init.make_folder("/home/a/"), Ok(()));
    assert_eq!(init.names("/home/a"), Ok(vec![]));
    let [kind, size, time, _] = init.look_up("/home/a").unwrap();
    assert_eq!((kind, size, time), (2, 0, 2_000));
    assert_eq!(init.time_of("/home"), 2_000);
}

#[test]
fn errors_of_make_folder_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 5);
    let init = world.init();
    init.fill("/bin/a", b"");
    let mut names = (0..).map(|number| format!("/{number}"));
    while init.free(5) > 0 {
        init.make_folder(&names.next().unwrap()).unwrap();
    }
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    for path in [
        "/", ".", "..", "/home", "/home/", "/bin", "/bin/a", "/home/..",
    ] {
        assert_eq!(
            program.make_folder(path),
            Err(Error::AlreadyExists),
            "{path}"
        );
    }
    assert_eq!(program.make_folder("/none/a"), Err(Error::NotFound));
    assert_eq!(program.make_folder("/bin/a/b"), Err(NOT_A_FOLDER));
    assert_eq!(program.make_folder("/bin/new"), Err(Error::NotAllowed));
    assert_eq!(program.make_folder("/home/new"), Err(FULL));
    assert_eq!(program.look_up("/home/new"), Err(Error::NotFound));
    init.remove("/0", FOLDER_KIND).unwrap();
    assert_eq!(program.make_folder("/home/new"), Ok(()));
}

#[test]
fn remove_takes_files_and_empty_folders_away() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let before = init.free(100);
    init.make_folder("/a").unwrap();
    init.make_folder("/a/b").unwrap();
    init.fill("/a/x", b"");
    world.clock.set(2_000);
    assert_eq!(init.remove("/a/x", FILE), Ok(()));
    assert_eq!(init.look_up("/a/x"), Err(Error::NotFound));
    assert_eq!((init.time_of("/a"), init.time_of("/")), (2_000, START));
    assert_eq!(init.remove("/a", FOLDER_KIND), Err(NOT_EMPTY));
    assert_eq!(init.remove("/a/b/", FOLDER_KIND), Ok(()));
    assert_eq!(init.remove("/a/.", FOLDER_KIND), Ok(()));
    assert_eq!(init.time_of("/"), 2_000);
    init.expect_free(100, before);
}

#[test]
fn errors_of_remove_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/bin/file", b"");
    init.make_folder("/bin/folder").unwrap();
    init.fill("/bin/folder/x", b"");
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    let without_buffer = world.new_program(21, 1);
    for kind in [0, 3, 4, 1 << 32 | 1, u64::MAX] {
        assert_eq!(program.remove("", kind), Err(wrong(2)));
        assert_eq!(without_buffer.remove("", kind), Err(wrong(2)));
    }
    for kind in [FILE, FOLDER_KIND] {
        assert_eq!(program.remove("", kind), Err(wrong(1)));
        assert_eq!(program.remove("/bin/none", kind), Err(Error::NotFound));
    }
    assert_eq!(program.remove("/bin/folder", FILE), Err(IS_A_FOLDER));
    assert_eq!(program.remove("/bin/file", FOLDER_KIND), Err(NOT_A_FOLDER));
    assert_eq!(program.remove("/bin/file", FILE), Err(Error::NotAllowed));
    // The rights count before it matters what is in the folder.
    assert_eq!(
        program.remove("/bin/folder", FOLDER_KIND),
        Err(Error::NotAllowed)
    );
    assert_eq!(init.remove("/bin/folder", FOLDER_KIND), Err(NOT_EMPTY));
    program.fill("/home/x", b"");
    assert_eq!(program.remove("/home", FOLDER_KIND), Err(Error::NotAllowed));
}

#[test]
fn rename_moves_a_file() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.make_folder("/b").unwrap();
    init.fill("/a/x", b"text");
    let number = init.number_of("/a/x");
    let free = init.free(100);
    world.clock.set(2_000);
    assert_eq!(init.rename("/a/x", "b/y"), Ok(()));
    assert_eq!(init.look_up("/a/x"), Err(Error::NotFound));
    assert_eq!(init.contents("/b/y"), b"text");
    assert_eq!(init.number_of("/b/y"), number);
    // Something was removed from one folder, and added to the other one.
    let times = ["/a", "/b", "/"].map(|path| init.time_of(path));
    assert_eq!(times, [2_000, 2_000, START]);
    world.clock.set(3_000);
    assert_eq!(init.rename("/b/y", "/b/z"), Ok(()));
    let times = ["/a", "/b", "/"].map(|path| init.time_of(path));
    assert_eq!(times, [2_000, 3_000, START]);
    init.expect_free(100, free);
}

#[test]
fn rename_moves_a_folder_with_all_that_is_in_it() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    for folder in ["/a", "/a/b", "/a/b/c", "/ab"] {
        init.make_folder(folder).unwrap();
    }
    init.fill("/a/b/c/x", b"deep");
    init.fill("/ab/y", b"near");
    let number = init.number_of("/a/b/c");
    world.clock.set(2_000);
    assert_eq!(init.rename("/a", "/home/new/"), Ok(()));
    assert_eq!(init.contents("/home/new/b/c/x"), b"deep");
    assert_eq!(init.number_of("/home/new/b/c"), number);
    assert_eq!(init.names("/").unwrap(), ["ab", "bin", "home", "tmp"]);
    assert_eq!(init.contents("/ab/y"), b"near");
    // Nothing was added to the folder itself, or removed.
    assert_eq!(init.time_of("/home/new"), START);
    assert_eq!(init.time_of("/home"), 2_000);
}

#[test]
fn rename_replaces_what_is_there() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let start = init.free(100);
    init.fill("/a", b"new");
    init.fill("/b", &[b'o'; 5_000]);
    init.expect_free(100, start - 2 - 3);
    assert_eq!(init.rename("/a", "/b"), Ok(()));
    assert_eq!(init.contents("/b"), b"new");
    assert_eq!(init.look_up("/a"), Err(Error::NotFound));
    // The old one does not count any more.
    init.expect_free(100, start - 2);

    init.make_folder("/c").unwrap();
    init.make_folder("/d").unwrap();
    init.fill("/c/x", b"");
    assert_eq!(init.rename("/c", "/d"), Ok(()));
    assert_eq!(init.names("/d").unwrap(), ["x"]);
    assert_eq!(init.look_up("/c"), Err(Error::NotFound));
    init.expect_free(100, start - 4);
}

#[test]
fn renaming_to_the_same_place_changes_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.fill("/a/x", b"text");
    init.make_folder("/a/b").unwrap();
    world.clock.set(2_000);
    let before = ["/", "/a", "/a/x", "/a/b"].map(|path| init.look_up(path));
    assert_eq!(init.rename("/a/x", "/a//./x"), Ok(()));
    // Item 4 counts before what comes behind: not empty, and lying in itself.
    assert_eq!(init.rename("/a", "/a/b/.."), Ok(()));
    assert_eq!(init.rename("/a", "/a/"), Ok(()));
    let after = ["/", "/a", "/a/x", "/a/b"].map(|path| init.look_up(path));
    assert_eq!(after, before);
    assert_eq!(init.contents("/a/x"), b"text");
}

#[test]
fn errors_of_rename_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/bin/file", b"");
    for folder in ["/full", "/full/in", "/empty"] {
        init.make_folder(folder).unwrap();
    }
    init.fill("/full/file", b"");
    init.fill("/file", b"");
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);

    // 1 and 2. The paths, and then whether the old one leads to something.
    assert_eq!(program.rename("/none", "/file/x"), Err(NOT_A_FOLDER));
    assert_eq!(program.rename("/none", "/bin/x"), Err(Error::NotFound));
    assert_eq!(
        program.rename("/bin/none", "/bin/none"),
        Err(Error::NotFound)
    );
    // 3. The rights at both places.
    assert_eq!(program.rename("/bin/file", "/file"), Err(Error::NotAllowed));
    assert_eq!(program.rename("/file", "/bin/file"), Err(Error::NotAllowed));
    assert_eq!(
        program.rename("/bin/file", "/bin/file"),
        Err(Error::NotAllowed)
    );
    assert_eq!(program.rename("/file", "/bin"), Err(Error::NotAllowed));
    assert_eq!(program.rename("/home", "/home/x"), Err(Error::NotAllowed));
    assert_eq!(program.rename("/", "/full"), Err(Error::NotAllowed));
    // 5. Into itself.
    for new in [
        "/full/new",
        "/full/in",
        "/full/in/new",
        "/full/file",
        "/full/in/",
    ] {
        assert_eq!(program.rename("/full", new), Err(wrong(2)), "{new}");
    }
    // 6. A file and a folder.
    for new in ["/empty", "/empty/", "/full", "/", "/full/in/.."] {
        assert_eq!(program.rename("/file", new), Err(IS_A_FOLDER), "{new}");
    }
    assert_eq!(program.rename("/empty", "/file"), Err(NOT_A_FOLDER));
    assert_eq!(program.rename("/full", "/file"), Err(NOT_A_FOLDER));
    assert_eq!(program.rename("/file", "/new/"), Err(NOT_A_FOLDER));
    assert_eq!(program.rename("/file", "/full/file/"), Err(NOT_A_FOLDER));
    // 7. A folder that is not empty.
    assert_eq!(program.rename("/empty", "/full"), Err(NOT_EMPTY));
    assert_eq!(program.rename("/full/in", "/full"), Err(NOT_EMPTY));
    assert_eq!(program.rename("/full/in", "/"), Err(NOT_EMPTY));

    // None of these has changed anything.
    assert_eq!(
        program.names("/").unwrap(),
        ["bin", "empty", "file", "full", "home", "tmp"]
    );
    assert_eq!(program.names("/full").unwrap(), ["file", "in"]);
    assert_eq!(program.names("/bin").unwrap(), ["file"]);
}

/// It frees room, and takes none.
#[test]
fn rename_and_remove_work_without_room() {
    let root = StandIn::root();
    let world = World::new(&root, 6);
    let init = world.init();
    for name in ["/a", "/b", "/c", "/d"] {
        if init.free(6) > 0 {
            init.fill(name, b"");
        }
    }
    init.expect_free(6, 0);
    assert_eq!(init.rename("/a", "/new"), Ok(()));
    init.expect_free(6, 0);
    assert_eq!(init.rename("/new", "/b"), Ok(()));
    init.expect_free(6, 1);
    assert_eq!(init.remove("/b", FILE), Ok(()));
    init.expect_free(6, 2);
}

#[test]
fn look_up_returns_kind_size_time_and_number() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    world.clock.set(u64::from(u32::MAX) + 5);
    init.fill("/a", b"12345");
    let [kind, size, time, _] = init.look_up("/a").unwrap();
    assert_eq!((kind, size, time), (1, 5, u64::from(u32::MAX) + 5));
    let [kind, size, ..] = init.look_up("/").unwrap();
    assert_eq!((kind, size), (2, 0));
    assert_eq!(init.look_up("/none"), Err(Error::NotFound));
    assert_eq!(init.look_up("/none/"), Err(Error::NotFound));
    assert_eq!(init.look_up("/a/"), Err(NOT_A_FOLDER));
}

#[test]
fn without_a_clock_all_times_are_0() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    world.clock.set(0);
    init.fill("/home/a", b"text");
    init.make_folder("/home/b").unwrap();
    for path in ["/home", "/home/a", "/home/b"] {
        assert_eq!(init.time_of(path), 0);
    }
}
