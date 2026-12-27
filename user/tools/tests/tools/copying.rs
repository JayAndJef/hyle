//! `cp`: what it says, and what happens to the data after an error. `linux.rs` has the rest.

use protocol::files::{self, FULL};
use protocol::{Error, streams};

use crate::world::{World, ran};

/// Bytes that show if a piece is lost, comes twice or is in the wrong place.
fn many(count: usize) -> Vec<u8> {
    (0..count)
        .map(|number| (number % 65_521 % 251) as u8)
        .collect()
}

#[test]
fn it_says_what_it_refuses() {
    let world = World::with(&["a", "b", "d/x", "e/", "f/a/", "g/d"]);
    let before = world.tree("/home");
    for (line, message) in [
        ("cp", "cp: it needs a source and a target"),
        ("cp a", "cp: it needs a source and a target"),
        ("cp -r", "cp: it needs a source and a target"),
        ("cp -x a c", "cp: -x: there is no such option"),
        ("cp -rx a c", "cp: -x: there is no such option"),
        (
            "cp a c --recursive",
            "cp: --recursive: there is no such option",
        ),
        ("cp a a", "cp: a: is the same as a"),
        ("cp a d/../a", "cp: a: is the same as d/../a"),
        ("cp a /home/a", "cp: a: is the same as /home/a"),
        ("cp d c", "cp: d: is a folder, which needs -r"),
        ("cp -r d d/c", "cp: d: cannot be copied into itself, to d/c"),
        ("cp -r d d", "cp: d: cannot be copied into itself, to d/d"),
        ("cp -r d/x d", "cp: d/x: is the same as d/x"),
        ("cp -r / d", "cp: /: cannot be copied into itself, to d"),
        ("cp a f", "cp: f/a: is a folder, and no file can replace it"),
        (
            "cp -r d g",
            "cp: g/d: is a file, and no folder can replace it",
        ),
        (
            "cp -r d a",
            "cp: a: is a file, and no folder can replace it",
        ),
        ("cp none c", "cp: none: not found"),
        ("cp '' c", "cp: : not found"),
        ("cp a b c", "cp: c: not found"),
        ("cp a d b", "cp: b: not a folder"),
        ("cp a none/c", "cp: none/c: not found"),
        ("cp -r d none/c", "cp: none/c: not found"),
        ("cp a b/c", "cp: b/c: not a folder"),
        ("cp a c/", "cp: c/: not a folder"),
        ("cp a /bin/a", "cp: /bin/a: not allowed"),
        ("cp -r d /bin", "cp: /bin/d: not allowed"),
    ] {
        world.fails(line, message);
        assert_eq!(world.tree("/home"), before, "{line}");
    }
}

#[test]
fn the_example_of_the_page_works() {
    let world = World::new();
    world.write("/bin/ls", b"a program");
    world.quietly("mkdir -p a/b");
    world.quietly("cp /bin/ls a/b");
    assert_eq!(world.read("a/b/ls"), b"a program");
    world.quietly("mv a/b/ls a/list");
    world.quietly("rm -r a/b");
    assert_eq!(world.run("ls a"), ran(0, "list\n", ""));
    world.fails("rm a", "rm: a: is a folder, which needs -r");
}

#[test]
fn a_file_of_any_size_arrives_whole_and_in_large_pieces() {
    for size in [
        0,
        1,
        4_096,
        65_537,
        262_143,
        262_144,
        262_145,
        1 << 20,
        3_000_001,
    ] {
        let world = World::new();
        let contents = many(size);
        world.write("a", &contents);
        world.quietly("cp a b");
        assert!(world.read("b") == contents, "{size}");
        assert!(world.read("a") == contents, "{size}");
        let pieces = size.div_ceil(1 << 18);
        let protocol = streams::NUMBER.get();
        assert_eq!(world.count(protocol, streams::WRITE), pieces);
        assert_eq!(world.count(protocol, streams::READ), pieces + 1);
    }
}

#[test]
fn a_shorter_file_leaves_nothing_of_the_longer_one() {
    let world = World::new();
    world.write("long", &many(10_000));
    world.write("short", b"short");
    world.quietly("cp short long");
    assert_eq!(world.read("long"), b"short");
}

#[test]
fn without_room_it_says_so_and_goes_on() {
    // The three folders at the top take 3 Pages, `big` takes 9, `small` 2 and `e` 1.
    let world = World::with_limit(20);
    world.write("big", &many(32_768));
    world.write("small", b"small");
    world.add("e/");
    let ran = world.run("cp big small e");
    let message = "cp: e/big: no room is left\ncp: e/small: no room is left\n";
    assert_eq!(ran, self::ran(1, "", message));
    // As on Linux, the part that has fitted stays.
    assert!(many(32_768).starts_with(&world.read("e/big")));
    assert!(world.read("big") == many(32_768));
}

#[test]
fn an_error_in_the_middle_counts_and_the_next_file_is_copied() {
    for (operation, path) in [(streams::READ, "a"), (streams::WRITE, "e/a")] {
        let world = World::with(&["b", "e/"]);
        world.write("a", &many(800_000));
        world.refuse(streams::NUMBER.get(), operation, 2, Error::OutOfMemory);
        let ran = world.run("cp a b e");
        let message = format!("cp: {path}: no RAM is left\n");
        assert_eq!(ran, self::ran(1, "", &message));
        assert!(world.read("e/a") == many(800_000)[..524_288]);
        assert_eq!(world.read("e/b"), b"b");
    }
}

#[test]
fn a_file_that_cannot_be_closed_counts_too() {
    // The target is closed first.
    for (after, path) in [(0, "b"), (1, "a")] {
        let world = World::with(&["a"]);
        world.refuse(
            streams::NUMBER.get(),
            streams::CLOSE,
            after,
            Error::OutOfMemory,
        );
        world.fails("cp a b", &format!("cp: {path}: no RAM is left"));
    }
}

#[test]
fn an_error_in_a_folder_counts_and_the_rest_is_copied() {
    let world = World::with(&["d/a", "d/b", "d/c/x", "d/z"]);
    let number = files::NUMBER.get();
    // The second file cannot be opened: each one takes two requests.
    world.refuse(number, files::OPEN, 2, FULL);
    world.fails("cp -r d e", "cp: d/b: no room is left");
    assert_eq!(
        world.paths(),
        "d/ d/a d/b d/c/ d/c/x d/z e/ e/a e/c/ e/c/x e/z"
    );

    // Nobody knows what is in `d/c`.
    world.refuse(number, files::LIST, 1, Error::NotAllowed);
    world.fails("cp -r d f", "cp: d/c: not allowed");
    assert_eq!(world.tree("f").len(), 3);

    world.refuse(number, files::MAKE_FOLDER, 1, FULL);
    world.fails("cp -r d g", "cp: g/c: no room is left");
    assert_eq!(world.tree("g").len(), 3);
}

#[test]
fn kinds_that_do_not_fit_together_stop_only_themselves() {
    let world = World::with(&["d/a", "d/b/x", "d/c", "d/e/y", "to/d/a/", "to/d/b"]);
    let ran = world.run("cp -r d to");
    let message = "cp: to/d/a: is a folder, and no file can replace it\n\
        cp: to/d/b: is a file, and no folder can replace it\n";
    assert_eq!(ran, self::ran(1, "", message));
    assert_eq!(world.read("to/d/b"), b"to/d/b");
    assert_eq!(world.read("to/d/c"), b"d/c");
    assert_eq!(world.read("to/d/e/y"), b"d/e/y");
}

#[test]
fn two_files_with_one_name_do_not_replace_each_other() {
    let world = World::with(&["p/f", "q/f", "e/"]);
    let message = "cp: q/f: would replace e/f, which is a copy made just now";
    world.fails("cp p/f q/f e", message);
    assert_eq!(world.read("e/f"), b"p/f");
    // One file twice does no harm, but may be a mistake.
    let ran = world.run("cp p/f p/f e");
    assert_eq!(ran, self::ran(0, "", "cp: p/f: is named more than once\n"));
}

#[test]
fn a_folder_and_its_contents_can_go_to_one_place() {
    // The GNU tool refuses this, because its search for links is misled.
    let world = World::with(&["d/x", "e/"]);
    world.quietly("cp -r d d/. e");
    assert_eq!(world.paths(), "d/ d/x e/ e/d/ e/d/x e/x");
}

#[test]
fn many_files_need_no_more_streams_than_two() {
    let world = World::with(&["e/"]);
    let names: Vec<_> = (0..70).map(|number| format!("file-{number}")).collect();
    for name in &names {
        world.add(name);
    }
    world.quietly(&format!("cp {} e", names.join(" ")));
    world.quietly("cp -r e f");
    assert_eq!(world.tree("f").len(), 70);
    assert_eq!(world.tree("e"), world.tree("f"));
}

#[test]
fn who_may_only_read_cannot_copy() {
    let world = World::with(&["a", "b", "d/x"]);
    world.forbid_changes();
    world.fails("cp a c", "cp: c: not allowed");
    world.fails("cp a b", "cp: b: not allowed");
    world.fails("cp -r d c", "cp: c: not allowed");
    world.fails("mv a c", "mv: a: cannot become c: not allowed");
    world.fails("rm a", "rm: a: not allowed");
    world.fails("rm -rf d", "rm: d/x: not allowed");
    world.fails("mkdir c", "mkdir: c: not allowed");
    // This one exists.
    world.quietly("mkdir -p d");
    assert_eq!(world.paths(), "a b d/ d/x");
}
