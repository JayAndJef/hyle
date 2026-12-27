//! What a program sees: `admit_to`, `set_folder` and `folder`.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use protocol::Error;
use protocol::files::{NOT_A_FOLDER, NOT_EMPTY};
use runtime::stand_in::StandIn;

use crate::common::*;

/// The numbers of programs that never do anything, to have admissions for them.
const NOBODY: u64 = 500;

/// Makes `/home/work` with the folder `a` and the file `x`, for the tests below.
fn make_work(program: &Program<'_, '_>) {
    for folder in ["/home/work", "/home/work/a"] {
        program.make_folder(folder).unwrap();
    }
    program.fill("/home/work/x", b"in work");
}

#[test]
fn without_an_admission_a_program_sees_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let blind = world.program(20, 1);
    for path in ["/", ".", "/home", "home", "missing", "/bin/x"] {
        assert_eq!(blind.look_up(path), Err(Error::NotAllowed));
        assert_eq!(blind.names(path), Err(Error::NotAllowed));
        assert_eq!(blind.open(path, FOR_READING), Err(Error::NotAllowed));
        assert_eq!(blind.open(path, FOR_WRITING | MAKE), Err(Error::NotAllowed));
        assert_eq!(blind.make_folder(path), Err(Error::NotAllowed));
        assert_eq!(blind.remove(path, FILE), Err(Error::NotAllowed));
        assert_eq!(blind.rename(path, path), Err(Error::NotAllowed));
        assert_eq!(blind.set_folder(path), Err(Error::NotAllowed));
        let passed_on = blind.let_into(NOBODY, path, path, READ_ONLY);
        assert_eq!(passed_on, Err(Error::NotAllowed));
    }
    assert_eq!(blind.folder(), Err(Error::NotAllowed));
    // `space` has no errors.
    blind.expect_free(100, init.free(100));

    // It can still use streams.
    init.fill("/home/a", b"text");
    let (stream, _) = init.open("/home/a", FOR_READING | FOR_WRITING).unwrap();
    init.let_in(stream, 20).unwrap();
    assert_eq!(blind.read_all(stream), b"text");
    assert_eq!(blind.write_all(stream, b"!"), Ok(()));
    assert_eq!(blind.move_to(stream, 0), Ok(5));
    assert_eq!(blind.look_up("/home/a"), Err(Error::NotAllowed));
}

#[test]
fn init_sees_everything() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    assert_eq!(
        init.names("/"),
        Ok(["bin", "home", "tmp"].map(String::from).into())
    );
    assert_eq!(init.names("/bin"), Ok(vec![]));
    assert_eq!(init.names("/home"), Ok(vec![]));
    init.fill("/bin/tool", b"code");

    // Nobody has created `init`, so nobody can change what it sees.
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    assert_eq!(program.let_into(1, "/home", "/home", READ_ONLY), Ok(()));
    assert_eq!(init.contents("/bin/tool"), b"code");
    assert_eq!(init.make_folder("/bin/folder"), Ok(()));
}

#[test]
fn only_the_creator_counts() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    let creator = world.child(20, &init, ("/home/work", "/home/work"), READ_ONLY);
    let stranger = world.child(21, &init, ("/", "/"), READ_WRITE);

    // The stranger guesses the next number. The creator of the creator is a stranger too.
    assert_eq!(stranger.let_into(31, "/", "/", READ_WRITE), Ok(()));
    assert_eq!(init.let_into(31, "/", "/", READ_WRITE), Ok(()));
    let blind = world.program(31, 20);
    assert_eq!(blind.folder(), Err(Error::NotAllowed));

    // With one from the creator, the others do not count either, also if they come later.
    assert_eq!(creator.let_into(32, "/a", "/a", READ_ONLY), Ok(()));
    assert_eq!(stranger.let_into(32, "/", "/", READ_WRITE), Ok(()));
    let program = world.program(32, 20);
    assert_eq!(program.number_of("/"), init.number_of("/home/work/a"));
    assert_eq!(program.make_folder("b"), Err(Error::NotAllowed));

    // The others are forgotten, and do not wait any more.
    assert_eq!(stranger.let_into(32, "/", "/", READ_WRITE), Ok(()));
    assert_eq!(program.names("/"), Ok(vec![]));
}

#[test]
fn nobody_can_pass_on_more_than_they_have() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    let writer = world.child(20, &init, ("/home/work", "/home/work"), READ_WRITE);
    let reader = world.child(21, &writer, ("/a", "/a"), READ_ONLY);
    let too_much = reader.let_into(NOBODY, "/", "/", READ_WRITE);
    assert_eq!(too_much, Err(Error::NotAllowed));

    // `/` and `..` lead to its own top folder at most.
    let last = world.child(22, &reader, ("/../..", ".."), READ_ONLY);
    assert_eq!(last.number_of("/.."), init.number_of("/home/work/a"));
    assert_eq!(last.make_folder("new"), Err(Error::NotAllowed));

    // Who may write can also pass on less.
    let careful = world.child(23, &writer, (".", "a"), READ_ONLY);
    assert_eq!(careful.contents("../x"), b"in work");
    assert_eq!(careful.folder(), Ok("/a".into()));
    let changed = careful.open("/x", FOR_WRITING);
    assert_eq!(changed, Err(Error::NotAllowed));
}

#[test]
fn the_top_folder_is_the_end() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    init.fill("/home/secret", b"");
    // Its name begins like that of the top folder.
    init.make_folder("/home/work2").unwrap();
    let program = world.child(20, &init, ("/home/work", "/home/work/a"), READ_WRITE);
    let top = init.number_of("/home/work");
    let ways = [
        "/",
        "..",
        "../..",
        "/..",
        "/../..",
        "../../../..",
        "/a/../..",
        "a/../../../..",
    ];
    program.make_folder("a").unwrap();
    for path in ways {
        assert_eq!(program.number_of(path), top, "{path}");
    }
    let outside = [
        "../secret",
        "../../secret",
        "/../secret",
        "/home/secret",
        "/../work2",
        "/work",
    ];
    for path in outside {
        assert_eq!(program.look_up(path), Err(Error::NotFound), "{path}");
    }
    // What it makes "outside" is inside.
    program.fill("/../../new", b"inside");
    assert_eq!(init.contents("/home/work/new"), b"inside");
    assert_eq!(init.names("/home").unwrap(), ["secret", "work", "work2"]);
}

#[test]
fn who_may_only_read_changes_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    init.make_folder("/home/work/empty").unwrap();
    let reader = world.child(20, &init, ("/home/work", "/home/work"), READ_ONLY);
    let free = init.free(100);

    assert_eq!(reader.contents("x"), b"in work");
    assert_eq!(reader.names("/").unwrap(), ["a", "empty", "x"]);
    assert_eq!(reader.set_folder("a"), Ok(()));
    assert_eq!(reader.set_folder("/"), Ok(()));
    let ways = [
        FOR_WRITING,
        FOR_WRITING | FOR_READING,
        FOR_WRITING | AT_THE_END,
        FOR_WRITING | EMPTY,
        FOR_WRITING | MAKE,
    ];
    for how in ways {
        assert_eq!(reader.open("x", how), Err(Error::NotAllowed));
    }
    for how in [FOR_WRITING | MAKE, FOR_WRITING | MAKE | MUST_BE_NEW] {
        assert_eq!(reader.open("new", how), Err(Error::NotAllowed));
    }
    assert_eq!(reader.make_folder("new"), Err(Error::NotAllowed));
    assert_eq!(reader.remove("x", FILE), Err(Error::NotAllowed));
    assert_eq!(reader.remove("empty", FOLDER_KIND), Err(Error::NotAllowed));
    assert_eq!(reader.rename("x", "y"), Err(Error::NotAllowed));
    // That counts before it matters that nothing would change.
    assert_eq!(reader.rename("x", "x"), Err(Error::NotAllowed));

    assert_eq!(init.contents("/home/work/x"), b"in work");
    assert_eq!(init.names("/home/work").unwrap(), ["a", "empty", "x"]);
    init.expect_free(100, free);
}

#[test]
fn only_init_can_change_bin() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/bin/tool", b"code");
    init.make_folder("/bin/folder").unwrap();
    // It is not the top folder that counts, but the place in the tree.
    for (number, top, prefix) in [(20, "/", "/bin"), (21, "/bin", "")] {
        let program = world.child(number, &init, (top, top), READ_WRITE);
        let path = |name: &str| format!("{prefix}/{name}");
        assert_eq!(program.contents(&path("tool")), b"code");
        assert_eq!(
            program.open(&path("tool"), FOR_WRITING),
            Err(Error::NotAllowed)
        );
        assert_eq!(
            program.open(&path("new"), FOR_WRITING | MAKE),
            Err(Error::NotAllowed)
        );
        assert_eq!(program.make_folder(&path("new")), Err(Error::NotAllowed));
        assert_eq!(
            program.make_folder(&path("folder/new")),
            Err(Error::NotAllowed)
        );
        assert_eq!(program.remove(&path("tool"), FILE), Err(Error::NotAllowed));
        assert_eq!(
            program.remove(&path("folder"), FOLDER_KIND),
            Err(Error::NotAllowed)
        );
        assert_eq!(
            program.rename(&path("tool"), &path("other")),
            Err(Error::NotAllowed)
        );
    }
    let program = world.child(22, &init, ("/", "/"), READ_WRITE);
    program.fill("/home/mine", b"");
    assert_eq!(
        program.rename("/home/mine", "/bin/mine"),
        Err(Error::NotAllowed)
    );
    assert_eq!(
        program.rename("/bin/tool", "/home/tool"),
        Err(Error::NotAllowed)
    );
    assert_eq!(program.rename("/bin", "/home/bin"), Err(Error::NotAllowed));
    assert_eq!(program.remove("/bin", FOLDER_KIND), Err(Error::NotAllowed));
    // A folder whose name only begins like that is another one.
    assert_eq!(program.make_folder("/bin2"), Ok(()));
    assert_eq!(program.make_folder("/bin2/bin"), Ok(()));

    // `init` can do all of that, also with `/bin` itself.
    assert_eq!(init.rename("/bin/tool", "/bin/folder/tool"), Ok(()));
    assert_eq!(init.remove("/bin/folder/tool", FILE), Ok(()));
    assert_eq!(init.remove("/bin", FOLDER_KIND), Err(NOT_EMPTY));
    assert_eq!(init.remove("/bin/folder", FOLDER_KIND), Ok(()));
    assert_eq!(init.remove("/bin", FOLDER_KIND), Ok(()));
    // The place still belongs to `init`.
    assert_eq!(program.make_folder("/bin"), Err(Error::NotAllowed));
    assert_eq!(program.rename("/bin2", "/bin"), Err(Error::NotAllowed));
    // Nothing can move there in one step, also not for `init`.
    assert_eq!(init.rename("/bin2", "/bin"), Err(Error::NotAllowed));
    assert_eq!(init.make_folder("/bin"), Ok(()));
    assert_eq!(init.make_folder("/bin/bin"), Ok(()));
    assert_eq!(init.rename("/bin", "/bin3"), Err(Error::NotAllowed));
    assert_eq!(init.rename("/bin/bin", "/home/bin"), Err(Error::NotAllowed));
    assert_eq!(
        program.remove("/bin/bin", FOLDER_KIND),
        Err(Error::NotAllowed)
    );
}

#[test]
fn a_later_admission_replaces_what_a_program_sees() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    let program = world.child(20, &init, ("/", "/home"), READ_WRITE);
    assert_eq!(program.set_folder("/home/work"), Ok(()));
    // Both the folders and the rights, from its next request on.
    assert_eq!(
        init.let_into(20, "/home/work", "/home/work/a", READ_ONLY),
        Ok(())
    );
    assert_eq!(program.folder(), Ok("/a".into()));
    assert_eq!(program.make_folder("/new"), Err(Error::NotAllowed));
    assert_eq!(program.look_up("/home"), Err(Error::NotFound));
    // It can also get more again.
    assert_eq!(init.let_into(20, "/", "/", READ_WRITE), Ok(()));
    assert_eq!(program.make_folder("/home/new"), Ok(()));

    // Before it is used, a second one replaces the first.
    assert_eq!(init.let_into(21, "/", "/", READ_WRITE), Ok(()));
    assert_eq!(
        init.let_into(21, "/home/work", "/home/work", READ_ONLY),
        Ok(())
    );
    let other = world.program(21, 1);
    assert_eq!(other.names("/").unwrap(), ["a", "x"]);
    assert_eq!(other.make_folder("new"), Err(Error::NotAllowed));
}

/// "The server remembers both folders as text."
#[test]
fn a_folder_that_gets_another_name_is_not_found() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    let view = ("/home/work", "/home/work/a");
    let program = world.child(20, &init, view, READ_WRITE);

    // Only its current folder.
    init.rename("/home/work/a", "/home/work/b").unwrap();
    for path in ["x", ".", "..", "../x"] {
        assert_eq!(program.look_up(path), Err(Error::NotFound), "{path}");
    }
    assert_eq!(program.contents("/x"), b"in work");
    assert_eq!(program.folder(), Ok("/a".into()));
    init.rename("/home/work/b", "/home/work/a").unwrap();
    assert_eq!(program.contents("../x"), b"in work");

    // Its top folder.
    init.rename("/home/work", "/home/other").unwrap();
    for path in ["/", "/x", ".", "..", "x"] {
        assert_eq!(program.look_up(path), Err(Error::NotFound), "{path}");
        assert_eq!(program.make_folder(path), Err(Error::NotFound), "{path}");
        let made = program.open(path, FOR_WRITING | MAKE);
        assert_eq!(made, Err(Error::NotFound), "{path}");
    }
    assert_eq!(program.names("/"), Err(Error::NotFound));
    assert_eq!(program.folder(), Ok("/a".into()));

    // A new one with the old name.
    init.make_folder("/home/work").unwrap();
    init.fill("/home/work/x", b"new");
    assert_eq!(program.contents("/x"), b"new");
    assert_eq!(program.look_up("x"), Err(Error::NotFound));
    program.make_folder("/a").unwrap();
    assert_eq!(program.contents("../x"), b"new");
    assert_eq!(init.names("/home/work").unwrap(), ["a", "x"]);
}

#[test]
fn folders_can_change_between_an_admission_and_its_use() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    init.let_into(20, "/home/work", "/home/work", READ_WRITE)
        .unwrap();
    init.rename("/home/work", "/home/other").unwrap();
    let program = world.program(20, 1);
    assert_eq!(program.look_up("/x"), Err(Error::NotFound));
    init.make_folder("/home/work").unwrap();
    assert_eq!(program.names("/"), Ok(vec![]));
    // If a file takes the name, it is no folder on the way.
    init.remove("/home/work", FOLDER_KIND).unwrap();
    init.fill("/home/work", b"a file");
    assert_eq!(program.look_up("/x"), Err(NOT_A_FOLDER));
    assert_eq!(program.look_up("x"), Err(NOT_A_FOLDER));
    assert_eq!(program.names("/"), Err(NOT_A_FOLDER));
    assert_eq!(program.look_up("/"), Err(NOT_A_FOLDER));
}

#[test]
fn nobody_removes_their_own_top_folder_or_home() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/home/work").unwrap();
    let program = world.child(20, &init, ("/home/work", "/home/work"), READ_WRITE);
    for path in ["/", ".", "..", "//"] {
        assert_eq!(program.remove(path, FOLDER_KIND), Err(Error::NotAllowed));
        assert_eq!(program.rename(path, "/new"), Err(Error::NotAllowed));
        // The kind counts before.
        let as_file = program.remove(path, FILE);
        assert_eq!(as_file, Err(protocol::files::IS_A_FOLDER));
    }
    // That counts before it matters what is in it.
    program.fill("/x", b"");
    assert_eq!(program.remove("/", FOLDER_KIND), Err(Error::NotAllowed));
    assert_eq!(program.remove("/x", FILE), Ok(()));

    // Others see it as an ordinary folder.
    let other = world.child(21, &init, ("/", "/"), READ_WRITE);
    assert_eq!(other.remove("/home/work", FOLDER_KIND), Ok(()));
    for program in [&init, &other] {
        assert_eq!(program.remove("/", FOLDER_KIND), Err(Error::NotAllowed));
        assert_eq!(program.rename("/", "/new"), Err(Error::NotAllowed));
        assert_eq!(program.remove("/home", FOLDER_KIND), Err(Error::NotAllowed));
        assert_eq!(program.rename("/home", "/new"), Err(Error::NotAllowed));
        assert_eq!(program.rename("/home/.", "/home"), Err(Error::NotAllowed));
    }
}

#[test]
fn errors_of_admit_to_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    let view = ("/home/work", "/home/work");
    let program = world.child(20, &init, view, READ_ONLY);
    let without_buffer = world.new_program(21, 1);
    let ask = |program: &Program<'_, '_>, number, top: &str, current: &str, rights| {
        program.let_into(number, top, current, rights)
    };

    // 1. The program and the rights, before a missing buffer and the paths.
    for number in [0, 1 << 48, u64::MAX] {
        assert_eq!(
            ask(&without_buffer, number, "", "", READ_ONLY),
            Err(wrong(1))
        );
        assert_eq!(ask(&program, number, "", "", 2), Err(wrong(1)));
    }
    assert_eq!(ask(&program, 20, "", "", READ_ONLY), Err(wrong(1)));
    assert_eq!(ask(&without_buffer, 21, "", "", READ_ONLY), Err(wrong(1)));
    for rights in [0, 2, 4, 5, 7, u64::MAX] {
        assert_eq!(ask(&without_buffer, NOBODY, "", "", rights), Err(wrong(4)));
        assert_eq!(ask(&program, NOBODY, "", "", rights), Err(wrong(4)));
        // "Word 4 is not 1 or 3: 4. The program is the caller: 1."
        assert_eq!(ask(&program, 20, "", "", rights), Err(wrong(4)));
    }
    // 2. The paths.
    assert_eq!(
        ask(&without_buffer, NOBODY, "", "", READ_WRITE),
        Err(Error::NotAllowed)
    );
    assert_eq!(ask(&program, NOBODY, "", "", READ_WRITE), Err(wrong(2)));
    assert_eq!(ask(&program, NOBODY, "/", "", READ_WRITE), Err(wrong(3)));
    assert_eq!(
        ask(&program, NOBODY, "none", "/", READ_WRITE),
        Err(Error::NotFound)
    );
    assert_eq!(
        ask(&program, NOBODY, "/", "none", READ_WRITE),
        Err(Error::NotFound)
    );
    assert_eq!(
        ask(&program, NOBODY, "x", "/", READ_WRITE),
        Err(NOT_A_FOLDER)
    );
    assert_eq!(
        ask(&program, NOBODY, "/", "x", READ_WRITE),
        Err(NOT_A_FOLDER)
    );
    assert_eq!(
        ask(&program, NOBODY, "/", "x/", READ_WRITE),
        Err(NOT_A_FOLDER)
    );
    // 3. The current folder is not in the top folder.
    assert_eq!(ask(&program, NOBODY, "a", "/", READ_WRITE), Err(wrong(3)));
    // 4. The caller may only read.
    assert_eq!(
        ask(&program, NOBODY, "/", "a", READ_WRITE),
        Err(Error::NotAllowed)
    );
    assert_eq!(ask(&program, NOBODY, "/", "a", READ_ONLY), Ok(()));
    // The highest number is one that a program can have.
    assert_eq!(ask(&program, (1 << 48) - 1, "/", "/", READ_ONLY), Ok(()));
}

#[test]
fn a_folder_with_a_similar_name_is_not_in_the_top_folder() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    for folder in ["/a", "/ab", "/a/b"] {
        init.make_folder(folder).unwrap();
    }
    assert_eq!(init.let_into(NOBODY, "/a", "/ab", READ_ONLY), Err(wrong(3)));
    assert_eq!(
        init.let_into(NOBODY, "/a", "/a/..", READ_ONLY),
        Err(wrong(3))
    );
    assert_eq!(init.let_into(NOBODY, "/a", "/ab/../a/b", READ_ONLY), Ok(()));
    assert_eq!(init.let_into(NOBODY, "/a", "a//", READ_ONLY), Ok(()));
}

#[test]
fn a_program_can_have_256_admissions_waiting() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"");
    let program = world.child(20, &init, ("/", "/"), READ_ONLY);
    let (stream, _) = program.open("/a", FOR_READING).unwrap();
    // Those for streams count too.
    for number in 0..128 {
        assert_eq!(program.let_into(100 + number, "/", "/", READ_ONLY), Ok(()));
        assert_eq!(program.let_in(stream, 100 + number), Ok(()));
    }
    let full = Err(Error::LimitReached);
    assert_eq!(program.let_into(500, "/", "/", READ_ONLY), full);
    assert_eq!(program.let_in(stream, 500), full);
    // The other errors count before.
    assert_eq!(
        program.let_into(500, "/", "/", READ_WRITE),
        Err(Error::NotAllowed)
    );
    assert_eq!(program.let_in(stream + 100, 500), Err(Error::NotFound));
    // Each program has its own 256.
    assert_eq!(init.let_into(500, "/", "/", READ_ONLY), Ok(()));

    // Both kinds for one program end with one `take_back`.
    assert_eq!(program.take_back(100), Ok(()));
    assert_eq!(program.let_into(501, "/", "/", READ_ONLY), Ok(()));
    assert_eq!(program.let_in(stream, 502), Ok(()));
    assert_eq!(program.let_into(503, "/", "/", READ_ONLY), full);
    // One that is used does not wait any more.
    let child = world.program(101, 20);
    assert!(child.uses(stream));
    assert_eq!(program.let_into(504, "/", "/", READ_ONLY), Ok(()));
    assert_eq!(program.let_into(505, "/", "/", READ_ONLY), Ok(()));
    assert_eq!(program.let_into(506, "/", "/", READ_ONLY), full);
    // One that is forgotten does not wait either: program 102 has another creator.
    let stranger = world.program(102, 1);
    assert_eq!(stranger.folder(), Err(Error::NotAllowed));
    assert_eq!(program.let_into(506, "/", "/", READ_ONLY), Ok(()));
}

#[test]
fn take_back_ends_what_is_not_used() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.let_into(20, "/", "/", READ_WRITE).unwrap();
    assert_eq!(init.take_back(20), Ok(()));
    let blind = world.program(20, 1);
    assert_eq!(blind.folder(), Err(Error::NotAllowed));

    // What is used stays.
    let program = world.child(21, &init, ("/", "/home"), READ_WRITE);
    init.let_into(21, "/home", "/home", READ_ONLY).unwrap();
    assert_eq!(init.take_back(21), Ok(()));
    assert_eq!(program.folder(), Ok("/home".into()));

    // It ends only what the caller has given.
    init.let_into(22, "/", "/", READ_WRITE).unwrap();
    assert_eq!(program.take_back(22), Ok(()));
    assert_eq!(world.program(22, 1).folder(), Ok("/".into()));
}

#[test]
fn an_admission_ends_with_the_one_who_has_given_it() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let creator = world.child(20, &init, ("/", "/"), READ_WRITE);
    let used = world.child(31, &creator, ("/", "/home"), READ_WRITE);
    creator.let_into(32, "/", "/", READ_WRITE).unwrap();
    // The stand-in lets the programs 31 and 32 go on. In Hyle, they would end too.
    world.end(20);
    let late = world.program(32, 20);
    assert_eq!(late.folder(), Err(Error::NotAllowed));
    assert_eq!(used.folder(), Ok("/home".into()));
}

#[test]
fn set_folder_changes_where_paths_begin() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    let program = world.child(20, &init, ("/home/work", "/home/work"), READ_ONLY);
    let twin = world.child(21, &init, ("/home/work", "/home/work"), READ_ONLY);
    assert_eq!(program.folder(), Ok("/".into()));
    for (path, folder) in [
        ("a", "/a"),
        (".", "/a"),
        ("..//a/./", "/a"),
        ("..", "/"),
        ("..", "/"),
        ("/a/..//a/", "/a"),
        ("//", "/"),
    ] {
        assert_eq!(program.set_folder(path), Ok(()), "{path}");
        assert_eq!(program.folder(), Ok(folder.into()), "{path}");
    }
    // Each program has its own.
    program.set_folder("a").unwrap();
    assert_eq!(twin.folder(), Ok("/".into()));

    assert_eq!(program.set_folder("none"), Err(Error::NotFound));
    assert_eq!(program.set_folder("/x"), Err(NOT_A_FOLDER));
    assert_eq!(program.set_folder("/x/y"), Err(NOT_A_FOLDER));
    assert_eq!(program.folder(), Ok("/a".into()));

    // Without a buffer, `folder` cannot answer.
    init.let_into(22, "/", "/", READ_ONLY).unwrap();
    let without_buffer = world.new_program(22, 1);
    assert_eq!(without_buffer.folder(), Err(Error::NotAllowed));
}

#[test]
fn the_current_folder_can_be_removed() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/a").unwrap();
    init.set_folder("/a").unwrap();
    // By the program itself too.
    assert_eq!(init.remove(".", FOLDER_KIND), Ok(()));
    assert_eq!(init.folder(), Ok("/a".into()));
    assert_eq!(init.look_up("."), Err(Error::NotFound));
    assert_eq!(init.make_folder("b"), Err(Error::NotFound));
    assert_eq!(init.set_folder(".."), Err(Error::NotFound));
    assert_eq!(init.make_folder("/a"), Ok(()));
    assert_eq!(init.make_folder("b"), Ok(()));
    assert_eq!(init.names("/a").unwrap(), ["b"]);
}

/// "`.` is always the current folder of the caller, also if it does not exist any more."
#[test]
fn a_program_can_pass_on_a_current_folder_that_is_gone() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    make_work(&init);
    let program = world.child(20, &init, ("/home/work", "/home/work/a"), READ_ONLY);
    init.remove("/home/work/a", FOLDER_KIND).unwrap();
    assert_eq!(program.folder(), Ok("/a".into()));
    let child = world.child(21, &program, ("/", "."), READ_ONLY);
    assert_eq!(child.folder(), Ok("/a".into()));
    assert_eq!(child.look_up("."), Err(Error::NotFound));
    assert!(child.look_up("/").is_ok());
    // It gets no more than the caller has, and other mistakes count as before.
    assert_eq!(
        program.let_into(22, "/", ".", READ_WRITE),
        Err(Error::NotAllowed)
    );
    assert_eq!(
        program.let_into(22, "/", "a", READ_ONLY),
        Err(Error::NotFound)
    );
    init.make_folder("/home/work/b").unwrap();
    let result = program.let_into(22, "/b", ".", READ_ONLY);
    assert_eq!(result, Err(wrong(3)));
    // If somebody makes the folder again, both see it.
    init.make_folder("/home/work/a").unwrap();
    assert!(child.look_up(".").is_ok());
}
