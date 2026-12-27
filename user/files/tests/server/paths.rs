//! Which paths are valid, where they lead, and the errors that every request with a path has.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use protocol::Error;
use protocol::files::{IS_A_FOLDER, NOT_A_FOLDER, PATH_TOO_LONG};
use runtime::stand_in::StandIn;

use crate::common::*;

/// Sends every request that has a path, with `path` in the place of each of its paths. The
/// other path of `rename` and of `admit_to` is `/`, which always leads somewhere if the
/// program sees anything. Each must fail: `error` gets the word with the length of the path.
fn all_fail(program: &Program<'_, '_>, path: &[u8], error: impl Fn(u64) -> Error) {
    let length = path.len() as u64;
    all_fail_with(program, path, length, error);
}

/// Does the same with another length than that of the path.
fn all_fail_with(
    program: &Program<'_, '_>,
    path: &[u8],
    length: u64,
    error: impl Fn(u64) -> Error,
) {
    first_fails(program, path, length, &error);
    program.put_both(b"/", path);
    assert_eq!(program.ask(RENAME, &[1, length]), Err(error(2)));
    let words = [500, 1, length, READ_ONLY];
    assert_eq!(program.ask(ADMIT_TO, &words), Err(error(3)));
    // The target of the new link comes first.
    program.put_both(b"/", path);
    assert_eq!(program.ask(MAKE_LINK, &[1, length]), Err(error(2)));
}

/// Does the same without the second paths of `rename` and `admit_to`.
fn first_fails(program: &Program<'_, '_>, path: &[u8], length: u64, error: impl Fn(u64) -> Error) {
    let single: [(u64, &[u64]); 17] = [
        (OPEN, &[FOR_READING]),
        (OPEN, &[FOR_WRITING | MAKE]),
        (LIST, &[0]),
        (MAKE_FOLDER, &[]),
        (REMOVE, &[FILE]),
        (REMOVE, &[FOLDER_KIND]),
        (LOOK_UP, &[]),
        (SET_FOLDER, &[]),
        (OPEN, &[FOR_READING | DO_NOT_FOLLOW]),
        (OPEN, &[FOR_WRITING | MAKE | MUST_BE_NEW | DO_NOT_FOLLOW]),
        (LOOK_AT, &[0, 0]),
        (LOOK_AT, &[0, 1]),
        (SET_TIME, &[0, 5, 6]),
        (SET_TIME, &[0, 5, THE_LINK_ITSELF]),
        (READ_LINK, &[]),
        (ENTRIES, &[0]),
        (SPACE_AT, &[]),
    ];
    for (label, others) in single {
        program.put(path);
        let words = [&[length], others].concat();
        // For these two, 0 means that there is no path, and that counts first.
        let no_path = length == 0 && [LOOK_AT, SET_TIME].contains(&label);
        let expected = if no_path { wrong(2) } else { error(1) };
        assert_eq!(program.ask(label, &words), Err(expected), "{label:#x}");
    }
    program.put_both(path, b"/");
    assert_eq!(program.ask(RENAME, &[length, 1]), Err(error(1)));
    let words = [500, length, 1, READ_ONLY];
    assert_eq!(program.ask(ADMIT_TO, &words), Err(error(2)));
}

#[test]
fn a_program_without_a_buffer_can_name_no_path() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let program = world.new_program(1, 1);
    // That counts before every mistake in the length.
    for length in [1, 0, 1_025, u64::MAX] {
        all_fail_with(&program, b"/", length, |_| Error::NotAllowed);
    }
    assert_eq!(program.ask(FOLDER, &[]), Err(Error::NotAllowed));
}

#[test]
fn paths_that_are_not_valid_are_refused() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let too_long_name = [b'n'; 253];
    let too_long_later = [&b"home/"[..], &too_long_name, b"/x"].concat();
    let wrong_paths = [
        &b""[..],
        b"a\0",
        b"a/b:c",
        b"\0",
        b"home/\0/x",
        b"\xff",
        b"home/\xc3",
        // The first half of a character is in one name, and the second one in the next.
        b"\xc3/\xa9",
        &too_long_name,
        &too_long_later,
        &[b'/'; 1_025],
    ];
    for path in wrong_paths {
        all_fail(&init, path, wrong);
    }
    for length in [1_025, 65_536, 65_537, 1 << 32, u64::MAX] {
        all_fail_with(&init, b"/", length, wrong);
    }
    // It also counts if the program sees nothing.
    let blind = world.program(20, 1);
    first_fails(&blind, b"", 0, wrong);
    first_fails(&blind, b"a\0", 2, wrong);
    all_fail(&blind, b"/", |_| Error::NotAllowed);
    all_fail(&blind, b"missing/x", |_| Error::NotAllowed);
}

#[test]
fn the_longest_names_and_paths_work() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let name = "n".repeat(252);
    init.make_folder(&name).unwrap();
    // 84 characters with 3 bytes each.
    let euros = "€".repeat(84);
    init.fill(&format!("{name}/{euros}"), b"x");
    assert_eq!(init.names(&name), Ok(vec![euros]));

    let path = "./".repeat(511) + "ab";
    assert_eq!(path.len(), 1_024);
    init.fill(&path, b"y");
    assert_eq!(init.contents("ab"), b"y");
    assert_eq!(init.contents(&("/".repeat(1_022) + "ab")), b"y");
}

#[test]
fn unusual_names_are_ordinary_names() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    // Upper and lower case differ, and only `.` and `..` are special.
    let names = [
        "...", ".a", "..a", "a", "A", "a ", " ", "a\\b", "é", "e\u{301}", "\n", "~",
    ];
    for (size, name) in names.iter().enumerate() {
        init.fill(name, &vec![b'x'; size]);
    }
    for (size, name) in names.iter().enumerate() {
        assert_eq!(init.contents(name).len(), size, "{name:?}");
    }
}

#[test]
fn paths_lead_from_name_to_name() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    for folder in ["/a", "/a/b", "/a/b/c"] {
        init.make_folder(folder).unwrap();
    }
    let number = |path: &str| init.number_of(path);
    let [top, a, b, c] = ["/", "/a", "/a/b", "/a/b/c"].map(number);
    init.set_folder("/a/b").unwrap();
    let same = [
        ("/", top),
        ("//", top),
        ("/.", top),
        ("/..", top),
        ("/../..", top),
        ("../..", top),
        ("../../..", top),
        ("..", a),
        ("../", a),
        ("../../../a", a),
        ("/a/", a),
        ("//a//", a),
        ("/a/.", a),
        ("/a/b/..", a),
        (".", b),
        ("./", b),
        ("c/..", b),
        ("c/../../b", b),
        ("../b", b),
        ("c", c),
        ("./c", c),
        ("c//./", c),
        ("/a/b/../b/c/../c", c),
        ("/../a/./b//c/", c),
    ];
    for (path, expected) in same {
        assert_eq!(number(path), expected, "{path}");
    }
    let mut numbers = [top, a, b, c];
    numbers.sort_unstable();
    assert!(numbers.windows(2).all(|pair| pair[0] != pair[1]));
}

#[test]
fn every_folder_on_the_way_must_exist() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/file", b"x");
    init.make_folder("/folder").unwrap();
    init.fill("/folder/file", b"x");

    let missing = [
        "missing/x",
        "missing/..",
        "missing/.",
        "missing/../file",
        "folder/missing/x",
    ];
    for path in missing {
        all_fail(&init, path.as_bytes(), |_| Error::NotFound);
    }
    let files = [
        "file/x",
        "file/..",
        "file/.",
        "file/../folder",
        "folder/file/x",
        "file//x",
    ];
    for path in files {
        all_fail(&init, path.as_bytes(), |_| NOT_A_FOLDER);
    }
    // The first one on the way counts.
    all_fail(&init, b"missing/x/../../file/x", |_| Error::NotFound);
    all_fail(&init, b"file/missing/x", |_| NOT_A_FOLDER);
    all_fail(&init, b"folder/../file/missing/x", |_| NOT_A_FOLDER);

    // `a/../b` is `b` only if there is a folder `a`.
    assert_eq!(init.contents("folder/../file"), b"x");
    init.remove("/folder/file", FILE).unwrap();
    init.remove("/folder", FOLDER_KIND).unwrap();
    all_fail(&init, b"folder/../file", |_| Error::NotFound);
}

#[test]
fn in_two_paths_the_first_one_counts_first() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/file", b"");
    let both = |old: &str, new: &str| {
        let renamed = init.rename(old, new);
        assert_eq!(
            init.let_into(500, old, new, READ_ONLY).is_err(),
            renamed.is_err()
        );
        renamed
    };
    assert_eq!(both("", ""), Err(wrong(1)));
    assert_eq!(init.let_into(500, "", "", READ_ONLY), Err(wrong(2)));
    assert_eq!(both("a\0", "missing/x"), Err(wrong(1)));
    assert_eq!(both("missing/x", "file/x"), Err(Error::NotFound));
    assert_eq!(both("file/x", "missing/x"), Err(NOT_A_FOLDER));
    // The second path counts before it matters whether the first one leads to something.
    assert_eq!(init.rename("missing", ""), Err(wrong(2)));
    assert_eq!(init.rename("missing", "file/x"), Err(NOT_A_FOLDER));
    // The page leaves open whether a length that is wrong counts before a missing folder on
    // the way of the other path.
    assert!([Error::NotFound, wrong(2)].contains(&both("missing/x", "").unwrap_err()));
}

/// Makes folders in each other, with names of 252 bytes, and enters each. From the top on,
/// the last one has a path of `16 * 253 = 4,048` bytes.
fn go_deep(program: &Program<'_, '_>) {
    let name = "n".repeat(252);
    for _ in 0..16 {
        program.make_folder(&name).unwrap();
        program.set_folder(&name).unwrap();
    }
    assert_eq!(program.folder().unwrap(), format!("/{name}").repeat(16));
}

#[test]
fn a_path_from_the_top_can_have_4096_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/file", b"");
    go_deep(&init);
    let (fits, too_long) = ("m".repeat(47), "m".repeat(48));
    init.fill(&fits, b"deep");
    assert_eq!(init.contents(&fits), b"deep");
    // Of what is on the way, `.`, `..` and more than one `/` do not count.
    let way = format!("..//{}/./{fits}", "n".repeat(252));
    assert_eq!(init.contents(&way), b"deep");

    // That counts before it matters whether something is there.
    all_fail(&init, too_long.as_bytes(), |_| PATH_TOO_LONG);
    // But a folder that is missing on the way counts before.
    all_fail(&init, format!("missing/{too_long}").as_bytes(), |_| {
        Error::NotFound
    });
    all_fail(&init, format!("{fits}/{too_long}").as_bytes(), |_| {
        NOT_A_FOLDER
    });

    // It counts before the rights too.
    let deep = init.folder().unwrap();
    let mut reader = world.new_program(20, 1);
    assert_eq!(init.let_into(20, "/", ".", READ_ONLY), Ok(()));
    reader.open_buffer();
    assert_eq!(reader.folder(), Ok(deep));
    assert_eq!(reader.make_folder(&too_long), Err(PATH_TOO_LONG));
    assert_eq!(
        reader.open(&too_long, FOR_WRITING | MAKE),
        Err(PATH_TOO_LONG)
    );
    assert_eq!(reader.make_folder("other"), Err(Error::NotAllowed));
}

/// The length counts from the top of the tree, and not from the top folder of the program.
#[test]
fn a_top_folder_does_not_make_longer_paths_possible() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    go_deep(&init);
    let program = world.child(20, &init, (".", "."), READ_WRITE);
    assert_eq!(program.folder().unwrap(), "/");
    assert_eq!(program.make_folder(&"m".repeat(48)), Err(PATH_TOO_LONG));
    assert_eq!(program.make_folder(&"m".repeat(47)), Ok(()));
}

/// "A path must stay reachable", also for what is in a folder that gets a longer path.
#[test]
fn renaming_a_folder_makes_no_path_too_long() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.set_folder("/a").unwrap();
    // The deepest one has 4,050 bytes, and `/a` becomes up to 46 bytes longer.
    go_deep_from(&init, "/a");
    init.set_folder("/").unwrap();
    let too_long = "b".repeat(48);
    assert_eq!(init.rename("a", &too_long), Err(PATH_TOO_LONG));
    assert_eq!(init.look_up(&too_long), Err(Error::NotFound));
    let fits = "b".repeat(47);
    assert_eq!(init.rename("a", &fits), Ok(()));
    let name = "n".repeat(252);
    init.set_folder(&fits).unwrap();
    for _ in 0..16 {
        init.set_folder(&name).unwrap();
    }
    assert_eq!(init.folder().unwrap().len(), 4_096);
}

/// Does the same as [`go_deep`] in a folder.
fn go_deep_from(program: &Program<'_, '_>, start: &str) {
    let name = "n".repeat(252);
    for _ in 0..16 {
        program.make_folder(&name).unwrap();
        program.set_folder(&name).unwrap();
    }
    let expected = start.to_owned() + &format!("/{name}").repeat(16);
    assert_eq!(program.folder(), Ok(expected));
}

#[test]
fn a_slash_at_the_end_is_for_folders() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/file", b"");
    init.make_folder("/folder").unwrap();
    assert_eq!(init.look_up("folder/"), init.look_up("folder"));
    assert_eq!(init.look_up("file/"), Err(NOT_A_FOLDER));
    assert_eq!(init.names("folder/"), Ok(vec![]));
    assert_eq!(init.set_folder("folder/"), Ok(()));
    assert_eq!(init.set_folder("/file/"), Err(NOT_A_FOLDER));
    assert_eq!(init.make_folder("new/"), Ok(()));
    assert_eq!(init.remove("new/", FOLDER_KIND), Ok(()));
    assert_eq!(init.remove("/file/", FILE), Err(NOT_A_FOLDER));
    assert_eq!(init.remove("/file/", FOLDER_KIND), Err(NOT_A_FOLDER));
    assert_eq!(init.rename("/file/", "/other"), Err(NOT_A_FOLDER));
    assert_eq!(init.open("/file/", FOR_READING), Err(NOT_A_FOLDER));
    assert_eq!(init.open("/folder/", FOR_READING), Err(IS_A_FOLDER));
    // For `open`, that counts before it matters whether there is such a file.
    assert_eq!(init.open("/none/", FOR_READING), Err(NOT_A_FOLDER));
    assert_eq!(init.open("/none/", FOR_WRITING | MAKE), Err(NOT_A_FOLDER));
    assert_eq!(init.look_up("/none/"), Err(Error::NotFound));
}
