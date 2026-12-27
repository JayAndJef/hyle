//! Files behind links, written from `docs/spec/tools.md` and `docs/spec/files.md` alone: `edit`
//! replaces the file to which a link leads, and the link stays. So nothing else changes, and each
//! test looks at the whole tree.

use protocol::files::{EntryKind, MAX_LINKS, MAX_PATH};

use crate::world::{Step, World, keys};

fn nothing(_: &World) {}

/// Checks that the text was saved.
fn is_saved(world: &World) {
    let row = world.last_row();
    assert!(row.starts_with("Saved: "), "{row}");
}

/// Checks that it was not, and why does not matter.
fn is_not_saved(world: &World) {
    let row = world.last_row();
    assert!(row.starts_with("Not saved"), "{row}");
}

/// Checks that the editor asks something.
fn asks(world: &World) {
    let row = world.last_row();
    assert!(
        row.starts_with("Replace ") && row.ends_with("? y/n"),
        "{row}"
    );
}

/// Files, folders and links. Each file has its own path as its contents.
fn world() -> World {
    let world = World::new(60, 4);
    let files = world.files();
    for folder in ["d", "d/sub", "keep", "keep/sub", "/usr"] {
        files.make_folder(folder).unwrap();
    }
    for path in ["a", "b", "d/x", "keep/k", "keep/x", "/bin/ls", "/usr/f"] {
        world.write(path, path);
    }
    for (path, target) in [
        ("la", "a"),
        ("lla", "la"),
        ("lb", "/home/b"),
        ("ld", "d"),
        ("lsub", "keep/sub"),
        ("gone", "nothing"),
        ("far", "none/nothing"),
        ("me", "me"),
        ("c1", "c2"),
        ("c2", "c1"),
        ("ls", "/bin/ls"),
        ("new", "/bin/new"),
        ("f", "../usr/f"),
        ("slash", "a/"),
        ("d/up", ".."),
        ("d/file", "../b"),
        ("d/abs", "/home/b"),
        // Not `/home/keep/k`: `..` begins at the target of `lsub`.
        ("d/way", "../lsub/../k"),
    ] {
        files.make_link(target, path).unwrap();
    }
    world
}

type Tree = Vec<(String, String)>;

/// Returns the tree with other contents of one file, which can be new.
fn with(tree: &Tree, path: &str, contents: &str) -> Tree {
    let mut tree = tree.clone();
    let path = format!("/home/{path}");
    tree.retain(|(other, _)| *other != path);
    tree.push((path, contents.into()));
    tree.sort();
    tree
}

/// Runs the editor, which must end before it waits.
fn is_refused(world: &World, path: &str) {
    let before = world.tree();
    assert_eq!(world.run(&["edit", path], || panic!("it waits")), 1);
    assert!(world.rows().concat().contains("edit: "), "{path}");
    assert_eq!(world.tree(), before, "{path}");
}

#[test]
fn saving_replaces_the_target_and_the_link_stays() {
    for (path, file) in [
        ("la", "a"),
        ("lla", "a"),
        ("/home/lla", "a"),
        ("lb", "b"),
        ("ld/x", "d/x"),
        ("d/file", "b"),
        ("ld/file", "b"),
        ("d/abs", "b"),
        ("ld/abs", "b"),
        ("ld/up/d/file", "b"),
        ("d/way", "keep/k"),
        ("ld/way", "keep/k"),
        ("lsub/../x", "keep/x"),
    ] {
        let world = world();
        let before = world.tree();
        // Twice, because the editor has to know its own file again.
        let steps: &[Step<'_>] = &[("1^s", &is_saved), ("2^s", &is_saved), ("^q", &nothing)];
        world.edit(path, steps);
        assert_eq!(
            world.tree(),
            with(&before, file, &format!("12{file}")),
            "{path}"
        );
        world.give_memory_back();
    }
}

#[test]
fn a_link_to_nothing_is_an_empty_text_and_saving_makes_the_target() {
    let world = world();
    let before = world.tree();
    world.edit("gone", &[("^q", &nothing)]);
    assert_eq!(world.tree(), before);
    let steps: &[Step<'_>] = &[("1^s", &is_saved), ("2^s", &is_saved), ("^q", &nothing)];
    world.edit("gone", steps);
    assert_eq!(world.tree(), with(&before, "nothing", "12"));
    // Its folder does not exist.
    let before = world.tree();
    world.edit("far", &[("1^s", &is_not_saved), ("^qt", &nothing)]);
    assert_eq!(world.tree(), before);
}

#[test]
fn what_no_text_can_be_behind_is_not_opened() {
    let world = world();
    for path in [
        "ld", "d/up", "lsub", "me", "c1", "slash", "la/", "ld/", "la/x", "me/x",
    ] {
        is_refused(&world, path);
    }
}

#[test]
fn a_link_leads_into_no_folder_that_nobody_can_change() {
    for path in ["ls", "new", "f"] {
        let world = world();
        let before = world.tree();
        world.edit(path, &[("1^s", &is_not_saved), ("^qt", &nothing)]);
        assert_eq!(world.tree(), before, "{path}");
        world.give_memory_back();
    }
}

#[test]
fn another_name_can_be_a_link_too() {
    let world = world();
    let before = world.tree();
    let steps: &[Step<'_>] = &[
        // `b` is a file that the editor does not know.
        ("1^slb\n", &asks),
        ("n", &is_not_saved),
        ("^slb\ny", &is_saved),
        ("2^s", &is_saved),
        ("^q", &nothing),
    ];
    world.edit("", steps);
    let before = with(&before, "b", "12");
    assert_eq!(world.tree(), before);
    for name in ["ld", "me", "slash", "la/", "far", "ls"] {
        // It can ask before, but in the end it does not work.
        let name = format!("1^s{name}\ny^qt");
        let lines = [name.as_str(), "^qt"];
        let mut typed = lines.iter();
        world.run(&["edit"], || typed.next().map(|text| keys(text)));
        assert_eq!(world.tree(), before, "{name}");
    }
}

/// The page: `edit` asks before it replaces a file that it does not know.
#[test]
fn it_asks_if_the_link_leads_to_another_file_now() {
    let relink = |world: &World| {
        world.files().remove("la", EntryKind::File).unwrap();
        world.files().make_link("b", "la").unwrap();
    };
    let world = world();
    let steps: &[Step<'_>] = &[
        ("1", &relink),
        ("^s", &asks),
        ("n", &|world: &World| {
            assert_eq!(world.read("a").unwrap(), "a");
            assert_eq!(world.read("b").unwrap(), "b");
        }),
        ("^sy", &is_saved),
        ("^q", &nothing),
    ];
    world.edit("la", steps);
    assert_eq!(world.read("a").unwrap(), "a");
    assert_eq!(world.read("b").unwrap(), "1a");
    // Somebody else has changed the target.
    let world = self::world();
    let steps: &[Step<'_>] = &[
        ("1", &|world: &World| world.write("a", "theirs")),
        ("^s", &asks),
        ("n^qt", &nothing),
    ];
    world.edit("la", steps);
    assert_eq!(world.read("a").unwrap(), "theirs");
}

/// The new file lies beside the target, and not beside the link.
#[test]
fn what_lies_beside_the_target_is_replaced_only_after_a_question() {
    let world = world();
    world.write("b.new", "left");
    world.write("d/file.new", "other");
    let before = world.tree();
    let steps: &[Step<'_>] = &[("1^s", &asks), ("n", &is_not_saved), ("^qt", &nothing)];
    world.edit("d/file", steps);
    assert_eq!(world.tree(), before);
    world.edit(
        "d/file",
        &[("1^s", &asks), ("y", &is_saved), ("^q", &nothing)],
    );
    let mut expected = with(&before, "b", "1b");
    expected.retain(|(path, _)| path != "/home/b.new");
    assert_eq!(world.tree(), expected);
}

/// The leftover with `.new` can be a link. Then the user allows that the link is replaced, and has
/// said nothing about its target.
#[test]
fn a_leftover_that_is_a_link_leads_to_no_other_file() {
    for target in ["keep/k", "none", "keep", "a.new", "/bin/ls"] {
        let world = world();
        world.files().make_link(target, "a.new").unwrap();
        let before = world.tree();
        let steps: &[Step<'_>] = &[("1^s", &asks), ("n", &is_not_saved), ("^qt", &nothing)];
        world.edit("a", steps);
        assert_eq!(world.tree(), before, "{target}");
        world.edit("a", &[("1^s", &asks), ("y", &is_saved), ("^q", &nothing)]);
        // The text is in `a` itself, and the link is gone.
        let mut expected = with(&before, "a", "1a");
        expected.retain(|(path, _)| path != "/home/a.new@");
        assert_eq!(world.tree(), expected, "{target}");
        world.give_memory_back();
    }
}

/// The same, and after `y` somebody makes the link again, before any request.
#[test]
fn a_link_that_comes_back_leads_to_no_other_file() {
    let mut exchanged = 0;
    for after in 0..12 {
        let world = world();
        world.files().make_link("keep/k", "a.new").unwrap();
        let interrupt = |world: &World| {
            let files = world.files();
            world.files.interrupt(after, move || {
                // It can be the link, nothing, or the file with a part of the text.
                let _ = files.remove("/home/a.new", EntryKind::File);
                files.make_link("keep/k", "/home/a.new").unwrap();
            });
        };
        let mut typed = ["1^s", "y", "n^qt", "^qt"].iter();
        world.run(&["edit", "a"], || {
            let next = typed.next();
            if next == Some(&"y") {
                interrupt(&world);
            }
            next.map(|text| keys(text))
        });
        assert_eq!(world.read("keep/k").unwrap(), "keep/k", "{after}");
        let is_there = world.tree().iter().any(|(path, _)| path == "/home/a.new@");
        exchanged += usize::from(is_there);
        world.give_memory_back();
    }
    assert!(exchanged > 0);
}

#[test]
fn a_text_goes_through_40_links() {
    let world = World::new(60, 4);
    world.write("a", "a");
    for number in 1..=MAX_LINKS {
        let next = (number + 1).to_string();
        world.files().make_link(&next, &number.to_string()).unwrap();
    }
    let last = (MAX_LINKS + 1).to_string();
    world.files().make_link("a", &last).unwrap();
    // From `2` on, there are 40.
    world.edit("2", &[("1^s", &is_saved), ("^q", &nothing)]);
    assert_eq!(world.read("a").unwrap(), "1a");
    is_refused(&world, "1");
}

/// The server follows such a link.
#[test]
fn a_target_can_be_as_long_as_allowed() {
    for length in MAX_PATH - 8..=MAX_PATH {
        let world = World::new(60, 4);
        world.files().make_folder("d").unwrap();
        let name = if length % 2 == 0 { "ab" } else { "a" };
        let target = "./".repeat((length - name.len()) / 2) + name;
        assert_eq!(target.len(), length);
        for folder in ["", "d/"] {
            let (link, file) = (format!("{folder}l"), format!("{folder}{name}"));
            world.write(&file, "text");
            world.files().make_link(&target, &link).unwrap();
            world.edit(&link, &[("1^s", &is_saved), ("^q", &nothing)]);
            assert_eq!(world.read(&file).unwrap(), "1text", "{link}, {length}");
        }
        world.give_memory_back();
    }
}

/// The names of the link and of the target can have different lengths. Only beside the target,
/// `.new` needs room.
#[test]
fn only_the_name_of_the_target_needs_room() {
    let world = World::new(60, 4);
    let long = "n".repeat(249);
    world.write(&long, "text");
    world.files().make_link(&long, "l").unwrap();
    let before = world.tree();
    world.edit("l", &[("1^s", &is_not_saved), ("^qt", &nothing)]);
    assert_eq!(world.tree(), before);
}

/// With such a top folder, `/a` is another file for the editor than for everybody else.
#[test]
fn an_editor_that_sees_only_one_folder_stays_in_it() {
    let world = World::new(60, 4);
    let files = world.files();
    files.make_folder("work").unwrap();
    for (path, contents) in [("a", "outside"), ("work/a", "inside"), ("/a", "top")] {
        world.write(path, contents);
    }
    files.make_link("/a", "work/abs").unwrap();
    files.make_link("../../a", "work/up").unwrap();
    files.make_link("/home/a", "work/lost").unwrap();
    files.set_folder("work").unwrap();
    world.let_see_only("/home/work");
    let before = world.tree();
    for (number, path) in ["abs", "up"].into_iter().enumerate() {
        world.edit(path, &[("1^s", &is_saved), ("^q", &nothing)]);
        let text = "1".repeat(number + 1) + "inside";
        assert_eq!(world.tree(), with(&before, "work/a", &text), "{path}");
    }
    let before = world.tree();
    world.edit("lost", &[("1^s", &is_not_saved), ("^qt", &nothing)]);
    assert_eq!(world.tree(), before);
}

/// Somebody exchanges the file, or the new one beside it, for a link, before any request while
/// `edit` saves. The link leads to a file that nobody has named.
#[test]
fn saving_does_not_write_through_a_link_that_was_a_file_a_moment_ago() {
    for path in ["/home/a", "/home/a.new"] {
        let mut exchanged = 0;
        for after in 0..12 {
            let world = world();
            let steps: &[Step<'_>] = &[
                ("1", &|world: &World| {
                    let files = world.files();
                    world.files.interrupt(after, move || {
                        if files.rename(path, "/home/aside").is_ok() {
                            files.make_link("/home/keep/k", path).unwrap();
                        }
                    });
                }),
                // Nobody answers a question with `y` here.
                ("^s", &nothing),
                ("n^qt", &nothing),
            ];
            let mut typed = steps.iter();
            let mut last: Option<&Step<'_>> = None;
            world.run(&["edit", "a"], || {
                if let Some((_, look)) = last {
                    look(&world);
                }
                last = typed.next();
                last.map(|(text, _)| keys(text))
            });
            let has_moved = world.files().look_at("/home/aside", false).is_ok();
            exchanged += usize::from(has_moved);
            let there = world.read("keep/k").unwrap();
            assert_eq!(there, "keep/k", "{path} {after}");
            world.give_memory_back();
        }
        assert!(exchanged > 0, "{path}");
    }
}
