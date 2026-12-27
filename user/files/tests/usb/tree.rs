//! What is in `/usb`, and the errors of each request there.

use protocol::files::{
    DISK_FAILED, FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, OTHER_PLACE, PATH_TOO_LONG, Rights,
    TOO_FAR,
};
use protocol::{Argument, Error};

use crate::paper_stick::{NOW, Paper};
use crate::world::{FILE, FOLDER, TIME, World};

const WRONG_NEW_PATH: Error = Error::InvalidArgument(Argument::Word2);

/// The sums of the page for `how`.
const READ: u64 = 1;
const WRITE: u64 = 2;
const BOTH: u64 = 3;
const AT_THE_END: u64 = 4;
const MAKE: u64 = 8;
const EMPTY: u64 = 16;
const MUST_BE_NEW: u64 = 32;

#[test]
fn the_files_of_a_stick_are_in_usb() {
    let world = World::with(&["a.txt", "d/", "d/b"]).stay();
    let init = world.init();
    assert_eq!(init.names("/"), Ok("bin home tmp usb".into()));
    assert_eq!(init.names("/usb"), Ok("a.txt d".into()));
    assert_eq!(init.contents("/usb/d/b"), b"d/b");
    init.fill("/usb/new", b"some bytes");
    assert_eq!(init.contents("/usb/new"), b"some bytes");
    init.make_folder("/usb/e/").unwrap();
    init.rename("/usb/new", "/usb/e/newer").unwrap();
    init.remove("/usb/a.txt", FILE).unwrap();
    assert_eq!(world.paths(), "d/ d/b e/ e/newer");
    let (kind, size, time, number) = init.look_up("/usb/e/newer").unwrap();
    assert_eq!((kind, size, time), (FILE, 10, NOW));
    // Bit 62 is set, and bit 63 is not.
    assert_eq!(number >> 62, 1);
    let (kind, size, time, _) = init.look_up("/usb/d/").unwrap();
    assert_eq!((kind, size, time), (FOLDER, 0, 1_000));
    // The top of a stick has no time.
    let (kind, size, time, _) = init.look_up("/usb").unwrap();
    assert_eq!((kind, size, time), (FOLDER, 0, 0));
}

#[test]
fn without_a_stick_there_is_no_usb() {
    let without_server = World::without_server().stay();
    let without_stick = World::empty().stay();
    let full = World::with(&["a"]).stay();
    full.stick().is_full = true;
    // Without one of these, no job would work.
    let small = World::with(&["a"]).stay();
    small.stick().pages = 17;
    let deaf = World::with(&["a"]).stay();
    deaf.stick().is_deaf = true;
    for world in [without_server, without_stick, full, small, deaf] {
        let init = world.init();
        init.fill("/home/a", b"a");
        assert_eq!(init.names("/"), Ok("bin home tmp".into()));
        assert_eq!(init.look_up("/usb"), Err(Error::NotFound));
        assert_eq!(init.names("/usb"), Err(Error::NotFound));
        assert_eq!(init.open("/usb/a", READ), Err(Error::NotFound));
        assert_eq!(init.set_folder("/usb"), Err(Error::NotFound));
        assert_eq!(init.remove("/usb", FOLDER), Err(Error::NotFound));
        for path in ["/usb", "/usb/", "/home/../usb"] {
            assert_eq!(init.make_folder(path), Err(Error::NotAllowed));
            assert_eq!(init.rename("/home", path), Err(Error::NotAllowed));
        }
        assert_eq!(init.open("/usb", WRITE | MAKE), Err(Error::NotAllowed));
        assert_eq!(init.rename("/home/a", "/usb"), Err(Error::NotAllowed));
        assert_eq!(init.make_folder("/usb/x"), Err(Error::NotFound));
        assert_eq!(init.names("/"), Ok("bin home tmp".into()));
        // Other names are not special.
        init.make_folder("/USB").unwrap();
        init.make_folder("/home/usb").unwrap();
        init.make_folder("/home/usb/x").unwrap();
        init.make_folder("/usb2").unwrap();
        assert_eq!(init.names("/"), Ok("USB bin home tmp usb2".into()));
    }
}

#[test]
fn the_server_looks_for_stick_when_somebody_needs_it() {
    let world = World::without_server().stay();
    let init = world.init();
    assert_eq!(init.names("/"), Ok("bin home tmp".into()));
    world.start_stick();
    world.plug_in(Paper::with(&["a"]));
    assert_eq!(init.names("/home"), Ok(String::new()));
    init.fill("/home/x", b"x");
    init.rename("/home/x", "/home/y").unwrap();
    // Nothing of this needs the stick.
    assert_eq!(world.stick().asked, 0);
    assert_eq!(init.names("/"), Ok("bin home tmp usb".into()));
    assert_eq!(init.contents("/usb/a"), b"a");

    // Somebody else has the place, until it is free.
    let world = World::with(&["a"]).stay();
    let init = world.init();
    world.stick().is_full = true;
    assert_eq!(init.look_up("/usb/a"), Err(Error::NotFound));
    world.stick().is_full = false;
    assert_eq!(init.look_up("/usb/a").unwrap().0, FILE);
}

#[test]
fn the_list_of_the_top_has_usb_at_its_place() {
    let world = World::with(&["a"]).stay();
    let init = world.init();
    for name in ["/a", "/usa", "/usb2", "/z"] {
        init.make_folder(name).unwrap();
    }
    let (entries, more) = init.list_once("/", "").unwrap();
    let names: Vec<_> = entries.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(
        names,
        ["a", "bin", "home", "tmp", "usa", "usb", "usb2", "z"]
    );
    assert!(!more && entries[5] == ("usb".into(), FOLDER, 0));
    assert_eq!(init.list_once("/", "usa").unwrap().0.len(), 3);
    assert_eq!(init.list_once("/", "usb").unwrap().0.len(), 2);
    assert_eq!(init.list_once("/", "usb1").unwrap().0.len(), 2);
    // `..` stops at the top.
    assert_eq!(init.names("/usb/../.."), init.names("/"));

    // It comes last too.
    let world = World::with(&["a"]).stay();
    assert_eq!(world.init().names("/"), Ok("bin home tmp usb".into()));
    // Only the top of the tree has it, and not that of every program.
    let child = world.child(20, ("/home", "/home"), Rights::ReadWrite);
    assert_eq!(child.names("/"), Ok(String::new()));
    child.make_folder("/usb").unwrap();
    assert_eq!(world.paths(), "a");
}

#[test]
fn a_full_buffer_ends_before_usb() {
    let world = World::with(&["a"]).stay();
    let init = world.init();
    // Each entry has 18 + 250 bytes, and the last one 21 less. The buffer has 262,144 bytes.
    let name = |number: usize| format!("m{number:0>249}");
    for number in 0..977 {
        init.make_folder(&format!("/{}", name(number))).unwrap();
    }
    init.make_folder(&format!("/m{:0>228}", 977)).unwrap();
    let (entries, more) = init.list_once("/", "home").unwrap();
    // 978 × 268 − 21 is 262,083, and the 21 bytes of `tmp` and those of `usb` fit too.
    assert_eq!((entries.len(), more), (980, false));
    init.make_folder(&format!("/n{}", "n".repeat(6))).unwrap();
    // Now 15 bytes are left behind `tmp`.
    let (entries, more) = init.list_once("/", "home").unwrap();
    assert_eq!((entries.len(), more), (980, true));
    let last = &entries[979].0;
    assert_eq!(last, "tmp");
    let (entries, more) = init.list_once("/", last).unwrap();
    assert_eq!((entries, more), (vec![("usb".into(), FOLDER, 0)], false));
    // This one has no room. `usb` would fit, but then a program would miss the other.
    init.make_folder(&format!("/m{}", "x".repeat(200))).unwrap();
    let (entries, more) = init.list_once("/", "home").unwrap();
    assert_eq!((entries.len(), more), (978, true));
}

#[test]
fn a_long_folder_comes_in_pieces() {
    let world = World::with(&["d/", "d/a", "d/b", "d/c", "d/d", "d/e"]).stay();
    let init = world.init();
    world.stick().paper().room = 2 * 19;
    let names = |after: &str| {
        let (entries, more) = init.list_once("/usb/d", after).unwrap();
        let names: String = entries.into_iter().map(|(name, ..)| name).collect();
        (names, more)
    };
    assert_eq!(names(""), ("ab".into(), true));
    assert_eq!(names("b"), ("cd".into(), true));
    assert_eq!(names("bb"), ("cd".into(), true));
    assert_eq!(names("d"), ("e".into(), false));
    assert_eq!(names("e"), (String::new(), false));
}

#[test]
fn upper_and_lower_case_are_the_same_there() {
    let world = World::with(&["Work/", "Work/Read Me.TXT"]).stay();
    let init = world.init();
    assert_eq!(init.contents("/usb/work/read me.txt"), b"Work/Read Me.TXT");
    let number = init.number_of("/usb/Work/Read Me.TXT");
    assert_eq!(init.number_of("/usb/WORK/READ ME.TXT"), number);
    // `/usb` itself is a name like all others.
    assert_eq!(init.look_up("/USB"), Err(Error::NotFound));

    let exists = Err(Error::AlreadyExists);
    assert_eq!(init.make_folder("/usb/WORK"), exists);
    let new = init.open("/usb/work/READ me.txt", WRITE | MAKE | MUST_BE_NEW);
    assert_eq!(new, Err(Error::AlreadyExists));

    // The folder keeps its name, and the new file gets that from the request.
    init.fill("/usb/WORK/New", b"new");
    init.make_folder("/usb/wORK/More").unwrap();
    assert_eq!(world.paths(), "Work/ Work/More/ Work/New Work/Read Me.TXT");
    let number = init.number_of("/usb/work/new");
    let (stream, _) = init.open("/usb/WORK/NEW", READ).unwrap();
    assert_eq!(init.kind(stream), Ok(number));
    init.close(stream).unwrap();
    init.remove("/usb/work/NEW", FILE).unwrap();
    init.remove("/usb/work/MORE", FOLDER).unwrap();
    assert_eq!(world.paths(), "Work/ Work/Read Me.TXT");
}

#[test]
fn rename_changes_only_the_case() {
    let world = World::with(&["Work/", "Work/a", "b"]).stay();
    let init = world.init();
    init.rename("/usb/work/a", "/usb/WORK/A").unwrap();
    assert_eq!(world.paths(), "Work/ Work/A b");
    init.rename("/usb/WORK", "/usb/work").unwrap();
    assert_eq!(world.paths(), "b work/ work/A");
    // Nothing changes here, and nobody is asked for it.
    world.jobs();
    init.rename("/usb/WORK/a", "/usb/work/A").unwrap();
    assert_eq!(world.jobs(), "look_up WORK/a, look_up work/A");
    assert_eq!(world.paths(), "b work/ work/A");
    // What is replaced gives its place, and the name comes from the request.
    init.rename("/usb/B", "/usb/work/a").unwrap();
    assert_eq!(world.paths(), "work/ work/a");
    assert_eq!(init.contents("/usb/work/a"), b"b");
    // Both names are the same folder.
    world.jobs();
    let inside = init.rename("/usb/work", "/usb/WORK/x");
    assert_eq!(inside, Err(WRONG_NEW_PATH));
    // The server finds that out itself.
    assert_eq!(world.jobs(), "look_up work, look_up WORK/x, look_up WORK");
    assert_eq!(world.paths(), "work/ work/a");
}

#[test]
fn points_go_before_anybody_looks() {
    let world = World::with(&["a", "d/", "d/e/"]).stay();
    let init = world.init();
    init.fill("/home/x", b"in home");
    for path in [
        "/usb/none/../a",
        "/usb/d/../none/./../a",
        "/usb/a/../a",
        "/usb/./a",
        "/home/../usb/a",
        "/home/..//usb//a",
        "//usb//.//a",
        "../../usb/a",
        "/usb/../../usb/a",
    ] {
        assert_eq!(init.contents(path), b"a", "{path}");
    }
    // It has only looked at the result.
    world.jobs();
    init.look_up("/usb/none/../a").unwrap();
    assert_eq!(world.jobs(), "look_up a");
    // The path leaves `/usb` again.
    for path in [
        "/usb/../home/x",
        "/usb/none/../../home/x",
        "/usb/../home/../home/x",
    ] {
        assert_eq!(init.contents(path), b"in home", "{path}");
    }
    assert_eq!(world.jobs(), "");
    // Up to `/usb`, and behind it when the path has left it, every folder must exist.
    assert_eq!(init.look_up("/none/../usb/a"), Err(Error::NotFound));
    assert_eq!(init.look_up("/home/x/../usb/a"), Err(NOT_A_FOLDER));
    let outside = init.look_up("/usb/../none/../home/x");
    assert_eq!(outside, Err(Error::NotFound));
    assert_eq!(init.look_up("/none/../home/x"), Err(Error::NotFound));
    assert_eq!(init.look_up("/usb/../home/none/y"), Err(Error::NotFound));
    assert_eq!(init.names("/usb/none/.."), Ok("a d".into()));
    init.make_folder("/usb/none/../new").unwrap();
    init.rename("/usb/none/../new", "/usb/d/e/../other")
        .unwrap();
    assert_eq!(world.paths(), "a d/ d/e/ d/other/");

    init.set_folder("/usb/D/E").unwrap();
    assert_eq!(init.folder(), Ok("/usb/d/e".into()));
    assert_eq!(init.contents("../../a"), b"a");
    assert_eq!(init.contents("../../../home/x"), b"in home");
    assert_eq!(
        init.names("../../../../../.."),
        Ok("bin home tmp usb".into())
    );
    init.set_folder("..").unwrap();
    assert_eq!(init.folder(), Ok("/usb/d".into()));
    init.set_folder("../..").unwrap();
    assert_eq!(init.folder(), Ok("/".into()));
}

#[test]
fn a_program_can_have_its_top_folder_there() {
    for (top, current) in [
        ("/usb/WORK", "/usb/work/IN"),
        ("/usb/x/../work", "/usb/Work/in"),
    ] {
        let world = World::with(&["Work/", "Work/In/", "Work/In/a", "Work/usb/", "b"]).stay();
        let child = world.child(20, (top, current), Rights::ReadWrite);
        assert_eq!(child.folder(), Ok("/In".into()));
        assert_eq!(child.contents("a"), b"Work/In/a");
        assert_eq!(child.contents("/in/A"), b"Work/In/a");
        assert_eq!(child.names("/"), Ok("In usb".into()));
        // `..` does not lead out.
        for path in ["..", "../..", "/..", "../../../../", "/x/../../.."] {
            assert_eq!(child.names(path), Ok("In usb".into()), "{path}");
        }
        assert_eq!(child.look_up("/../b"), Err(Error::NotFound));
        assert_eq!(child.look_up("../../b"), Err(Error::NotFound));
        assert_eq!(child.look_up("/../../usb/b"), Err(Error::NotFound));
        assert_eq!(child.names("/usb"), Ok(String::new()));
        // Its top folder stays.
        assert_eq!(child.remove("/", FOLDER), Err(Error::NotAllowed));
        assert_eq!(child.rename("/", "/x"), Err(Error::NotAllowed));
        child.fill("/B", b"mine");
        child.set_folder("/IN").unwrap();
        assert_eq!(child.folder(), Ok("/In".into()));
        assert_eq!(world.paths(), "Work/ Work/B Work/In/ Work/In/a Work/usb/ b");
    }
    let world = World::with(&["a"]).stay();
    let child = world.child(20, ("/usb", "/usb"), Rights::ReadWrite);
    assert_eq!(child.folder(), Ok("/".into()));
    assert_eq!(child.names("/.."), Ok("a".into()));
    assert_eq!(child.remove("/", FOLDER), Err(Error::NotAllowed));
    // The view is only text, so it leads to the next stick too.
    world.stick().pull_out();
    assert_eq!(child.names("/"), Err(Error::NotFound));
    assert_eq!(child.make_folder("/"), Err(Error::NotFound));
    assert_eq!(child.make_folder("x"), Err(Error::NotFound));
    world.plug_in(Paper::with(&["b"]));
    assert_eq!(child.names("."), Ok("b".into()));
}

#[test]
fn a_top_folder_that_is_gone_cannot_be_made_from_inside() {
    let world = World::with(&["w/", "w/in/"]).stay();
    let child = world.child(20, ("/usb/w", "/usb/w/in"), Rights::ReadWrite);
    child.names(".").unwrap();
    let init = world.init();
    init.remove("/usb/w/in", FOLDER).unwrap();
    // The way through the folder that is gone is removed first.
    assert_eq!(child.names(".."), Ok(String::new()));
    init.remove("/usb/w", FOLDER).unwrap();
    for path in ["/", "..", "/x/.."] {
        assert_eq!(child.make_folder(path), Err(Error::NotFound), "{path}");
        assert_eq!(child.names(path), Err(Error::NotFound), "{path}");
    }
    assert_eq!(child.make_folder("/x"), Err(Error::NotFound));
    assert_eq!(child.open("/x", WRITE | MAKE), Err(Error::NotFound));
    assert_eq!(world.paths(), "");
}

#[test]
fn folders_are_compared_as_they_are_written() {
    let world = World::with(&["Work/", "Work/In/", "Work2/", "file"]).stay();
    let init = world.init();
    let _child = world.program(20, 1);
    let both = Rights::ReadWrite;
    for (top, current, result) in [
        ("/usb/WORK", "/usb/work", Ok(())),
        ("/usb/wORK", "/usb/WoRk/iN/", Ok(())),
        ("/", "/usb/work", Ok(())),
        ("/usb", "/usb/work", Ok(())),
        (
            "/usb/work",
            "/usb/work2",
            Err(Error::InvalidArgument(Argument::Word3)),
        ),
        (
            "/usb/work/in",
            "/usb/Work",
            Err(Error::InvalidArgument(Argument::Word3)),
        ),
        (
            "/usb/work",
            "/home",
            Err(Error::InvalidArgument(Argument::Word3)),
        ),
        (
            "/home",
            "/usb",
            Err(Error::InvalidArgument(Argument::Word3)),
        ),
        ("/usb/none", "/usb/none/x", Err(Error::NotFound)),
        ("/usb/file", "/usb/none", Err(Error::NotFound)),
        ("/usb/file", "/usb/file", Err(NOT_A_FOLDER)),
        ("/usb/file", "/usb/file/x", Err(NOT_A_FOLDER)),
        ("/usb/work", "/usb/file", Err(NOT_A_FOLDER)),
        ("/usb/work", "/usb/file/", Err(NOT_A_FOLDER)),
    ] {
        let answer = init.let_into(20, (top, current), both);
        assert_eq!(answer, result, "{top} {current}");
    }
    // Nobody can pass on more than they have.
    let reader = world.child(21, ("/usb/work", "/usb/work/in"), Rights::Read);
    let _other = world.program(22, 21);
    assert_eq!(
        reader.let_into(22, ("/", "/IN"), both),
        Err(Error::NotAllowed)
    );
    let wrong = Err(Error::InvalidArgument(Argument::Word3));
    assert_eq!(reader.let_into(22, (".", "/"), both), wrong);
    assert_eq!(reader.let_into(22, ("/", "/IN"), Rights::Read), Ok(()));
}

#[test]
fn what_is_open_stays_as_it_is() {
    let world = World::with(&["D/", "D/In/", "D/In/File", "D/In/other", "D2/", "x"]).stay();
    let init = world.init();
    init.fill("/home/f", b"home");
    let (stream, _) = init.open("/usb/d/in/file", READ).unwrap();
    let before = world.paths();
    let refused = Err(Error::NotAllowed);
    assert_eq!(init.remove("/usb/D/In/FILE", FILE), refused);
    for (old, new) in [
        ("/usb/D/In/FILE", "/usb/y"),
        // Also if only the case changes, or nothing.
        ("/usb/D/In/File", "/usb/D/In/FILE"),
        ("/usb/D/In/File", "/usb/D/In/File"),
        ("/usb/x", "/usb/d/in/file"),
        ("/usb/d/IN", "/usb/y"),
        ("/usb/D", "/usb/y"),
        ("/usb/D", "/usb/d"),
    ] {
        assert_eq!(init.rename(old, new), refused, "{old} {new}");
    }
    assert_eq!(world.paths(), before);
    // A similar name is no folder on the way.
    init.rename("/usb/D2", "/usb/D3").unwrap();
    init.rename("/usb/d/in/OTHER", "/usb/d/in/Other").unwrap();
    init.remove("/usb/d/in/other", FILE).unwrap();
    // It can be opened again, and be made empty.
    let (second, size) = init.open("/usb/d/in/file", BOTH | EMPTY).unwrap();
    assert_eq!((size, init.read(stream, 10)), (0, Ok(Vec::new())));
    init.close(stream).unwrap();
    assert_eq!(init.remove("/usb/D/In/FILE", FILE), refused);
    init.close(second).unwrap();
    init.rename("/usb/D", "/usb/y").unwrap();
    init.remove("/usb/y/in/file", FILE).unwrap();
    // Everywhere else, open files can go.
    let (stream, _) = init.open("/home/f", READ).unwrap();
    init.remove("/home/f", FILE).unwrap();
    assert_eq!(init.read(stream, 10), Ok(b"home".to_vec()));
}

#[test]
fn what_a_new_file_is_called_counts_for_what_is_open() {
    let world = World::with(&["Dir/"]).stay();
    let init = world.init();
    let (stream, _) = init.open("/usb/DIR/New", WRITE | MAKE).unwrap();
    assert_eq!(init.remove("/usb/dir/NEW", FILE), Err(Error::NotAllowed));
    let renamed = init.rename("/usb/dir", "/usb/other");
    assert_eq!(renamed, Err(Error::NotAllowed));
    init.write(stream, b"x").unwrap();
    // The end of the program closes it.
    let child = world.child(20, ("/usb", "/usb"), Rights::ReadWrite);
    child.open("dir/new", READ).unwrap();
    init.close(stream).unwrap();
    assert_eq!(init.remove("/usb/dir/NEW", FILE), Err(Error::NotAllowed));
    world.end(&child);
    init.remove("/usb/dir/NEW", FILE).unwrap();
    init.remove("/usb/dir", FOLDER).unwrap();
}

#[test]
fn nothing_is_renamed_to_another_place() {
    let world = World::with(&["a", "d/", "d/b"]).stay();
    let init = world.init();
    init.fill("/home/x", b"x");
    init.fill("/bin/tool", b"tool");
    let before = world.paths();
    for (old, new, error) in [
        ("/home/x", "/usb/x", OTHER_PLACE),
        ("/home/x", "/usb/a", OTHER_PLACE),
        ("/home/x", "/usb/d", OTHER_PLACE),
        ("/home/x", "/usb", OTHER_PLACE),
        ("/usb/a", "/home/a", OTHER_PLACE),
        ("/usb/a", "/home/x", OTHER_PLACE),
        ("/usb/d", "/home/d", OTHER_PLACE),
        ("/bin/tool", "/usb/tool", OTHER_PLACE),
        ("/usb/a", "/bin/a", OTHER_PLACE),
        // These count before.
        ("/home/none", "/usb/x", Error::NotFound),
        ("/home/x", "/usb/none/x", Error::NotFound),
        ("/home/x", "/usb/a/x", NOT_A_FOLDER),
        ("/usb/none", "/home/a", Error::NotFound),
        ("/usb/a/", "/home/a", NOT_A_FOLDER),
        ("/usb/a", "/home/none/a", Error::NotFound),
        ("/home", "/usb/home", Error::NotAllowed),
        ("/usb", "/home/usb", Error::NotAllowed),
        ("/usb", "/usb/d/x", Error::NotAllowed),
        ("/usb", "/usb", Error::NotAllowed),
        // The top of the stick is never empty here.
        ("/usb/a", "/usb", IS_A_FOLDER),
        ("/usb/d", "/usb", NOT_EMPTY),
    ] {
        assert_eq!(init.rename(old, new), Err(error), "{old} {new}");
    }
    assert_eq!(init.remove("/usb", FOLDER), Err(Error::NotAllowed));
    assert_eq!(init.remove("/usb", FILE), Err(IS_A_FOLDER));
    assert_eq!(world.paths(), before);
    assert_eq!(init.names("/home"), Ok("x".into()));
}

#[test]
fn each_request_has_its_errors_in_order() {
    let world = World::with(&["f", "d/", "d/x", "e/"]).stay();
    let init = world.init();
    let reader = world.child(20, ("/usb", "/usb"), Rights::Read);
    let long = "n".repeat(252);
    let too_long = format!("/usb/{}", "n".repeat(253));

    assert_eq!(
        init.look_up(&too_long),
        Err(Error::InvalidArgument(Argument::Word1))
    );
    assert_eq!(
        init.look_up("/usb/a:b"),
        Err(Error::InvalidArgument(Argument::Word1))
    );
    assert_eq!(init.look_up(&format!("/usb/{long}")), Err(Error::NotFound));
    assert_eq!(init.look_up("/usb/f/x"), Err(NOT_A_FOLDER));
    assert_eq!(init.look_up("/usb/f/x/y"), Err(NOT_A_FOLDER));
    assert_eq!(init.look_up("/usb/f/"), Err(NOT_A_FOLDER));
    assert_eq!(init.look_up("/usb/none/y"), Err(Error::NotFound));

    // A wrong name counts before the path.
    let list = |path: &str, after: &str| init.list_once(path, after).map(drop);
    assert_eq!(
        list("/usb/none", "."),
        Err(Error::InvalidArgument(Argument::Word2))
    );
    assert_eq!(list("/usb/none", ""), Err(Error::NotFound));
    assert_eq!(list("/usb/f", ""), Err(NOT_A_FOLDER));

    let new = WRITE | MAKE | MUST_BE_NEW;
    for (path, how, error) in [
        ("/usb/d", READ, IS_A_FOLDER),
        ("/usb/d/", READ, IS_A_FOLDER),
        ("/usb/d", new, IS_A_FOLDER),
        ("/usb/f/", READ, NOT_A_FOLDER),
        ("/usb/none/", WRITE | MAKE, NOT_A_FOLDER),
        ("/usb/none", BOTH | EMPTY, Error::NotFound),
        ("/usb/f", new, Error::AlreadyExists),
        ("/usb/none/x", WRITE | MAKE, Error::NotFound),
        ("/usb/f/x", WRITE | MAKE, NOT_A_FOLDER),
        ("/usb/what?", WRITE | MAKE, Error::NotAllowed),
    ] {
        assert_eq!(init.open(path, how), Err(error), "{path} {how}");
    }
    for (path, how, error) in [
        ("/f", new, Error::AlreadyExists),
        ("/none", WRITE, Error::NotFound),
        ("/f", WRITE, Error::NotAllowed),
        ("/none", WRITE | MAKE, Error::NotAllowed),
    ] {
        assert_eq!(reader.open(path, how), Err(error), "{path} {how}");
    }

    assert_eq!(init.make_folder("/usb/f"), Err(Error::AlreadyExists));
    assert_eq!(init.make_folder("/usb"), Err(Error::AlreadyExists));
    assert_eq!(init.make_folder("/usb/none/x"), Err(Error::NotFound));
    assert_eq!(init.make_folder("/usb/f/x"), Err(NOT_A_FOLDER));
    assert_eq!(init.make_folder("/usb/what?"), Err(Error::NotAllowed));
    assert_eq!(reader.make_folder("/f"), Err(Error::AlreadyExists));
    assert_eq!(reader.make_folder("/new"), Err(Error::NotAllowed));

    assert_eq!(init.remove("/usb/none", FILE), Err(Error::NotFound));
    assert_eq!(init.remove("/usb/f/x", FILE), Err(NOT_A_FOLDER));
    assert_eq!(init.remove("/usb/f/", FILE), Err(NOT_A_FOLDER));
    assert_eq!(init.remove("/usb/d", FOLDER), Err(NOT_EMPTY));
    assert_eq!(reader.remove("/d", FILE), Err(IS_A_FOLDER));
    assert_eq!(reader.remove("/f", FOLDER), Err(NOT_A_FOLDER));
    assert_eq!(reader.remove("/d", FOLDER), Err(Error::NotAllowed));

    for (old, new, error) in [
        ("/usb/none", "/usb/x", Error::NotFound),
        ("/usb/none", "/usb/none/x", Error::NotFound),
        ("/usb/f/", "/usb/x", NOT_A_FOLDER),
        ("/usb/d", "/usb/d/y", WRONG_NEW_PATH),
        ("/usb/d", "/usb/D/x", WRONG_NEW_PATH),
        ("/usb/f", "/usb/e", IS_A_FOLDER),
        ("/usb/e", "/usb/f", NOT_A_FOLDER),
        ("/usb/f", "/usb/x/", NOT_A_FOLDER),
        ("/usb/e", "/usb/d", NOT_EMPTY),
        ("/usb/f", "/usb/what?", Error::NotAllowed),
    ] {
        assert_eq!(init.rename(old, new), Err(error), "{old} {new}");
    }
    assert_eq!(reader.rename("/none", "/x"), Err(Error::NotFound));
    assert_eq!(reader.rename("/d", "/d/y"), Err(Error::NotAllowed));
    assert_eq!(world.paths(), "d/ d/x e/ f");
    // A folder replaces an empty one.
    init.rename("/usb/d", "/usb/E/").unwrap();
    assert_eq!(world.paths(), "E/ E/x f");
}

#[test]
fn a_program_that_sees_nothing_cannot_ask() {
    let world = World::with(&["a"]).stay();
    let nobody = world.program(20, 1);
    assert_eq!(nobody.look_up("/usb/a"), Err(Error::NotAllowed));
    assert_eq!(nobody.names("/usb"), Err(Error::NotAllowed));
    assert_eq!(nobody.open("/usb/a", 1), Err(Error::NotAllowed));
    assert_eq!((world.jobs(), world.stick().asked), (String::new(), 0));
}

#[test]
fn a_protected_stick_can_only_be_read() {
    let world = World::with(&["a", "d/"]).stay();
    world.stick().paper().is_writable = false;
    let init = world.init();
    assert_eq!(init.contents("/usb/a"), b"a");
    let refused = Error::NotAllowed;
    assert_eq!(init.open("/usb/a", WRITE), Err(refused));
    assert_eq!(init.open("/usb/new", WRITE | MAKE), Err(refused));
    assert_eq!(init.make_folder("/usb/new"), Err(refused));
    assert_eq!(init.remove("/usb/a", FILE), Err(refused));
    assert_eq!(init.remove("/usb/d", FOLDER), Err(refused));
    assert_eq!(init.rename("/usb/a", "/usb/b"), Err(refused));
    assert_eq!(init.rename("/usb/a", "/home/b"), Err(refused));
    assert!(!world.jobs().contains("remove"));
    // `/home` is another place.
    init.fill("/home/a", b"a");
}

#[test]
fn a_whole_path_can_have_4096_bytes() {
    // 16 folders with 250 bytes, which is 4,016 with their `/`. `/usb/` comes before.
    let mut paths = Vec::new();
    let mut deep = String::new();
    for number in 0..16 {
        deep.push_str(&format!("{number:0>250}/"));
        paths.push(deep.clone());
    }
    let paths: Vec<_> = paths.iter().map(String::as_str).collect();
    let world = World::with(&paths).stay();
    let init = world.init();
    init.set_folder("/usb").unwrap();
    for number in 0..16 {
        init.set_folder(&format!("{number:0>250}")).unwrap();
    }
    assert_eq!(init.folder().unwrap().len(), 4 + 16 * 251);
    let longest = "x".repeat(4_096 - 4 - 16 * 251 - 1);
    init.make_folder(&longest).unwrap();
    init.look_up(&longest).unwrap();
    let long = format!("{longest}x");
    assert_eq!(init.look_up(&long), Err(PATH_TOO_LONG));
    assert_eq!(init.make_folder(&long), Err(PATH_TOO_LONG));
    assert_eq!(
        init.make_folder(&format!("{longest}/y")),
        Err(PATH_TOO_LONG)
    );
    // A folder that does not exist counts before.
    assert_eq!(init.look_up(&format!("none/{long}")), Err(Error::NotFound));
    init.fill("f", b"");
    assert_eq!(init.look_up(&format!("f/{long}")), Err(NOT_A_FOLDER));

    // `rename` does not look inside.
    init.fill(&format!("{longest}/../f2"), b"f2");
    init.set_folder("/usb").unwrap();
    let first = format!("{:0>250}", 0);
    let longer = format!("{:0>252}", 0);
    init.rename(&first, &longer).unwrap();
}

#[test]
fn a_stream_reads_and_writes_at_its_position() {
    let world = World::with(&["a"]).stay();
    let init = world.init();
    let bytes: Vec<u8> = (0..200_000_u32)
        .map(|number| (number % 251) as u8)
        .collect();
    let (stream, size) = init.open("/usb/long", BOTH | MAKE).unwrap();
    assert_eq!(size, 0);
    for part in bytes.chunks(65_536) {
        assert_eq!(init.write(stream, part), Ok(part.len() as u64));
    }
    assert_eq!(init.move_to(stream, 0), Ok(200_000));
    for part in bytes.chunks(65_536) {
        assert!(init.read(stream, 65_536).unwrap() == part);
    }
    assert_eq!(init.read(stream, 1), Ok(Vec::new()));
    // All users share the position.
    let child = world.child(20, ("/home", "/home"), Rights::Read);
    let number = protocol::ProgramNumber::new(20).unwrap();
    let share = protocol::streams::Request::Admit {
        stream,
        program: number,
    };
    init.ask(share).unwrap();
    init.move_to(stream, 5).unwrap();
    assert_eq!(child.read(stream, 2), Ok(bytes[5..7].to_vec()));
    assert_eq!(init.read(stream, 1), Ok(bytes[7..8].to_vec()));
    assert_eq!(child.write(stream, b"xy"), Ok(2));
    assert_eq!(init.move_to(stream, 8), Ok(200_000));
    assert_eq!(init.read(stream, 3), Ok(vec![b'x', b'y', bytes[10]]));

    // Behind the end, there are zeros.
    let (stream, _) = init.open("/usb/a", BOTH).unwrap();
    init.move_to(stream, 4).unwrap();
    assert_eq!(init.read(stream, 9), Ok(Vec::new()));
    init.write(stream, b"b").unwrap();
    assert_eq!(init.contents("/usb/a"), b"a\0\0\0b");
    init.move_to(stream, 5 + (1 << 20) + 1).unwrap();
    assert_eq!(init.write(stream, b"b"), Err(TOO_FAR));
    // After an error, the position is the same.
    assert_eq!(init.write(stream, b"b"), Err(TOO_FAR));
}

#[test]
fn a_stream_can_write_at_the_end() {
    let world = World::with(&["a"]).stay();
    let init = world.init();
    let (one, size) = init.open("/usb/a", BOTH | AT_THE_END).unwrap();
    assert_eq!(size, 1);
    let (other, _) = init.open("/usb/a", WRITE | AT_THE_END).unwrap();
    init.write(one, b"b").unwrap();
    init.write(other, b"cd").unwrap();
    init.write(one, b"e").unwrap();
    assert_eq!(world.stick().paper().items["a"].bytes, b"abcde");
    // The position is behind what it has written.
    assert_eq!(init.read(one, 10), Ok(Vec::new()));
    init.write(other, b"f").unwrap();
    assert_eq!(init.read(one, 10), Ok(b"f".to_vec()));
}

#[test]
fn streams_have_their_errors() {
    let world = World::with(&["a"]).stay();
    let init = world.init();
    let (reads, _) = init.open("/usb/a", READ).unwrap();
    let (writes, _) = init.open("/usb/a", WRITE).unwrap();
    let wrong = Error::InvalidArgument(Argument::Word2);
    assert_eq!(init.read(writes, 0), Err(wrong));
    assert_eq!(init.read(reads, 262_145), Err(wrong));
    assert_eq!(init.read(writes, 1), Err(Error::NotAllowed));
    assert_eq!(init.write(reads, b"x"), Err(Error::NotAllowed));
    assert_eq!(init.read(writes + 1, 1), Err(Error::NotFound));
    let other = world.child(20, ("/", "/"), Rights::ReadWrite);
    assert_eq!(other.read(reads, 1), Err(Error::NotFound));
    assert_eq!(other.move_to(reads, 1), Err(Error::NotFound));

    world.stick().paper().largest = 4;
    assert_eq!(init.write(writes, b"12345"), Ok(4));
    assert_eq!(init.write(writes, b"5"), Err(FULL));
    // A program can have 64 streams.
    for _ in 0..62 {
        init.open("/usb/a", READ).unwrap();
    }
    world.jobs();
    let full = init.open("/usb/new", WRITE | MAKE);
    assert_eq!(full, Err(Error::LimitReached));
    assert_eq!(world.paths(), "a");
}

#[test]
fn numbers_depend_on_the_path_and_the_stick() {
    let world = World::with(&["a", "b", "d/", "d/a"]).stay();
    let init = world.init();
    init.fill("/home/a", b"");
    let paths = ["/usb", "/usb/a", "/usb/b", "/usb/d", "/usb/d/a"];
    let numbers = paths.map(|path| init.number_of(path));
    for (index, number) in numbers.iter().enumerate() {
        assert_eq!(number >> 62, 1);
        assert!(!numbers[..index].contains(number));
        assert_eq!(init.number_of(paths[index]), *number);
    }
    assert_eq!(init.number_of("/home/a") >> 62, 2);
    init.rename("/usb/a", "/usb/c").unwrap();
    assert_ne!(init.number_of("/usb/c"), numbers[1]);
    let paper = world.stick().pull_out();
    world.plug_in(paper);
    assert_ne!(init.number_of("/usb/b"), numbers[2]);
}

#[test]
fn space_does_not_count_the_stick() {
    let world = World::with(&["a"]).stay();
    let init = world.init();
    let space = || init.ask(protocol::files::Request::Space).unwrap();
    let before = space();
    init.fill("/usb/b", &[1; 50_000]);
    init.make_folder("/usb/d").unwrap();
    assert_eq!(space(), before);
    assert_eq!(init.look_up("/home").unwrap().2, TIME);
}

#[test]
fn a_broken_stick_fails_only_its_requests() {
    let world = World::with(&["a", "d/"]).stay();
    let init = world.init();
    let (stream, _) = init.open("/usb/a", BOTH).unwrap();
    let fail = |after, error| world.stick().failure = Some((after, error));
    fail(0, DISK_FAILED);
    assert_eq!(init.look_up("/usb/a"), Err(DISK_FAILED));
    assert_eq!(init.read(stream, 1), Err(DISK_FAILED));
    assert_eq!(init.write(stream, b"x"), Err(DISK_FAILED));
    assert_eq!(init.move_to(stream, 1), Err(DISK_FAILED));
    assert_eq!(init.names("/usb"), Err(DISK_FAILED));
    assert_eq!(init.names("/home"), Ok(String::new()));
    // What makes no sense for an open file means the same.
    for error in [
        Error::NotFound,
        NOT_A_FOLDER,
        IS_A_FOLDER,
        Error::OutOfMemory,
    ] {
        fail(0, error);
        assert_eq!(init.read(stream, 1), Err(DISK_FAILED), "{error:?}");
        assert_eq!(init.write(stream, b"x"), Err(DISK_FAILED), "{error:?}");
        assert_eq!(init.move_to(stream, 1), Err(DISK_FAILED), "{error:?}");
    }
    // An error that no job has does not reach a program.
    for error in [Error::LimitReached, Error::UnknownOperation, OTHER_PLACE] {
        fail(0, error);
        assert_eq!(init.look_up("/usb/a"), Err(DISK_FAILED), "{error:?}");
    }
    world.stick().failure = None;
    // The position has not moved.
    assert_eq!(init.read(stream, 9), Ok(b"a".to_vec()));
}

/// Sends a request.
type Ask<'a> = &'a dyn Fn() -> Result<(), Error>;

#[test]
fn a_failure_of_each_job_reaches_the_program() {
    let world = World::with(&["a", "b", "d/", "d/e/"]).stay();
    let init = world.init();
    let before = world.paths();
    let requests: [(&str, Ask<'_>, usize); 9] = [
        (
            "open",
            &|| init.open("/usb/d/new", WRITE | MAKE).map(drop),
            3,
        ),
        ("empty", &|| init.open("/usb/a", WRITE | EMPTY).map(drop), 2),
        ("list", &|| init.names("/usb/d").map(drop), 2),
        ("make", &|| init.make_folder("/usb/d/new"), 3),
        ("remove", &|| init.remove("/usb/a", FILE), 2),
        ("rename", &|| init.rename("/usb/a", "/usb/d/new"), 4),
        ("case", &|| init.rename("/usb/a", "/usb/A"), 3),
        (
            "admit",
            &|| init.let_into(20, ("/usb/d", "/usb/d/e"), Rights::Read),
            2,
        ),
        ("set", &|| init.set_folder("/usb/d"), 1),
    ];
    let _child = world.program(20, 1);
    for (name, request, jobs) in requests {
        for after in 0..jobs {
            world.jobs();
            world.stick().failure = Some((after, DISK_FAILED));
            assert_eq!(request(), Err(DISK_FAILED), "{name} {after}");
            let done = world.stick().jobs.len();
            // Nothing comes after the failure.
            assert_eq!(done, after + 1, "{name} {after}");
        }
        assert_eq!(world.stick().failure, Some((0, DISK_FAILED)), "{name}");
    }
    world.stick().failure = None;
    assert_eq!(init.folder(), Ok("/".into()));
    assert_eq!(world.paths(), before);
}
