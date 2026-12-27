//! Opening and saving, with the real file server.

use protocol::Error;
use protocol::files::{
    DISK_FAILED, EntryKind, FULL, LOOK_UP, MAX_FROM_TOP, OPEN, READ_LINK, REMOVE, RENAME, TOO_FAR,
};
use protocol::streams::{CLOSE, WRITE};

use crate::world::{FILES, STREAMS, Step, World};

fn nothing(_: &World) {}

/// Makes a look at the last row, which is exactly this.
fn says(row: &'static str) -> impl Fn(&World) {
    move |world| assert_eq!(world.last_row(), row)
}

#[test]
fn saving_goes_through_a_new_file() {
    let world = World::new(60, 4);
    world.write("a", "old");
    world.edit(
        "a",
        &[
            ("x", &|world: &World| world.files.forget()),
            ("^s", &|world: &World| {
                assert_eq!(world.last_row(), "Saved: a");
                assert_eq!(world.read("a").unwrap(), "xold");
                let label = |protocol: u16, operation: u16| {
                    u64::from(protocol) << 16 | u64::from(operation)
                };
                let requests = [
                    // Whether `a` is a link.
                    label(FILES, READ_LINK),
                    label(FILES, LOOK_UP),
                    label(FILES, OPEN),
                    label(STREAMS, WRITE),
                    label(STREAMS, CLOSE),
                    label(FILES, LOOK_UP),
                    label(FILES, RENAME),
                ];
                assert_eq!(*world.files.labels.borrow(), requests);
            }),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.names(), ["a"]);
}

#[test]
fn a_file_that_does_not_exist() {
    let world = World::new(60, 4);
    // Without a change, there is no reason to make it.
    world.edit("a", &[("^q", &nothing)]);
    assert_eq!(world.names(), [""; 0]);
    // But who wants an empty file gets it.
    world.edit("a", &[("^s", &says("Saved: a")), ("^q", &nothing)]);
    assert_eq!(world.read("a").unwrap(), "");

    // Somebody else makes the same file meanwhile.
    world.edit(
        "b",
        &[
            ("mine", &|world: &World| world.write("b", "theirs")),
            ("^s", &says("Replace b, which exists? y/n")),
            // Other keys leave the question open.
            ("x\n<up>^s", &says("Replace b, which exists? y/n")),
            ("n", &says("Not saved")),
            ("^s<esc>", &says("Not saved")),
            ("^s^c", &|world: &World| {
                assert_eq!(world.last_row(), "Not saved");
                assert_eq!(world.read("b").unwrap(), "theirs");
            }),
            ("^sY", &says("Saved: b")),
            // From then on, it is the file of this editor.
            ("!^s", &says("Saved: b")),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.read("b").unwrap(), "mine!");
}

#[test]
fn a_leftover_file_is_replaced_only_after_a_question() {
    let world = World::new(60, 4);
    world.write("a", "old");
    world.write("a.new", "left");
    world.edit(
        "a",
        &[
            ("x^s", &says("Replace a.new, which exists? y/n")),
            ("n", &|world: &World| {
                assert_eq!(world.last_row(), "Not saved");
                assert_eq!(world.read("a").unwrap(), "old");
                assert_eq!(world.read("a.new").unwrap(), "left");
            }),
            // Saving at the end goes on after the question.
            ("^qs", &says("Replace a.new, which exists? y/n")),
            ("y", &nothing),
        ],
    );
    assert_eq!(world.read("a").unwrap(), "xold");
    assert_eq!(world.names(), ["a"]);

    // Both questions, one after the other.
    world.write("b", "old");
    world.write("b.new", "left, and longer than the new text");
    world.edit(
        "",
        &[
            ("new^sb\n", &says("Replace b, which exists? y/n")),
            ("y", &says("Replace b.new, which exists? y/n")),
            ("y", &says("Saved: b")),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.read("b").unwrap(), "new");

    world.files().make_folder("a.new").unwrap();
    world.edit(
        "a",
        &[
            (
                "^s",
                &says("Not saved: there is a folder with .new behind its name"),
            ),
            ("^q", &nothing),
        ],
    );
}

#[test]
fn asking_for_a_name() {
    let world = World::new(60, 4);
    world.files().make_folder("folder").unwrap();
    world.edit(
        "",
        &[
            ("text^s", &says("Name of the file:")),
            // Without a name, Enter does nothing, and a Tab is no part of one.
            ("\n\t<up>", &says("Name of the file:")),
            ("folder\n", &says("Not saved: is a folder")),
            (
                "^sfolder/\n",
                &says("Not saved: this is the name of a folder"),
            ),
            (
                "^sfolder/..\n",
                &says("Not saved: this is the name of a folder"),
            ),
            // After a failure, there is still no name.
            ("^snone/x\n", &says("Not saved: its folder does not exist")),
            ("^sa:b\n", &says("Not saved: no valid path")),
            ("^sab<back>\n", &says("Saved: a")),
            ("!^s", &says("Saved: a")),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.read("a").unwrap(), "text!");
    assert_eq!(world.names(), ["a", "folder"]);

    // The end of a long name stays visible, and there is a limit.
    let typed = format!("x^s{}end", "a".repeat(100));
    let more = "b".repeat(2_000) + "\n";
    world.edit(
        "",
        &[
            (&typed, &|world: &World| {
                assert!(world.last_row().ends_with("aend"));
                assert_eq!(world.cursor(), (3, 59));
            }),
            (&more, &says("Not saved: the name has more than 248 bytes")),
            ("^qt", &nothing),
        ],
    );
}

#[test]
fn names_of_every_length() {
    let world = World::new(60, 4);
    let name = "n".repeat(248);
    world.edit(&name, &[("x^s^q", &nothing)]);
    assert_eq!(world.read(&name).unwrap(), "x");
    // It can be opened, but there is no room for `.new`.
    let name = "n".repeat(249);
    world.write(&name, "old");
    world.edit(
        &name,
        &[
            ("x^s", &says("Not saved: the name has more than 248 bytes")),
            ("^qt", &nothing),
        ],
    );
    assert_eq!(world.read(&name).unwrap(), "old");
}

#[test]
fn folders_deeper_than_a_request_can_say() {
    let world = World::new(60, 4);
    let files = world.files();
    let depth = (MAX_FROM_TOP - "/home/name.new".len()) / 5;
    for _ in 0..depth {
        files.make_folder("deep").unwrap();
        files.set_folder("deep").unwrap();
    }
    world.write("name", "old");
    files.set_folder("/home").unwrap();
    let whole = "deep/".repeat(depth) + "name";
    world.edit(&whole, &[("x^s", &nothing), ("y^s^q", &nothing)]);
    for _ in 0..depth {
        files.set_folder("deep").unwrap();
    }
    assert_eq!(world.names(), ["deep"]);
    assert_eq!(world.read("name").unwrap(), "xyold");
    assert_eq!(world.read("name.new"), None);

    // Lengths around the limit of a request, each with a name of its own.
    files.set_folder("/home").unwrap();
    for length in 1_015..=1_030 {
        let name = format!("{length}").repeat(1 + length % 5);
        let folders = "./".repeat((length - name.len()) / 2);
        let path = format!("{folders}{name}");
        world.edit(&path, &[("x^s^q", &nothing)]);
        assert_eq!(world.read(&name).unwrap(), "x");
    }
}

/// Runs the editor, which must end before it waits. Returns the message.
fn fails(world: &World, path: &str) -> String {
    world.print("\x1b[H\x1b[2J");
    assert_eq!(world.run(&["edit", path], || panic!("it waits")), 1);
    world.rows().concat()
}

#[test]
fn what_cannot_be_opened_stays_as_it_is() {
    let world = World::new(80, 4);
    world.files().make_folder("folder").unwrap();
    world.write("a", "");
    for (path, message) in [
        ("folder", "edit: folder: is a folder"),
        ("/", "edit: /: is a folder"),
        ("a/", "edit: a/: not a folder"),
        ("a/b", "edit: a/b: not a folder"),
    ] {
        assert_eq!(fails(&world, path), message);
    }
    // Wrong at the start, at the end, and around the border between two requests.
    let whole = "a".repeat(1 << 16);
    for wrong in [
        b"\xff".to_vec(),
        b"abc\xc3".to_vec(),
        b"\xed\xa0\x80".to_vec(),
        [whole.as_bytes(), b"\x80"].concat(),
        [&whole.as_bytes()[1..], b"\xe6\xbc"].concat(),
        [&whole.as_bytes()[1..], b"\xe6a"].concat(),
    ] {
        world.write("wrong", &wrong);
        assert_eq!(fails(&world, "wrong"), "edit: wrong: not a text in UTF-8");
        assert_eq!(world.files().read_all("wrong").unwrap(), wrong);
    }
    // A character in two requests is right.
    for before in (1 << 16) - 3..=1 << 16 {
        let text = "a".repeat(before) + "漢é";
        world.write("right", &text);
        world.edit("right", &[("x^s^q", &nothing)]);
        assert_eq!(world.read("right").unwrap(), format!("x{text}"));
    }
    // The server refuses to open or to read.
    for after in 0..3 {
        world.files.refuse(after + 1, 1, DISK_FAILED);
        assert_eq!(
            fails(&world, "right"),
            "edit: right: the disk does not work"
        );
        assert!(world.files.stop_refusing());
    }
}

#[test]
fn without_rights_the_text_stays() {
    let world = World::new(60, 4);
    world.write("a", "old");
    world.forbid_changes();
    world.edit(
        "a",
        &[
            ("x^s", &says("Not saved: not allowed")),
            ("<up>", &|world: &World| assert_eq!(world.rows()[0], "xold")),
            ("^qs", &says("Not saved: not allowed")),
            ("^qt", &nothing),
        ],
    );
    assert_eq!(world.read("a").unwrap(), "old");
}

/// Every request while saving fails once, with and without the ones after it.
#[test]
fn a_failure_at_any_request_leaves_the_old_file() {
    let text = "a line\n".repeat(30_000);
    // Looking, asking where a link leads, opening, writing four times, closing, looking and giving
    // the new name.
    let requests = 1 + 1 + 1 + 4 + 1 + 1 + 1;
    // So many come before the new file is there.
    let before = 3;
    for error in [DISK_FAILED, FULL, Error::Gone, Error::LimitReached, TOO_FAR] {
        for after in 0..requests {
            for count in [1, usize::MAX] {
                let world = World::new(60, 4);
                world.write("a", &text);
                let look = |world: &World| {
                    assert_eq!(world.files.stop_refusing(), count == 1);
                    assert!(world.last_row().starts_with("Not saved: "));
                    assert_eq!(world.read("a").unwrap(), text);
                    assert_eq!(world.rows()[0], "xa line");
                    // Only if nothing works any more, a part of the new file is left.
                    let is_left = count > 1 && after >= before;
                    assert_eq!(world.names().contains(&"a.new".into()), is_left);
                    if count == 1 && after >= before {
                        assert_eq!(world.files.count(FILES, REMOVE), 1);
                    }
                };
                let steps: &[Step<'_>] = &[
                    ("x", &|world: &World| {
                        world.files.refuse(after, count, error)
                    }),
                    ("^s", &look),
                    // It still counts as changed.
                    ("^q", &|world: &World| {
                        assert!(world.last_row().starts_with("Changed."));
                    }),
                    ("s", &|world: &World| {
                        assert_eq!(world.last_row(), "Replace a.new, which exists? y/n");
                    }),
                    ("y", &nothing),
                ];
                let is_left = count > 1 && after >= before;
                world.edit("a", &steps[..if is_left { 5 } else { 4 }]);
                assert_eq!(world.read("a").unwrap(), format!("x{text}"));
                assert_eq!(world.names(), ["a"]);
            }
        }
    }
    // One more request would be too many.
    let world = World::new(60, 4);
    world.write("a", &text);
    world.edit(
        "a",
        &[
            ("x", &|world: &World| world.files.refuse(requests, 1, FULL)),
            ("^s", &|world: &World| {
                assert_eq!(world.last_row(), "Saved: a");
                assert!(!world.files.stop_refusing());
            }),
            ("^q", &nothing),
        ],
    );
}

#[test]
fn a_file_that_somebody_else_has_changed() {
    let world = World::new(60, 4);
    let theirs = |text: &'static str| move |world: &World| world.write("a", text);
    world.write("a", "old");
    world.edit(
        "a",
        &[
            ("x", &theirs("theirs")),
            ("^s", &says("Replace a, which has changed? y/n")),
            ("n", &|world: &World| {
                assert_eq!(world.last_row(), "Not saved");
                assert_eq!(world.read("a").unwrap(), "theirs");
            }),
            // The question comes again, also at the end.
            ("^qs", &says("Replace a, which has changed? y/n")),
            ("<esc>^s", &says("Replace a, which has changed? y/n")),
            ("y", &says("Saved: a")),
            // The file is known again, until somebody else saves with another editor.
            ("y^s", &says("Saved: a")),
            ("z", &|world: &World| {
                world.write("other", "new");
                world.files().rename("other", "a").unwrap();
            }),
            ("^s", &says("Replace a, which has changed? y/n")),
            ("n", &|world: &World| {
                world.files().remove("a", EntryKind::File).unwrap();
            }),
            // Nothing gets lost here.
            ("^s", &says("Saved: a")),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.read("a").unwrap(), "xyzold");
    assert_eq!(world.names(), ["a"]);
}

#[test]
fn another_name() {
    let world = World::new(60, 4);
    world.write("a", "old");
    world.write("c", "other");
    world.edit(
        "none/a",
        &[
            ("text^s", &says("Not saved: its folder does not exist")),
            // The old name is there already, and can be changed.
            ("^n", &says("Name of the file: none/a")),
            ("<esc>", &says("Not saved")),
            (
                "^n<back><back><back><back><back><back>b\n",
                &says("Saved: b"),
            ),
            ("!^s", &says("Saved: b")),
            // The same name again is the same file.
            ("^n\n", &says("Saved: b")),
            ("^n<back>c\n", &says("Replace c, which exists? y/n")),
            ("n", &says("Not saved")),
            // Then the old name stays.
            ("?^s", &says("Saved: b")),
            ("^n<back>c\ny", &says("Saved: c")),
            // The old one is another file from now on.
            ("^n<back>b\n", &says("Replace b, which exists? y/n")),
            ("n^q", &nothing),
        ],
    );
    assert_eq!(world.read("b").unwrap(), "text!?");
    assert_eq!(world.read("c").unwrap(), "text!?");
    assert_eq!(world.read("a").unwrap(), "old");

    // With such a path, the program has changed its folder.
    let long = "./".repeat(520) + "a";
    world.edit(
        &long,
        &[
            ("^n", &says("The path is too long for another name")),
            ("^q", &nothing),
        ],
    );
}

/// The look at a file that nobody has opened can fail too.
#[test]
fn a_failure_while_looking_for_an_unknown_file() {
    let world = World::new(60, 4);
    world.edit(
        "a",
        &[
            ("x", &|world: &World| world.files.refuse(0, 1, DISK_FAILED)),
            ("^s", &says("Not saved: the disk does not work")),
            ("^s", &says("Saved: a")),
            ("^q", &nothing),
        ],
    );
}

#[test]
fn a_full_server_leaves_the_old_file() {
    // Folders and the old file need 13 Pages, so the new one does not fit.
    let world = World::with_limit(60, 4, 20);
    let text = "a".repeat(40_000);
    world.write("a", &text);
    world.edit(
        "a",
        &[
            ("x^s", &|world: &World| {
                assert_eq!(world.last_row(), "Not saved: no room is left");
                assert_eq!(world.read("a").unwrap(), text);
                assert_eq!(world.names(), ["a"]);
                // Somebody makes room by removing the old file, and gets the new one.
                world.files().remove("a", EntryKind::File).unwrap();
            }),
            ("^s", &says("Saved: a")),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.read("a").unwrap(), format!("x{text}"));
}

#[test]
fn the_largest_file() {
    let says_nothing = |world: &World| assert!(world.last_row().starts_with("a (changed)"));
    let world = World::new(80, 25);
    let line = "0123456789abcde\n";
    let text = line.repeat((1 << 24) / line.len());
    world.write("a", &text);
    world.edit(
        "a",
        &[
            ("x", &says("A text can have at most 16 MiB")),
            // The same for a letter that goes on with a word.
            ("<^end><back><back>xy", &says_nothing),
            ("z", &says("A text can have at most 16 MiB")),
            ("<back><back>e\n^s", &says("Saved: a")),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.read("a").unwrap(), text);
    // 256 for the file, and not one for each piece of the text.
    assert_eq!(world.files.count(STREAMS, WRITE), 256);
    world.write("b", text + "x");
    assert_eq!(fails(&world, "b"), "edit: b: larger than 16 MiB");
}
