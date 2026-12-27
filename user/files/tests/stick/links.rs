//! Links that lead to a stick from elsewhere. On a stick itself, there are none.

use protocol::Error;
use protocol::files::{IS_A_FOLDER, NOT_A_FOLDER, OTHER_PLACE, TOO_MANY_LINKS};

use crate::tree::Tree;
use crate::world::{
    ENTRIES, LIST, LOOK_AT, LOOK_UP, MAKE_FOLDER, OPEN, Program, REMOVE, RENAME, SET_FOLDER,
    SPACE_AT, Waiting, World,
};

/// Two folders with the same names in them, and different files.
fn twins() -> Tree {
    Tree::default()
        .file("Readme", b"read me")
        .folder("One")
        .file("One/file", b"1")
        .folder("One/inner")
        .folder("Two")
        .file("Two/file", b"22")
        .folder("Two/inner")
}

/// "Up to there, it does so as everywhere, through links too."
#[test]
fn links_from_every_place_lead_to_the_stick() {
    let world = World::with(twins());
    let init = world.init();
    init.fill("/home/x", b"at home");
    init.make_link("/usb/ONE", "/home/one");
    init.make_link("../usb/readme", "/tmp/readme");
    init.make_link("/home/../usb/one/file", "/bin/file");
    init.make_link("/tmp/readme", "/home/chain");
    init.make_link("/usb", "/home/stick");
    for (path, expected) in [
        ("/home/one/file", &b"1"[..]),
        ("/home/one/FILE", b"1"),
        ("/tmp/readme", b"read me"),
        ("/bin/file", b"1"),
        ("/home/chain", b"read me"),
        ("/home/stick/two/file", b"22"),
        // "`..` after a link leads to the folder above the target, and not above the link."
        ("/home/one/../two/file", b"22"),
        // From `/usb` on, the rest is text.
        ("/home/one/none/../file", b"1"),
        ("/home/chain/../two/file", b"22"),
        // "If the rest leads out of `/usb` again, the path goes on from there."
        ("/home/one/../../home/x", b"at home"),
        ("/home/one/none/../../../home/one/file", b"1"),
        ("/usb/none/../../home/one/file", b"1"),
        ("/usb/../tmp/readme", b"read me"),
    ] {
        assert_eq!(init.contents(path).unwrap(), expected, "{path}");
    }
    assert_eq!(init.names("/home/one").unwrap(), ["file", "inner"]);
    assert_eq!(init.names("/home/one/").unwrap(), ["file", "inner"]);
    // "`set_folder` and `admit_to` follow all links first, and remember where they lead."
    init.set_folder("/home/one/inner").unwrap();
    assert_eq!(init.folder().unwrap(), "/usb/One/inner");
    let child = world.child(2, &init, "/home/one", "/home/one/inner", 3);
    assert_eq!(child.folder().unwrap(), "/inner");
    assert_eq!(child.contents("/file").unwrap(), b"1");
    assert_eq!(child.look_up("/../Readme"), Err(Error::NotFound));

    init.make_folder("/home/one/new").unwrap();
    init.rename("/home/one/new", "/home/stick/newer").unwrap();
    assert_eq!(
        init.names("/usb").unwrap(),
        ["One", "Readme", "Two", "newer"]
    );
    init.remove("/home/stick/newer", 2).unwrap();
    assert!(world.stick.get().tree().nodes == twins().nodes);
}

/// "If the path ends with a link that leads to nothing, the file is made at its target."
#[test]
fn a_file_is_made_where_the_link_leads() {
    let world = World::with(twins());
    let init = world.init();
    init.make_link("/usb/one/New", "/home/link");
    assert_eq!(init.open("/home/link", 1), Err(Error::NotFound));
    init.fill("/home/link", b"new");
    assert_eq!(init.contents("/usb/One/new").unwrap(), b"new");
    // With 32, "a link at the end is not followed, and counts as something that exists".
    init.make_link("/usb/one/newer", "/home/other");
    let jobs = world.stick.get().jobs().len();
    let opened = init.open("/home/other", 2 | 8 | 32);
    assert_eq!(opened, Err(Error::AlreadyExists));
    assert_eq!(init.open("/home/other", 1 | 64), Err(TOO_MANY_LINKS));
    assert_eq!(world.stick.get().jobs().len(), jobs);
    // `/` at the end of a target is as good as one at the end of the path.
    init.make_link("/usb/one/", "/home/folder");
    init.make_link("/usb/readme/", "/home/wrong");
    assert_eq!(init.names("/home/folder").unwrap().len(), 3);
    assert_eq!(init.open("/home/folder", 1), Err(IS_A_FOLDER));
    assert_eq!(init.look_up("/home/wrong"), Err(NOT_A_FOLDER));
    assert_eq!(init.open("/home/wrong", 1), Err(NOT_A_FOLDER));
}

/// "`remove`, `rename`, `make_folder`, `make_link` and `read_link` mean the link itself." What it
/// leads to does not count, so nobody asks `stick`.
#[test]
fn requests_that_mean_the_link_do_not_need_the_stick() {
    let world = World::with(twins());
    let init = world.init();
    init.make_link("/usb/one", "/home/l");
    let jobs = world.stick.get().jobs().len();
    assert_eq!(init.read_link("/home/l").unwrap(), "/usb/one");
    assert_eq!(init.make_folder("/home/l"), Err(Error::AlreadyExists));
    // "With a `/` at the end, […] the requests that mean the link itself fail with `NotAFolder`."
    assert_eq!(init.remove("/home/l/", 1), Err(NOT_A_FOLDER));
    assert_eq!(init.remove("/home/l/", 2), Err(NOT_A_FOLDER));
    assert_eq!(init.remove("/home/l", 2), Err(NOT_A_FOLDER));
    assert_eq!(init.rename("/home/l/", "/home/m"), Err(NOT_A_FOLDER));
    init.rename("/home/l", "/home/m").unwrap();
    init.remove("/home/m", 1).unwrap();
    assert_eq!(world.stick.get().jobs().len(), jobs);
    // A link cannot move to the stick either.
    init.make_link("/usb/one", "/home/l");
    assert_eq!(init.rename("/home/l", "/usb/l"), Err(OTHER_PLACE));
    assert_eq!(init.rename("/usb/readme", "/home/l"), Err(OTHER_PLACE));
    assert_eq!(init.rename("/home/l", "/home/l/x"), Err(OTHER_PLACE));
    assert_eq!(world.stick.get().tree(), twins());
}

/// "So a link never leads out of what a program sees, whoever has made it."
#[test]
fn no_link_leads_out_to_the_stick() {
    let world = World::with(twins());
    let init = world.init();
    init.make_folder("/home/work").unwrap();
    init.make_link("/usb/readme", "/home/work/absolute");
    init.make_link("../../usb/readme", "/home/work/relative");
    init.make_link("../../../../usb", "/home/work/folder");
    let child = world.child(2, &init, "/home/work", "/home/work", 3);
    assert_eq!(init.contents("/home/work/absolute").unwrap(), b"read me");
    assert_eq!(init.contents("/home/work/relative").unwrap(), b"read me");
    let jobs = world.stick.get().jobs().len();
    for path in ["absolute", "relative", "folder/readme", "/folder/../usb"] {
        assert_eq!(child.look_up(path), Err(Error::NotFound), "{path}");
        assert_eq!(child.open(path, 1), Err(Error::NotFound), "{path}");
    }
    // In what it sees, `/usb` is a name like all others.
    child.make_folder("/usb").unwrap();
    child.fill("absolute", b"mine");
    assert_eq!(init.contents("/home/work/usb/readme").unwrap(), b"mine");
    assert_eq!(world.stick.get().jobs().len(), jobs);
    assert_eq!(world.stick.get().tree(), twins());

    // A program that sees only something on the stick cannot use a link that leads there.
    let guest = world.child(3, &init, "/usb/one", "/usb/one", 3);
    assert_eq!(guest.look_up("/home/l"), Err(Error::NotFound));
    assert_eq!(guest.look_up("../../home/work"), Err(Error::NotFound));
}

/// Without a stick, a link to one leads to nothing, and nobody can make something there.
#[test]
fn a_link_without_a_stick_leads_to_nothing() {
    let world = World::new();
    let init = world.init();
    init.make_link("/usb", "/home/stick");
    init.make_link("/usb/file", "/home/file");
    assert_eq!(init.look_up("/home/stick"), Err(Error::NotFound));
    assert_eq!(init.look_up("/home/file"), Err(Error::NotFound));
    assert_eq!(init.names("/home/stick/"), Err(Error::NotFound));
    // "Nobody can make a folder or file with this name: that is `NotAllowed`."
    assert_eq!(init.open("/home/stick", 2 | 8), Err(Error::NotAllowed));
    assert_eq!(init.open("/home/file", 2 | 8), Err(Error::NotFound));
    assert_eq!(init.make_folder("/home/stick/f"), Err(Error::NotFound));
    assert_eq!(init.read_link("/home/stick").unwrap(), "/usb");
    world.stick.get().plug(1, twins());
    assert_eq!(init.names("/home/stick").unwrap().len(), 3);
}

/// Begins a request that comes after a slow one, and calls `change` while it waits.
fn while_waiting<'w>(
    world: &'w World,
    slow: &Program<'w>,
    begin: impl FnOnce() -> Waiting,
    change: impl FnOnce(),
) -> Result<[u64; 4], Error> {
    let before = slow.begin(LOOK_UP, &[slow.put(b"/usb/readme")]);
    let waiting = begin();
    assert!(before.is_waiting() && waiting.is_waiting());
    change();
    assert!(before.is_waiting() && waiting.is_waiting());
    world.work();
    assert!(before.result().unwrap().is_ok());
    waiting.result().unwrap()
}

/// "A request keeps the path that it has found, also if a link changes before its turn comes."
#[test]
fn a_link_can_change_while_a_request_waits() {
    // A link to something else, none, a file, and a folder with the same names.
    for change in 0..4 {
        let world = World::with(twins());
        let init = world.init();
        let slow = world.child(2, &init, "/", "/", 3);
        let program = world.child(3, &init, "/", "/", 3);
        init.make_folder("/home/f").unwrap();
        init.make_folder("/home/f/inner").unwrap();
        init.fill("/home/f/file", b"at home");
        let ask = |label: u64, path: &str, word: u64| {
            init.make_link("/usb/one", "/home/l");
            let begin = || program.begin(label, &[program.put(path.as_bytes()), word]);
            let result = while_waiting(&world, &slow, begin, || {
                init.remove("/home/l", 1).unwrap();
                match change {
                    0 => init.make_link("/usb/two", "/home/l"),
                    1 => {}
                    2 => init.fill("/home/l", b"file"),
                    _ => init.rename("/home/f", "/home/l").unwrap(),
                }
            });
            match change {
                1 => {}
                3 => init.rename("/home/l", "/home/f").unwrap(),
                _ => init.remove("/home/l", 1).unwrap(),
            }
            result
        };
        let one = init.look_up("/usb/one").unwrap()[3];
        let file = init.look_up("/usb/one/file").unwrap()[3];
        assert_eq!(ask(LOOK_UP, "/home/l", 0).unwrap()[3], one);
        assert_eq!(ask(LOOK_UP, "/home/l/file", 0).unwrap()[3], file);
        assert_eq!(ask(LOOK_AT, "/home/l/file", 0), Ok([48, 0, 0, 0]));
        assert_eq!(program.get(24)[16..], file.to_le_bytes());
        assert_eq!(ask(SPACE_AT, "/home/l/file", 0), Ok([0, 0, 5, 0]));
        // `file` and `inner`.
        assert_eq!(ask(LIST, "/home/l", 0), Ok([2 * 18 + 9, 0, 0, 0]));
        assert_eq!(program.get(1), [1]);
        assert_eq!(ask(ENTRIES, "/home/l", 0), Ok([2 * 32 + 9, 0, 0, 0]));
        assert_eq!(program.get(24)[16..], file.to_le_bytes());
        let [stream, size, ..] = ask(OPEN, "/home/l/file", 1).unwrap();
        assert_eq!((size, program.read(stream, 9).unwrap()), (1, b"1".to_vec()));
        program.close(stream).unwrap();
        assert_eq!(ask(MAKE_FOLDER, "/home/l/new", 0), Ok([0; 4]));
        assert_eq!(init.names("/usb/one").unwrap(), ["file", "inner", "new"]);
        assert_eq!(ask(REMOVE, "/home/l/new", 2), Ok([0; 4]));
        assert_eq!(ask(REMOVE, "/home/l/file", 1), Ok([0; 4]));
        assert_eq!(init.names("/usb/one").unwrap(), ["inner"]);
        assert_eq!(ask(SET_FOLDER, "/home/l/inner", 0), Ok([0; 4]));
        assert_eq!(program.folder().unwrap(), "/usb/One/inner");
        // Nothing else has changed.
        assert_eq!(init.contents("/usb/two/file").unwrap(), b"22");
        assert_eq!(init.names("/usb/two").unwrap(), ["file", "inner"]);
        assert_eq!(init.contents("/home/f/file").unwrap(), b"at home");
        assert_eq!(init.names("/home/f").unwrap(), ["file", "inner"]);
    }
}

/// The same for the old path of a `rename`. The old path is on the stick, so the request already
/// waits for it. The page leaves open whether the server has followed the new path by then, so that
/// one can lead to where the link points before or after the change, but nowhere else.
#[test]
fn a_link_can_change_while_a_rename_waits() {
    // Which link changes: that of the old path, that of the new one, or both.
    for changed in 1..4 {
        // What it is then: another link to the stick, one to `/home`, or nothing.
        for target in [Some("/usb"), Some("/home/f"), None] {
            let world = World::with(twins());
            let init = world.init();
            let slow = world.child(2, &init, "/", "/", 3);
            let program = world.child(3, &init, "/", "/", 3);
            init.make_folder("/home/f").unwrap();
            init.fill("/home/f/file", b"at home");
            init.make_link("/usb/one", "/home/old");
            init.make_link("/usb/two/inner", "/home/new");
            let begin = || {
                let paths = program.put_both("/home/old/file", "/home/new/moved");
                program.begin(RENAME, &paths)
            };
            let result = while_waiting(&world, &slow, begin, || {
                for (bit, link) in [(1, "/home/old"), (2, "/home/new")] {
                    if changed & bit != 0 {
                        init.remove(link, 1).unwrap();
                        if let Some(target) = target {
                            init.make_link(target, link);
                        }
                    }
                }
            });
            let text = format!("{changed}, {target:?}");
            assert_eq!(init.names("/home/f").unwrap(), ["file"], "{text}");
            let has_moved = init.contents("/usb/two/inner/moved") == Ok(b"1".to_vec());
            if changed & 2 == 0 || has_moved {
                assert_eq!((result, has_moved), (Ok([0; 4]), true), "{text}");
            } else {
                let later = match target {
                    Some("/usb") => Ok([0; 4]),
                    Some(_) => Err(OTHER_PLACE),
                    None => Err(Error::NotFound),
                };
                assert_eq!(result, later, "{text}");
            }
            if result.is_err() {
                assert!(world.stick.get().tree().nodes == twins().nodes, "{text}");
                continue;
            }
            assert_eq!(init.names("/usb/one").unwrap(), ["inner"], "{text}");
            assert_eq!(init.names("/usb/two").unwrap(), ["file", "inner"]);
            if !has_moved {
                assert_eq!(init.contents("/usb/moved").unwrap(), b"1");
            }
        }
    }
}

/// Between two jobs of one request, nobody can lead it to another place either.
#[test]
fn a_link_can_change_between_two_jobs() {
    // The first job is for the old path. After it, the server has followed the new one too.
    for jobs in 1..4 {
        let world = World::with(twins());
        let init = world.init();
        let program = world.child(3, &init, "/", "/", 3);
        init.make_link("/usb/one", "/home/old");
        init.make_link("/usb/two/inner", "/home/new");
        let paths = program.put_both("/home/old/file", "/home/new/moved");
        let waiting = program.begin(RENAME, &paths);
        for _ in 0..jobs {
            assert!(world.step());
        }
        assert!(waiting.is_waiting(), "{jobs}");
        for (link, target) in [("/home/old", "/usb/two"), ("/home/new", "/usb/one")] {
            init.remove(link, 1).unwrap();
            init.make_link(target, link);
        }
        world.work();
        assert_eq!(waiting.result(), Some(Ok([0; 4])), "{jobs}");
        assert_eq!(init.contents("/usb/two/inner/moved").unwrap(), b"1");
        assert_eq!(init.names("/usb/one").unwrap(), ["inner"]);
        assert_eq!(init.names("/usb/two").unwrap(), ["file", "inner"]);
    }
}

/// Only the link of the path that the server follows first has changed, or the new path leads to
/// the stick and is the one for which the request waits. Then one path is on the stick, and the
/// other one is not, whatever the link is later.
#[test]
fn a_rename_to_another_place_stays_one() {
    let world = World::with(twins());
    let init = world.init();
    let slow = world.child(2, &init, "/", "/", 3);
    let program = world.child(3, &init, "/", "/", 3);
    init.make_folder("/home/f").unwrap();
    init.fill("/home/f/file", b"at home");
    for (old, new, before, after) in [
        ("/home/l/file", "/usb/new", "/home/f", "/usb/one"),
        ("/home/l/file", "/home/new", "/usb/one", "/home/f"),
        ("/home/f/file", "/home/l/new", "/usb/two", "/home/f"),
    ] {
        init.make_link(before, "/home/l");
        let begin = || program.begin(RENAME, &program.put_both(old, new));
        let result = while_waiting(&world, &slow, begin, || {
            init.remove("/home/l", 1).unwrap();
            init.make_link(after, "/home/l");
        });
        assert_eq!(result, Err(OTHER_PLACE), "{old} to {new}, {before}");
        init.remove("/home/l", 1).unwrap();
        assert_eq!(world.stick.get().tree(), twins());
        assert_eq!(init.names("/home").unwrap(), ["f"]);
        assert_eq!(init.names("/home/f").unwrap(), ["file"]);
    }
}
