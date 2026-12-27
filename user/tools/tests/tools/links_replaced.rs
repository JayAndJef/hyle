//! A link takes the place of a file or of another link. The new one first gets a name such as
//! `.link-0.new` beside it, and then the right one. Nobody may ever see that name afterwards, and
//! nobody may lose a file that has it.

use protocol::files::{
    self, DISK_FAILED, ENTRIES, FOLDER, FULL, LOOK_AT, LOOK_UP, MAKE_FOLDER, MAKE_LINK, OPEN,
    READ_LINK, REMOVE, RENAME, SET_FOLDER,
};

use crate::world::World;

/// The start of the names that only a tool uses.
const NEW: &str = ".link-";

/// What a test compares: paths and contents.
type Tree = Vec<(String, String)>;

/// In `e` and in `/tmp`, a file and a link have the names of links in `d`.
fn world() -> World {
    let world = World::with(&[
        "d/a",
        "d/sub/b",
        "e/file",
        "e/sub/file",
        "keep/k",
        "/tmp/file",
    ]);
    for (path, target) in [
        ("d/file", "new"),
        ("d/link", "new"),
        ("d/sub/file", "new"),
        ("d/sub/link", "new"),
        ("e/link", "../keep/k"),
        ("e/sub/link", "../../keep"),
        ("/tmp/link", "/home/keep"),
    ] {
        world.link(path, target);
    }
    world
}

/// Returns what has this path. Links end with `@` in a tree, but not here.
fn get<'t>(tree: &'t Tree, path: &str) -> Option<&'t (String, String)> {
    tree.iter()
        .find(|(one, _)| one.trim_end_matches('@') == path)
}

/// Checks that nothing with [`NEW`] is there.
#[track_caller]
fn is_clean(tree: &Tree, what: &str) {
    let mut left = tree.iter().filter(|(path, _)| path.contains(NEW));
    assert_eq!(left.next(), None, "{what}");
}

#[test]
fn an_error_leaves_the_old_thing_or_the_new_one() {
    let requests = [
        ENTRIES,
        FOLDER,
        LOOK_AT,
        LOOK_UP,
        MAKE_FOLDER,
        MAKE_LINK,
        OPEN,
        READ_LINK,
        REMOVE,
        RENAME,
        SET_FOLDER,
    ];
    // For each line, what is replaced, and by what.
    let lines = [
        (
            "cp -r d/. e",
            "home/d/",
            "home/e/",
            &["file", "link", "sub/file", "sub/link"][..],
        ),
        (
            "mv d/file d/link /tmp",
            "home/d/",
            "tmp/",
            &["file", "link"],
        ),
        ("mv d/link /tmp/file", "home/d/link", "tmp/file", &[""]),
    ];
    for (line, from, to, names) in lines {
        for request in requests {
            for error in [FULL, DISK_FAILED] {
                for after in 0.. {
                    let world = world();
                    world.refuse(files::NUMBER.get(), request, after, error);
                    let before = world.tree("/");
                    let ran = world.run(line);
                    let was_refused = world.count(files::NUMBER.get(), request) > after;
                    let tree = world.tree("/");
                    let what = format!("{line}, {request} fails after {after}: {ran:?}");
                    is_clean(&tree, &what);
                    assert_eq!(
                        world.tree("/home/keep"),
                        [("k".into(), "keep/k".into())],
                        "{what}"
                    );
                    for name in names {
                        let (old, new) = (format!("{from}{name}"), format!("{to}{name}"));
                        let there = get(&tree, &new);
                        let is_old = there == get(&before, &new);
                        let is_new = there == Some(&(format!("{new}@"), "new".into()));
                        assert!(is_old || is_new, "{what}: {there:?}");
                        // `mv` removes the old link only if the new one is there.
                        assert!(is_new || get(&tree, &old) == get(&before, &old), "{what}");
                        assert!(ran.result == 1 || is_new, "{what}");
                    }
                    world.give_memory_back();
                    if !was_refused {
                        break;
                    }
                }
            }
        }
    }
}

/// The new link needs room for a moment, although it replaces something.
#[test]
fn a_full_disk_keeps_what_was_there() {
    for line in ["cp -r d/. e", "mv /tmp/l e/file", "mv /tmp/l e/link"] {
        let world = World::with_limit(20);
        for path in ["d/", "e/file", "keep/k"] {
            world.add(path);
        }
        for (path, target) in [
            ("d/file", "new"),
            ("d/link", "new"),
            ("/tmp/l", "new"),
            ("e/link", "../keep/k"),
        ] {
            world.link(path, target);
        }
        let mut count = 0;
        while world
            .files()
            .make_link("x", &format!("/home/full-{count}"))
            .is_ok()
        {
            count += 1;
        }
        assert!(count > 0);
        let before = world.tree("/");
        let ran = world.run(line);
        assert_eq!(world.tree("/"), before, "{line}: {ran:?}");
        assert_eq!(ran.result, 1, "{line}");
        assert!(
            ran.errors.contains("full") || ran.errors.contains("room"),
            "{ran:?}"
        );
        world.quietly("rm full-0");
        world.quietly(line);
        is_clean(&world.tree("/"), line);
    }
}

/// An empty folder would be the easiest to lose, because `rename` can replace it by a folder.
#[test]
fn a_folder_in_the_way_stays() {
    for folder in ["e/l/", "e/l/x"] {
        for line in ["cp -r d/. e", "mv /tmp/l e"] {
            let world = World::with(&["d/", folder]);
            world.link("d/l", "new");
            world.link("/tmp/l", "new");
            let before = world.tree("/");
            let ran = world.run(line);
            assert_eq!(world.tree("/"), before, "{line}: {ran:?}");
            assert_eq!(ran.result, 1, "{line}");
        }
    }
}

#[test]
fn a_stick_keeps_files_with_such_names() {
    let paths = [".link-0.new", "d/", "d/.LINK-0.NEW", "d/k", "old"];
    for line in ["mv l /usb/old", "mv l /usb/.link-0.new", "cp -r d /usb"] {
        let world = World::with_stick(&paths);
        world.add("d/");
        world.link("d/k", "new");
        world.link("l", "new");
        let before = world.tree("/");
        let ran = world.run(line);
        assert_eq!(ran.result, 1, "{line}: {ran:?}");
        assert_eq!(world.tree("/"), before, "{line}");
    }
}

/// They can belong to somebody, or be left from a tool that was ended. It does not matter what they
/// are.
#[test]
fn what_has_such_a_name_already_stays() {
    for line in ["cp -r d/. e", "mv /tmp/k e", "mv /tmp/k e/k"] {
        let world = World::with(&[
            "d/",
            "e/k",
            "e/.link-0.new",
            "e/.link-1.new/",
            "e/.link-2.new/x",
            "e/.link-5.new",
            "keep/k",
        ]);
        world.link("e/.link-3.new", "../keep/k");
        world.link("e/.link-4.new", "nothing");
        world.link("d/k", "new");
        world.link("/tmp/k", "new");
        let mut expected = world.tree("/home/e");
        expected.retain(|(path, _)| path != "k");
        expected.push(("k@".into(), "new".into()));
        expected.sort();
        world.quietly(line);
        assert_eq!(world.tree("/home/e"), expected, "{line}");
        assert_eq!(world.tree("/home/keep"), [("k".into(), "keep/k".into())]);
    }
}

/// Then it is the name of the copy, and only what has the same name is replaced.
#[test]
fn a_link_can_have_such_a_name_itself() {
    let world = World::with(&["d/", "e/.link-0.new", "e/.link-1.new", "e/k"]);
    world.link("d/.link-0.new", "zero");
    world.link("d/!", "first");
    world.link("d/k", "k");
    world.link("e/!", "old");
    world.link("/tmp/.link-1.new", "one");
    world.quietly("cp -r d/. e");
    world.quietly("mv /tmp/.link-1.new e");
    let expected = [
        ("!@", "first"),
        (".link-0.new@", "zero"),
        (".link-1.new@", "one"),
        ("k@", "k"),
    ];
    let expected = expected.map(|(path, text)| (path.to_owned(), text.to_owned()));
    assert_eq!(world.tree("/home/e"), expected);
}

#[test]
fn without_a_free_name_nothing_is_replaced() {
    let world = World::with(&["d/", "e/k"]);
    world.link("d/k", "new");
    for number in 0..1_000 {
        world.write(&format!("e/{NEW}{number}.new"), b"");
    }
    let before = world.tree("/");
    let ran = world.run("cp -r d/. e");
    let after = world.tree("/");
    // How many names a tool tries is open.
    assert!(
        ran.result == 1 && after == before || ran.result == 0,
        "{ran:?}"
    );
    let files = |tree: &Tree| tree.iter().filter(|(path, _)| path.contains(NEW)).count();
    assert_eq!(files(&after), 1_000);
}
