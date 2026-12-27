//! Links: where they lead, who follows them, and `make_link` and `read_link`.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use protocol::Error;
use protocol::files::{
    FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_A_LINK, NOT_EMPTY, OTHER_PLACE, PATH_TOO_LONG,
    TOO_MANY_LINKS,
};
use runtime::stand_in::StandIn;

use crate::common::*;
use crate::place;

/// Sends every request that follows a link at the end of its path. Each must fail.
#[track_caller]
fn following_fails(program: &Program<'_, '_>, path: &str, error: Error) {
    let length = path.len() as u64;
    let requests: [(u64, &[u64]); 10] = [
        (OPEN, &[FOR_READING]),
        (OPEN, &[FOR_WRITING]),
        (LIST, &[0]),
        (SET_FOLDER, &[]),
        (LOOK_UP, &[]),
        (SPACE_AT, &[]),
        (ENTRIES, &[0]),
        (LOOK_AT, &[0, 0]),
        (SET_TIME, &[0, 5, 6]),
        (SET_TIME, &[0, 0, 0]),
    ];
    for (label, others) in requests {
        program.put(path.as_bytes());
        let words = [&[length], others].concat();
        assert_eq!(program.ask(label, &words), Err(error), "{label:#x} {path}");
    }
    assert_eq!(program.let_into(500, path, "/", READ_ONLY), Err(error));
    assert_eq!(program.let_into(500, "/", path, READ_ONLY), Err(error));
}

#[test]
fn a_link_leads_to_its_target() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.make_folder("/a/b").unwrap();
    init.fill("/a/f", b"abc");
    // "A target that begins with `/` starts at the top folder of the program, and every other one
    // in the folder that holds the link." So the current folder does not matter.
    init.set_folder("/home").unwrap();
    let links = [
        ("f", "/a/one"),
        ("./b//../f", "/a/two"),
        ("../../a/f", "/a/b/three"),
        ("../f", "/a/b/four"),
        ("/a/f", "/a/b/five"),
        ("../../../../a/f", "/a/six"),
        ("a/f", "/seven"),
        ("/seven", "/home/eight"),
    ];
    for (target, path) in links {
        assert_eq!(init.make_link(target, path), Ok(()));
        assert_eq!(init.read_link(path).unwrap(), target.as_bytes());
        assert_eq!(init.contents(path), b"abc", "{path}");
        // `look_up` follows it, so it shows nothing of the link.
        assert_eq!(init.look_up(path), init.look_up("/a/f"));
    }
    init.make_link("a", "/folder").unwrap();
    init.make_link("/folder/b", "deep").unwrap();
    let same = [
        ("/folder", "/a"),
        ("/folder/", "/a"),
        ("/folder/.", "/a"),
        ("/folder/b", "/a/b"),
        ("deep", "/a/b"),
        ("deep/../../a", "/a"),
    ];
    for (path, expected) in same {
        assert_eq!(init.look_up(path), init.look_up(expected), "{path}");
        assert_eq!(init.names(path), init.names(expected));
        assert_eq!(init.entries(path), init.entries(expected));
    }

    // What is made behind a link is at the target.
    init.fill("/folder/new", b"x");
    init.make_folder("deep/more").unwrap();
    init.make_link("new", "/folder/b/last").unwrap();
    init.rename("/folder/new", "deep/new").unwrap();
    assert_eq!(init.contents("/a/b/new"), b"x");
    assert_eq!(init.contents("/a/b/last"), b"x");
    assert_eq!(init.remove("deep/more", FOLDER_KIND), Ok(()));
    assert_eq!(init.look_up("/a/b/more"), Err(Error::NotFound));
    let (stream, size) = init.open("/a/one", FOR_WRITING).unwrap();
    assert_eq!(size, 3);
    init.write_all(stream, b"X").unwrap();
    assert_eq!(init.contents("/a/f"), b"Xbc");
}

/// "`..` after a link leads to the folder above the target, and not above the link."
#[test]
fn what_is_above_a_link_is_what_is_above_its_target() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    for folder in ["/a", "/a/b", "/a/b/c", "/x"] {
        init.make_folder(folder).unwrap();
    }
    init.fill("/a/b/f", b"right");
    init.fill("/x/f", b"wrong");
    init.make_link("/a/b/c", "/x/link").unwrap();
    init.make_link("link/..", "/x/up").unwrap();
    assert_eq!(init.contents("/x/link/../f"), b"right");
    assert_eq!(init.contents("/x/up/f"), b"right");
    assert_eq!(init.number_of("/x/link/.."), init.number_of("/a/b"));
    assert_eq!(init.number_of("/x/up/.."), init.number_of("/a"));
    assert_eq!(init.number_of("/x/link/../../.."), init.number_of("/"));
    assert_eq!(init.names("/x/link/../../../x"), Ok(vec!["f".into()]));
}

/// "A path can lead through 40 links. More is `TooManyLinks`."
#[test]
fn a_path_can_lead_through_40_links() {
    let root = StandIn::root();
    let world = World::new(&root, 200);
    let init = world.init();
    init.make_folder("/folder").unwrap();
    init.fill("/folder/f", b"abc");
    init.make_link("folder", "/1").unwrap();
    for number in 2..=41 {
        let target = (number - 1).to_string();
        init.make_link(&target, &format!("/{number}")).unwrap();
    }
    assert_eq!(init.number_of("/40"), init.number_of("/folder"));
    assert_eq!(init.contents("/40/f"), b"abc");
    assert_eq!(init.set_folder("/40"), Ok(()));
    following_fails(&init, "/41", TOO_MANY_LINKS);
    following_fails(&init, "/41/", TOO_MANY_LINKS);
    following_fails(&init, "/41/f", TOO_MANY_LINKS);
    // "The first of these on the way counts. So does `TooManyLinks`."
    following_fails(&init, "/41/none/x", TOO_MANY_LINKS);
    following_fails(&init, "/none/../41", Error::NotFound);
    // All links of the path count together.
    assert_eq!(init.contents("/20/../20/f"), b"abc");
    following_fails(&init, "/20/../21/f", TOO_MANY_LINKS);
    // Whoever means a link itself does not follow it.
    assert_eq!(init.read_link("/41").unwrap(), b"40");
    assert_eq!(init.look_at("/41", true).unwrap().kind, LINK);
    assert_eq!(init.rename("/41", "/other"), Ok(()));
    assert_eq!(init.remove("/other", FILE), Ok(()));
    // Two paths of one request count by themselves.
    assert_eq!(init.rename("/40/f", "/39/g"), Ok(()));
    assert_eq!(init.let_into(500, "/40", "/40", READ_ONLY), Ok(()));

    init.make_link(".", "/folder/s").unwrap();
    let path = |count| "/folder/".to_owned() + &"s/".repeat(count) + "g";
    assert_eq!(init.contents(&path(40)), b"abc");
    following_fails(&init, &path(41), TOO_MANY_LINKS);
    assert_eq!(init.make_folder(&path(41)), Err(TOO_MANY_LINKS));
    assert_eq!(init.read_link(&path(41)), Err(TOO_MANY_LINKS));
    // 40 on the way, and one that nobody follows.
    let last = path(40).replace('g', "s");
    assert_eq!(init.read_link(&last).unwrap(), b".");
    following_fails(&init, &last, TOO_MANY_LINKS);
}

#[test]
fn a_link_to_itself_does_no_harm() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let links = [
        ("self", "/self"),
        ("/one", "/two"),
        ("two", "/one"),
        // This one gets longer with each step.
        ("long/x/long/../y", "/long"),
        ("dots/../dots", "/dots"),
    ];
    for (target, path) in links {
        init.make_link(target, path).unwrap();
    }
    for (_, path) in links {
        following_fails(&init, path, TOO_MANY_LINKS);
        following_fails(&init, &format!("{path}/x"), TOO_MANY_LINKS);
        following_fails(&init, &format!("{path}/.."), TOO_MANY_LINKS);
        let make = init.open(path, FOR_WRITING | MAKE);
        assert_eq!(make, Err(TOO_MANY_LINKS));
    }
    for (target, path) in links {
        assert_eq!(init.read_link(path).unwrap(), target.as_bytes());
        assert_eq!(init.remove(path, FILE), Ok(()));
    }
    assert_eq!(init.entries("/").unwrap().len(), 3);
}

/// "The target need not exist."
#[test]
fn a_link_can_lead_to_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.fill("/file", b"");
    init.make_link("a/new", "/link").unwrap();
    init.make_link("none/new", "/far").unwrap();
    init.make_link("file/new", "/behind").unwrap();
    following_fails(&init, "/link", Error::NotFound);
    following_fails(&init, "/link/x", Error::NotFound);
    following_fails(&init, "/far", Error::NotFound);
    following_fails(&init, "/behind", NOT_A_FOLDER);
    // It is there all the same.
    assert_eq!(init.make_folder("/link"), Err(Error::AlreadyExists));
    assert_eq!(init.make_link("x", "/link"), Err(Error::AlreadyExists));
    let new = FOR_WRITING | MAKE | MUST_BE_NEW;
    assert_eq!(init.open("/link", new), Err(Error::AlreadyExists));
    assert_eq!(init.look_at("/link", true).unwrap().size, 5);

    // "If the path ends with a link that leads to nothing, the file is made at its target."
    let make = FOR_WRITING | MAKE;
    assert_eq!(init.open("/far", make), Err(Error::NotFound));
    assert_eq!(init.open("/behind", make), Err(NOT_A_FOLDER));
    let (stream, _) = init.open("/link", make).unwrap();
    init.write_all(stream, b"abc").unwrap();
    assert_eq!(init.contents("/a/new"), b"abc");
    assert_eq!(init.look_at("/link", true).unwrap().kind, LINK);
    // The link leads to whatever is there now.
    init.remove("/a/new", FILE).unwrap();
    init.make_folder("/a/new").unwrap();
    assert_eq!(init.names("/link"), Ok(vec![]));
}

/// The rights and the room are those of the place at which the file is made.
#[test]
fn a_file_made_through_a_link_needs_what_its_target_needs() {
    let root = StandIn::root();
    let world = World::with_tmp(&root, 100, Some(2), place::files(100));
    let init = world.init();
    init.make_link("/bin/new", "/home/to_bin").unwrap();
    init.make_link("/home/new", "/bin/to_home").unwrap();
    init.make_link("/tmp/new", "/home/to_tmp").unwrap();
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    let make = FOR_WRITING | MAKE;
    assert_eq!(program.open("/home/to_bin", make), Err(Error::NotAllowed));
    assert!(program.open("/bin/to_home", make).is_ok());
    assert_eq!(program.look_at("/home/new", true).unwrap().place, MAIN);
    init.make_folder("/tmp/x").unwrap();
    assert_eq!(program.open("/home/to_tmp", make), Err(FULL));
    init.remove("/tmp/x", FOLDER_KIND).unwrap();
    assert!(program.open("/home/to_tmp", make).is_ok());
    assert_eq!(program.look_at("/home/to_tmp", false).unwrap().place, TMP);
}

/// "With a `/` at the end, the target is meant, but the requests that mean the link itself fail
/// with `NotAFolder`. That counts directly after the errors of all their paths, and after
/// `NotFound`."
#[test]
fn a_slash_at_the_end_means_the_target() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/folder").unwrap();
    init.fill("/folder/x", b"");
    init.fill("/file", b"abc");
    init.make_link("folder", "/to_folder").unwrap();
    init.make_link("file", "/to_file").unwrap();

    assert_eq!(init.number_of("/to_folder/"), init.number_of("/folder"));
    assert_eq!(init.names("/to_folder/"), Ok(vec!["x".into()]));
    assert_eq!(init.entries("/to_folder//").unwrap().len(), 1);
    assert_eq!(init.space_at("/to_folder/").unwrap()[2], MAIN);
    assert_eq!(init.set_folder("/to_folder/"), Ok(()));
    assert_eq!(init.folder().unwrap(), "/folder");
    assert_eq!(init.open("/to_folder/", FOR_READING), Err(IS_A_FOLDER));
    following_fails(&init, "/to_file/", NOT_A_FOLDER);

    for path in ["/to_folder/", "/to_file/", "/to_folder//"] {
        // Neither the kind nor what is in the target matters.
        for kind in [FILE, FOLDER_KIND] {
            assert_eq!(init.remove(path, kind), Err(NOT_A_FOLDER));
        }
        assert_eq!(init.remove(path, 3), Err(wrong(2)));
        assert_eq!(init.rename(path, "/new"), Err(NOT_A_FOLDER));
        assert_eq!(init.rename("/file", path), Err(NOT_A_FOLDER));
        assert_eq!(init.make_folder(path), Err(NOT_A_FOLDER));
        assert_eq!(init.make_link("x", path), Err(NOT_A_FOLDER));
        assert_eq!(init.read_link(path), Err(NOT_A_FOLDER));
        // These count before.
        assert_eq!(init.rename(path, "/none/x"), Err(Error::NotFound));
        assert_eq!(init.rename(path, "a:b"), Err(wrong(2)));
        assert_eq!(init.rename("/none", path), Err(Error::NotFound));
        assert_eq!(init.make_link("", path), Err(wrong(1)));
    }
    assert_eq!(init.names("/folder"), Ok(vec!["x".into()]));

    // It counts before the rights.
    let reader = world.child(20, &init, ("/", "/"), READ_ONLY);
    let path = "/to_folder/";
    assert_eq!(reader.remove(path, FILE), Err(NOT_A_FOLDER));
    assert_eq!(reader.rename(path, "/new"), Err(NOT_A_FOLDER));
    assert_eq!(reader.make_folder(path), Err(NOT_A_FOLDER));
    assert_eq!(reader.make_link("x", path), Err(NOT_A_FOLDER));
}

/// The same for the new path of `rename`, before all errors from step 3 of its list on.
#[test]
fn a_new_path_with_a_slash_behind_a_link_counts_before_the_rights() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/folder").unwrap();
    init.make_folder("/other").unwrap();
    init.fill("/bin/tool", b"");
    init.make_link("folder", "/link").unwrap();
    let results = [
        // The top folder, `/home` and `/tmp` themselves.
        init.rename("/", "/link/"),
        init.rename("/home", "/link/"),
        init.rename("/tmp", "/link/"),
        // Other places.
        init.rename("/bin/tool", "/link/"),
        // The same entry.
        init.rename("/link", "/link/"),
        // And without another mistake.
        init.rename("/other", "/link/"),
    ];
    assert_eq!(results, [Err(NOT_A_FOLDER); 6]);
    let reader = world.child(20, &init, ("/", "/"), READ_ONLY);
    assert_eq!(reader.rename("/other", "/link/"), Err(NOT_A_FOLDER));
}

/// A target that ends with `/` names a folder, as any path does.
#[test]
fn a_target_can_end_with_a_slash() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/folder").unwrap();
    init.fill("/file", b"");
    init.make_link("folder/", "/to_folder").unwrap();
    init.make_link("file/", "/to_file").unwrap();
    init.make_link("new/", "/to_new").unwrap();
    init.make_link("/", "/to_top").unwrap();
    // This one leads through two links, and the second one is not at the end of the target.
    init.make_link("to_folder/", "/twice").unwrap();
    assert_eq!(init.number_of("/to_folder"), init.number_of("/folder"));
    assert_eq!(init.number_of("/twice"), init.number_of("/folder"));
    assert_eq!(init.number_of("/to_top"), init.number_of("/"));
    assert_eq!(
        init.number_of("/to_top/to_top/home/../to_top"),
        init.number_of("/")
    );
    following_fails(&init, "/to_file", NOT_A_FOLDER);
    let make = init.open("/to_new", FOR_WRITING | MAKE);
    assert_eq!(make, Err(NOT_A_FOLDER));
    assert_eq!(init.look_up("/new"), Err(Error::NotFound));
    // The link itself is an ordinary one.
    assert_eq!(init.remove("/to_folder", FILE), Ok(()));
    assert_eq!(init.read_link("/to_file").unwrap(), b"file/");
}

/// "Whether it is a valid path is checked only when somebody follows it, and if it is none, that
/// is `NotFound`."
#[test]
fn a_target_need_not_be_a_path() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    let name = "n".repeat(253);
    let longest = "/".repeat(1_023) + "a";
    for target in ["a:b", "a/../:", &name, &"é".repeat(512)] {
        assert_eq!(init.make_link(target, "/link"), Ok(()));
        assert_eq!(init.read_link("/link").unwrap(), target.as_bytes());
        assert_eq!(
            init.look_at("/link", true).unwrap().size,
            target.len() as u64
        );
        following_fails(&init, "/link", Error::NotFound);
        following_fails(&init, "/link/x", Error::NotFound);
        let make = init.open("/link", FOR_WRITING | MAKE);
        assert_eq!(make, Err(Error::NotFound));
        assert_eq!(init.remove("/link", FILE), Ok(()));
    }
    // This one is a path, and as long as one can be.
    init.make_link(&longest, "/link").unwrap();
    assert_eq!(init.number_of("/link"), init.number_of("/a"));
    assert_eq!(init.read_link("/link").unwrap(), longest.as_bytes());
}

#[test]
fn errors_of_make_link_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 10);
    let init = world.init();
    init.make_folder("/folder").unwrap();
    init.fill("/file", b"");
    let make = |program: &Program<'_, '_>, target: &[u8], path: &str| {
        let words = program.put_both(target, path.as_bytes());
        program.tell(MAKE_LINK, &words)
    };
    // The buffer counts before the target, and the target before the path.
    let without = world.new_program(20, 1);
    assert_eq!(without.ask(MAKE_LINK, &[0, 0]), Err(Error::NotAllowed));
    let blind = world.program(21, 1);
    let long = [b'x'; 1_025];
    for target in [&b""[..], b"a\0", b"\xff", b"a/\xc3", &long] {
        for path in ["", "a:b", "/none/x", "/file/x", "/file", "/new"] {
            assert_eq!(make(&init, target, path), Err(wrong(1)));
            assert_eq!(make(&blind, target, path), Err(wrong(1)));
        }
    }
    for length in [1_025, 262_144, 262_145, 1 << 32, u64::MAX] {
        assert_eq!(init.ask(MAKE_LINK, &[length, 1]), Err(wrong(1)));
        assert_eq!(init.ask(MAKE_LINK, &[1, length]), Err(wrong(2)));
    }
    assert_eq!(make(&blind, b"x", "a:b"), Err(wrong(2)));
    assert_eq!(make(&blind, b"x", "/file"), Err(Error::NotAllowed));
    assert_eq!(make(&init, b"x", "/none/x"), Err(Error::NotFound));
    assert_eq!(make(&init, b"x", "/file/x"), Err(NOT_A_FOLDER));

    // What exists, then the `/`, then the rights, then the room.
    let reader = world.child(22, &init, ("/", "/"), READ_ONLY);
    let program = world.child(23, &init, ("/", "/"), READ_WRITE);
    while init.space_at("/").unwrap()[1] > 0 {
        let count = init.names("/home").unwrap().len();
        init.make_folder(&format!("/home/{count}")).unwrap();
    }
    for path in ["/", "/folder", "/folder/", "/file", "/home", "/bin"] {
        assert_eq!(make(&reader, b"x", path), Err(Error::AlreadyExists));
    }
    assert_eq!(make(&reader, b"x", "/new/"), Err(NOT_A_FOLDER));
    assert_eq!(make(&program, b"x", "/bin/new/"), Err(NOT_A_FOLDER));
    assert_eq!(make(&init, b"x", "/new/"), Err(NOT_A_FOLDER));
    assert_eq!(make(&reader, b"x", "/new"), Err(Error::NotAllowed));
    assert_eq!(make(&program, b"x", "/bin/new"), Err(Error::NotAllowed));
    assert_eq!(make(&program, b"x", "/new"), Err(FULL));
    assert_eq!(program.look_at("/new", true), Err(Error::NotFound));
    init.remove("/home/0", FOLDER_KIND).unwrap();
    assert_eq!(make(&program, b"x", "/new"), Ok(()));
}

#[test]
fn errors_of_read_link_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/file", b"");
    init.make_link("home", "/link").unwrap();
    for path in ["/", "/home", "/home/", "/file", "/link/.", "/link/../file"] {
        assert_eq!(init.read_link(path), Err(NOT_A_LINK), "{path}");
    }
    assert_eq!(init.read_link("/none"), Err(Error::NotFound));
    assert_eq!(init.read_link("/file/x"), Err(NOT_A_FOLDER));
    // Who may only read can do this.
    let reader = world.child(20, &init, ("/", "/"), READ_ONLY);
    assert_eq!(reader.read_link("/link").unwrap(), b"home");
    // Only the target is new in the buffer.
    init.put(&[b'#'; 100]);
    init.read_link("/link").unwrap();
    assert_eq!(init.get(4), b"home");
}

/// "So a link never leads out of what a program sees, whoever has made it."
#[test]
fn no_link_leads_out_of_the_top_folder() {
    let root = StandIn::root();
    let world = World::new(&root, 200);
    let init = world.init();
    for folder in ["/home/work", "/home/work/a", "/home/work/home"] {
        init.make_folder(folder).unwrap();
    }
    let secrets = [
        "/secret",
        "/home/secret",
        "/bin/secret",
        "/tmp/secret",
        "/home/work2",
    ];
    for path in secrets {
        init.fill(path, b"secret");
    }
    let targets = [
        "..",
        "../..",
        "../../../../..",
        "/..",
        "/../..",
        "/",
        "../secret",
        "../../secret",
        "../../../secret",
        "/../secret",
        "/home/secret",
        "/home/../../secret",
        "/bin/secret",
        "../../bin/secret",
        "../../tmp/secret",
        "../work2",
        "a/../../secret",
        "a/../../../secret",
        "/home/work/../secret",
    ];
    for (number, target) in targets.iter().enumerate() {
        for folder in ["/home/work", "/home/work/a"] {
            init.make_link(target, &format!("{folder}/{number}"))
                .unwrap();
        }
    }
    let inside: Vec<_> = ["/home/work", "/home/work/a", "/home/work/home"]
        .map(|path| init.number_of(path))
        .into();
    let program = world.child(20, &init, ("/home/work", "/home/work/a"), READ_WRITE);
    let mut found = 0;
    for number in 0..targets.len() {
        for start in ["", "/", "../", "/a/", "../a/"] {
            for end in [
                "",
                "/",
                "/..",
                "/../..",
                "/secret",
                "/../secret",
                "/bin",
                "/tmp",
            ] {
                let path = format!("{start}{number}{end}");
                let Ok([kind, _, _, number]) = program.look_up(&path) else {
                    // Nothing can be made out there either.
                    let _ = program.open(&path, FOR_WRITING | MAKE | EMPTY);
                    let _ = program.make_folder(&path);
                    continue;
                };
                // Those that the program itself has made here are inside too.
                let is_inside = inside.contains(&number)
                    || inside_numbers(&init, "/home/work").contains(&number);
                assert!(is_inside, "{path} leads out");
                assert!(kind == FOLDER_KIND || program.contents(&path).is_empty());
                found += 1;
            }
        }
    }
    assert!(found > 100, "{found}");
    // All is as it was out there.
    for path in secrets {
        assert_eq!(init.contents(path), b"secret");
    }
    assert_eq!(init.names("/tmp").unwrap(), ["secret"]);
    assert_eq!(init.names("/bin").unwrap(), ["secret"]);
    assert_eq!(init.names("/home").unwrap(), ["secret", "work", "work2"]);
    assert_eq!(init.names("/").unwrap(), ["bin", "home", "secret", "tmp"]);
}

/// Returns the numbers of all that is in a folder, on every level.
fn inside_numbers(program: &Program<'_, '_>, folder: &str) -> Vec<u64> {
    let mut numbers = Vec::new();
    for member in program.entries(folder).unwrap() {
        numbers.push(member.number);
        if member.kind == FOLDER_KIND {
            let name = String::from_utf8(member.name).unwrap();
            numbers.extend(inside_numbers(program, &format!("{folder}/{name}")));
        }
    }
    numbers
}

/// "A program that sees only `/home/work` can leave a link to `../secret` there. It leads this
/// program nowhere, but a program that sees all of `/home` gets there."
#[test]
fn where_a_link_leads_depends_on_who_follows_it() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/home/work").unwrap();
    init.fill("/home/secret", b"secret");
    init.fill("/top", b"of init");
    let small = world.child(20, &init, ("/home/work", "/home/work"), READ_WRITE);
    let large = world.child(21, &init, ("/home", "/home"), READ_WRITE);
    small.make_link("../secret", "link").unwrap();
    small.make_link("/top", "absolute").unwrap();
    assert_eq!(small.look_up("link"), Err(Error::NotFound));
    assert_eq!(large.contents("work/link"), b"secret");
    assert_eq!(init.contents("/home/work/link"), b"secret");
    // `/top` is another file for each of them.
    small.fill("top", b"of small");
    large.fill("top", b"of large");
    assert_eq!(small.contents("absolute"), b"of small");
    assert_eq!(large.contents("work/absolute"), b"of large");
    assert_eq!(init.contents("/home/work/absolute"), b"of init");
    // And everybody reads the same target.
    assert_eq!(
        small.read_link("absolute"),
        init.read_link("/home/work/absolute")
    );
}

/// "`set_folder` and `admit_to` follow all links first, and remember where they lead."
#[test]
fn a_remembered_folder_is_never_a_link() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    for folder in ["/a", "/a/b", "/a/b/c", "/z"] {
        init.make_folder(folder).unwrap();
        init.fill(&format!("{folder}/f"), folder.as_bytes());
    }
    init.make_link("a", "/link").unwrap();
    init.make_link("../b/c", "/a/b/deep").unwrap();
    assert_eq!(init.set_folder("/link/b"), Ok(()));
    assert_eq!(init.folder().unwrap(), "/a/b");
    assert_eq!(init.set_folder("deep"), Ok(()));
    assert_eq!(init.folder().unwrap(), "/a/b/c");
    let program = world.child(20, &init, ("/link", "/link/b/deep"), READ_WRITE);
    assert_eq!(program.folder().unwrap(), "/b/c");
    assert_eq!(program.contents("/f"), b"/a");
    // Whether one lies in the other counts for where they lead.
    let result = init.let_into(21, "/link", "/z", READ_ONLY);
    assert_eq!(result, Err(wrong(3)));
    init.make_link("/z", "/a/out").unwrap();
    let result = init.let_into(21, "/a", "/a/out", READ_ONLY);
    assert_eq!(result, Err(wrong(3)));
    init.make_link("/a/b", "/in").unwrap();
    assert_eq!(init.let_into(21, "/a", "/in", READ_ONLY), Ok(()));

    // Another link of this name changes nothing.
    init.remove("/link", FILE).unwrap();
    init.make_link("z", "/link").unwrap();
    assert_eq!(program.contents("/f"), b"/a");
    assert_eq!(program.contents("f"), b"/a/b/c");

    // "If somebody replaces a part of a remembered path by a link later, the program gets
    // `NotFound`", also if the link leads to the same folder.
    init.rename("/a/b", "/a/moved").unwrap();
    init.make_link("moved", "/a/b").unwrap();
    assert_eq!(init.contents("/a/b/c/f"), b"/a/b/c");
    assert_eq!(program.folder().unwrap(), "/b/c");
    for path in ["f", ".", "..", "../../f", "x"] {
        assert_eq!(program.look_up(path), Err(Error::NotFound), "{path}");
    }
    assert_eq!(init.look_up("f"), Err(Error::NotFound));
    assert_eq!(program.make_folder("new"), Err(Error::NotFound));
    assert_eq!(program.contents("/f"), b"/a");
    assert_eq!(program.contents("/b/c/f"), b"/a/b/c");
    // The same for the top folder.
    init.rename("/a", "/old").unwrap();
    init.make_link("old", "/a").unwrap();
    for path in ["/", "/f", "/moved/c/f", "f"] {
        assert_eq!(program.look_up(path), Err(Error::NotFound), "{path}");
    }
    // And as soon as the folders are back, all is as before.
    init.remove("/a", FILE).unwrap();
    init.rename("/old", "/a").unwrap();
    init.remove("/a/b", FILE).unwrap();
    init.rename("/a/moved", "/a/b").unwrap();
    assert_eq!(program.contents("f"), b"/a/b/c");
}

#[test]
fn a_link_is_renamed_and_removed_itself() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.make_folder("/a/b").unwrap();
    init.fill("/a/x", b"abc");
    init.fill("/x", b"other");
    init.make_link("x", "/a/link").unwrap();
    init.make_link("b", "/a/folder").unwrap();
    let number = init.look_at("/a/link", true).unwrap().number;
    assert_eq!(init.contents("/a/link"), b"abc");
    assert_eq!(init.rename("/a/link", "/link"), Ok(()));
    let now = init.look_at("/link", true).unwrap();
    assert_eq!((now.number, now.kind), (number, LINK));
    // The target starts in the folder that holds the link now.
    assert_eq!(init.contents("/link"), b"other");
    // The new path means a link itself too, and what it leads to stays.
    init.fill("/new", b"new");
    assert_eq!(init.rename("/new", "/link"), Ok(()));
    assert_eq!(init.contents("/link"), b"new");
    assert_eq!(init.contents("/x"), b"other");
    assert_eq!(init.look_at("/link", true).unwrap().kind, FILE);
    // A link replaces a file or a link, as a file does.
    init.make_link("x", "/one").unwrap();
    assert_eq!(init.rename("/one", "/link"), Ok(()));
    init.make_link("/none", "/two").unwrap();
    assert_eq!(init.rename("/two", "/link"), Ok(()));
    assert_eq!(init.read_link("/link").unwrap(), b"/none");
    assert_eq!(init.rename("/link", "/link"), Ok(()));
    assert_eq!(init.rename("/link", "/./a/../link"), Ok(()));

    // "A link counts as a file, here and below."
    assert_eq!(init.rename("/link", "/a/b"), Err(IS_A_FOLDER));
    assert_eq!(init.rename("/a/b", "/link"), Err(NOT_A_FOLDER));
    assert_eq!(init.rename("/a/b", "/a/folder"), Err(NOT_A_FOLDER));
    assert_eq!(init.rename("/a", "/a/folder"), Err(wrong(2)));
    assert_eq!(init.rename("/a", "/a/folder/x"), Err(wrong(2)));
    assert_eq!(init.rename("/link", "/new/"), Err(NOT_A_FOLDER));
    assert_eq!(init.remove("/link", FOLDER_KIND), Err(NOT_A_FOLDER));
    assert_eq!(init.remove("/a/folder", FOLDER_KIND), Err(NOT_A_FOLDER));
    assert_eq!(init.remove("/a/folder", FILE), Ok(()));
    assert_eq!(init.names("/a/b"), Ok(vec![]));
    assert_eq!(init.remove("/link", FILE), Ok(()));
    assert_eq!(init.look_at("/link", true), Err(Error::NotFound));
    // A link is something in a folder.
    init.make_link("x", "/a/b/last").unwrap();
    assert_eq!(init.remove("/a/b", FOLDER_KIND), Err(NOT_EMPTY));
    init.make_folder("/empty").unwrap();
    assert_eq!(init.rename("/empty", "/a/b"), Err(NOT_EMPTY));
    // It moves with its folder.
    assert_eq!(init.rename("/a/b", "/b"), Ok(()));
    init.fill("/b/x", b"last");
    assert_eq!(init.contents("/b/last"), b"last");
}

/// The program of `open` can choose with 64 and 32.
#[test]
fn open_follows_a_link_or_not() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/file", b"abc");
    init.make_link("file", "/link").unwrap();
    init.make_link("home", "/folder").unwrap();
    init.make_link("none", "/nowhere").unwrap();
    init.make_link("/", "/in").unwrap();
    // "It names a link, and `how` has 64 but not 32: `TooManyLinks`."
    for how in [
        FOR_READING,
        FOR_WRITING | EMPTY,
        FOR_WRITING | MAKE,
        FOR_WRITING | AT_THE_END,
    ] {
        for path in ["/link", "/folder", "/nowhere", "/in/link"] {
            let opened = init.open(path, how | DO_NOT_FOLLOW);
            assert_eq!(opened, Err(TOO_MANY_LINKS), "{how} {path}");
        }
        // Only the end of the path matters.
        let (stream, _) = init.open("/in/file", how | DO_NOT_FOLLOW).unwrap();
        init.close(stream).unwrap();
    }
    // "With 32, a link at the end is not followed, and counts as something that exists."
    for how in [0, DO_NOT_FOLLOW, EMPTY] {
        let how = how | FOR_WRITING | MAKE | MUST_BE_NEW;
        for path in ["/link", "/folder", "/nowhere"] {
            assert_eq!(init.open(path, how), Err(Error::AlreadyExists), "{how}");
        }
        assert!(init.open(&format!("/in/new{how}"), how).is_ok());
    }
    assert_eq!(init.look_up("/none"), Err(Error::NotFound));
    // Before that comes only the path, and after that all the rest.
    let reader = world.child(20, &init, ("/", "/"), READ_ONLY);
    let write = FOR_WRITING | DO_NOT_FOLLOW;
    assert_eq!(reader.open("/link", write), Err(TOO_MANY_LINKS));
    assert_eq!(reader.open("/none/link", write), Err(Error::NotFound));
    assert_eq!(reader.open("/file", write), Err(Error::NotAllowed));
    assert_eq!(reader.open("/link", 64), Err(wrong(2)));
    // Without either bit, it is the target that counts.
    assert_eq!(init.open("/folder", FOR_READING), Err(IS_A_FOLDER));
    assert_eq!(
        init.kind(init.open("/link", 1).unwrap().0).unwrap().1,
        init.number_of("/file")
    );
}

/// "`list` leaves links out."
#[test]
fn only_entries_shows_links() {
    let root = StandIn::root();
    let world = World::new(&root, 2_000);
    let init = world.init();
    init.make_folder("/f").unwrap();
    init.make_link("/home", "/f/b").unwrap();
    assert_eq!(init.list_once("/f", ""), Ok((vec![], false)));
    init.fill("/f/a", b"12");
    init.make_folder("/f/c").unwrap();
    init.make_link("x", "/f/d").unwrap();
    assert_eq!(init.names("/f").unwrap(), ["a", "c"]);
    // Nothing that `list` would return follows behind `c`.
    let (items, more) = init.list_once("/f", "b").unwrap();
    assert_eq!((items.len(), more), (1, false));
    let found = init.entries("/f").unwrap();
    let found: Vec<_> = found
        .iter()
        .map(|member| (&member.name[..], member.kind, member.size))
        .collect();
    let expected = [
        (&b"a"[..], FILE, 2),
        (b"b", LINK, 5),
        (b"c", FOLDER_KIND, 0),
        (b"d", LINK, 1),
    ];
    assert_eq!(found, expected);
    // More links than one buffer holds, and something behind them.
    for number in 0..1_000 {
        init.make_link("x", &format!("/home/{number:0>250}"))
            .unwrap();
    }
    init.fill("/home/z", b"");
    assert_eq!(init.names("/home").unwrap(), ["z"]);
    assert_eq!(init.entries("/home").unwrap().len(), 1_001);
}

/// "Links can be on the disk, in `/tmp`, in `/bin` and in `/usr`", and lead from each to each.
#[test]
fn links_lead_from_place_to_place() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/usr").unwrap();
    let places = [("/home", MAIN), ("/bin", BIN), ("/usr", USR), ("/tmp", TMP)];
    for (folder, _) in places {
        init.fill(&format!("{folder}/f"), folder.as_bytes());
    }
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    for (from, from_place) in places {
        for (to, to_place) in places {
            let link = format!("{from}/to{to_place}");
            init.make_link(&format!("..{to}/f"), &link).unwrap();
            assert_eq!(program.contents(&link), to.as_bytes());
            let itself = program.look_at(&link, true).unwrap();
            assert_eq!((itself.kind, itself.place), (LINK, from_place));
            let target = program.look_at(&link, false).unwrap();
            assert_eq!((target.kind, target.place), (FILE, to_place));
            assert_eq!(program.space_at(&link).unwrap()[2], to_place);
            // Who may change something is a question of the place where it is.
            let is_open = |place| [MAIN, TMP].contains(&place);
            assert_eq!(itself.may_change, is_open(from_place));
            assert_eq!(target.may_change, is_open(to_place));
            let refused = Err(Error::NotAllowed);
            let expected = if is_open(to_place) { Ok(()) } else { refused };
            assert_eq!(program.open(&link, FOR_WRITING).map(drop), expected);
            assert_eq!(program.set_time(&link, 5, 5), expected);
            let expected = if is_open(from_place) { Ok(()) } else { refused };
            assert_eq!(program.set_time_itself(&link, 6, 6), expected);
            assert_eq!(
                program.make_link("x", &format!("{from}/new{to_place}")),
                expected
            );
            // A link itself cannot change its place.
            let moved = init.rename(&link, &format!("{to}/moved"));
            let expected = match (from_place, to_place) {
                (from, to) if from == to => Ok(()),
                (BIN | USR, _) | (_, BIN | USR) => refused,
                _ => Err(OTHER_PLACE),
            };
            assert_eq!(moved, expected, "{link} {to}");
            if moved.is_ok() {
                init.rename(&format!("{to}/moved"), &link).unwrap();
            }
            assert_eq!(program.remove(&link, FILE).is_ok(), is_open(from_place));
        }
    }
}

#[test]
fn a_link_has_a_number_and_times_of_its_own() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.fill("/a/f", b"abc");
    let target = init.look_at("/a/f", true).unwrap();
    world.clock.set_exactly(2_000, 123_456_789);
    init.make_link("f", "/a/link").unwrap();
    let link = init.look_at("/a/link", true).unwrap();
    assert_eq!(link.time, (2_000, 123_456_789));
    assert_eq!((link.kind, link.size), (LINK, 1));
    assert_ne!(link.number, target.number);
    // It was added to the folder, and nothing happened to the target.
    assert_eq!(
        init.look_at("/a", false).unwrap().time,
        (2_000, 123_456_789)
    );
    assert_eq!(init.look_at("/a/link", false).unwrap(), target);
    // Whoever writes through the link changes the target.
    world.clock.set(3_000);
    init.fill("/a/link", b"new");
    assert_eq!(init.look_at("/a/link", true).unwrap(), link);
    assert_eq!(init.look_at("/a/f", true).unwrap().time, (3_000, 0));
    // "The time of both folders changes, and not that of what is renamed."
    world.clock.set(4_000);
    init.rename("/a/link", "/link").unwrap();
    assert_eq!(init.look_at("/link", true).unwrap(), link);
    assert_eq!([init.time_of("/a"), init.time_of("/")], [4_000; 2]);
    world.clock.set(5_000);
    init.remove("/link", FILE).unwrap();
    assert_eq!(init.time_of("/"), 5_000);
}

/// "A folder counts as 1, also `/`, and so does a link."
#[test]
fn a_link_needs_one_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.expect_free(100, 98);
    let target = "x".repeat(1_024);
    init.make_link(&target, "/link").unwrap();
    init.expect_free(100, 97);
    init.make_link("x", "/bin/link").unwrap();
    init.make_link("x", "/tmp/link").unwrap();
    init.expect_free(100, 97);
    init.remove("/link", FILE).unwrap();
    init.expect_free(100, 98);
}

/// "The whole path is too long" also counts for where a link leads.
#[test]
fn a_link_makes_no_path_longer_than_4096_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let name = "n".repeat(252);
    for _ in 0..16 {
        init.make_folder(&name).unwrap();
        init.set_folder(&name).unwrap();
    }
    init.make_link(&"m".repeat(47), "fits").unwrap();
    init.make_link(&"m".repeat(48), "long").unwrap();
    init.make_link(".", "/top").unwrap();
    let make = FOR_WRITING | MAKE;
    assert_eq!(init.open("long", make), Err(PATH_TOO_LONG));
    assert_eq!(init.look_up("long"), Err(PATH_TOO_LONG));
    assert!(init.open("fits", make).is_ok());
    // How a path is written does not matter, only where it leads.
    assert!(init.look_up("/top/top/top").is_ok());
}

/// "At most 1,024 names, together with those in the targets of links."
#[test]
fn a_way_has_at_most_1024_names() {
    let root = StandIn::root();
    let world = World::new(&root, 200);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.fill("/f", b"abc");
    // The target has 200 names, and leads back to the top.
    init.make_link(&"a/../".repeat(100), "/x").unwrap();
    assert_eq!(init.contents("/x/f"), b"abc");
    // The link itself is a name too, so these are 5 * 201 + 18 + 1.
    let way = format!("/x/x/x/x/x/{}", "./".repeat(18));
    assert_eq!(init.contents(&format!("{way}f")), b"abc");
    following_fails(&init, &format!("{way}./f"), TOO_MANY_LINKS);
    following_fails(&init, "/x/x/x/x/x/x", TOO_MANY_LINKS);
}
