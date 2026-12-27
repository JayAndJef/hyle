//! The examples of both pages, step by step.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn the_example_of_the_page_about_files_works() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let program = world.child(20, &init, ("/", "/home"), READ_WRITE);

    program.put(b"work");
    assert_eq!(program.ask(MAKE_FOLDER, &[4]), Ok([0; 4]));
    program.put(b"work/a.txt");
    let [stream, size, 0, 0] = program.ask(OPEN, &[10, 10]).unwrap() else {
        panic!("words that are not used must be 0");
    };
    assert_eq!(size, 0);
    program.put(b"hello");
    assert_eq!(program.ask(WRITE, &[stream, 5]), Ok([5, 0, 0, 0]));
    program.put(b"work");
    let not_empty = Err(protocol::files::NOT_EMPTY);
    assert_eq!(program.ask(REMOVE, &[4, 2]), not_empty);
    program.put(b"work/a.txtb.txt");
    assert_eq!(program.ask(RENAME, &[10, 5]), Ok([0; 4]));
    program.put(b"!");
    assert_eq!(program.ask(WRITE, &[stream, 1]), Ok([1, 0, 0, 0]));
    program.put(b"/home/b.txt");
    let [kind, size, time, number] = program.ask(LOOK_UP, &[11]).unwrap();
    assert_eq!((kind, size, time), (1, 6, START));
    assert_eq!(program.kind(stream), Ok((FOR_WRITING, number)));
    program.put(b"/");
    assert_eq!(program.ask(LIST, &[1, 0]), Ok([64, 0, 0, 0]));
    let items = items(&program.get(64));
    let found: Vec<_> = items
        .iter()
        .map(|item| (&item.name[..], item.kind))
        .collect();
    assert_eq!(
        found,
        [(&b"bin"[..], 2), (&b"home"[..], 2), (&b"tmp"[..], 2)]
    );
}

/// The table in "What a program sees".
#[test]
fn the_example_of_a_program_with_a_top_folder_works() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let creator = world.child(20, &init, ("/", "/"), READ_WRITE);
    for folder in ["/home/work", "/home/work/a"] {
        assert_eq!(creator.make_folder(folder), Ok(()));
    }
    creator.fill("/home/work/a/x", b"1");
    creator.fill("/home/work/x", b"2");
    creator.fill("/home/x", b"outside");
    let view = ("/home/work", "/home/work/a");
    let program = world.child(31, &creator, view, READ_ONLY);

    for (path, contents) in [("x", b"1"), ("/x", b"2"), ("../../../x", b"2")] {
        assert_eq!(program.contents(path), contents, "{path}");
    }
    assert_eq!(program.look_up("/home/work/x"), Err(Error::NotFound));
    let stranger = creator.open("/home/work/new", FOR_WRITING | MAKE);
    assert!(stranger.is_ok());
    assert_eq!(
        program.open("new", FOR_WRITING | MAKE),
        Err(Error::NotAllowed)
    );
}

/// The steps in which the file server takes part. The terminal has tests of its own.
#[test]
fn the_example_of_the_page_about_streams_works() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let shell = world.child(20, &init, ("/", "/home"), READ_WRITE);
    let before = shell.free(100);

    let (stream, _) = shell.open("a.txt", FOR_WRITING | MAKE | EMPTY).unwrap();
    assert_eq!(shell.let_in(stream, 31), Ok(()));
    assert_eq!(shell.close(stream), Ok(()));
    let ls = world.program(31, 20);
    assert_eq!(ls.write(stream, b"twelve bytes"), Ok(12));
    let other = world.program(32, 20);
    other.put(b"!");
    assert_eq!(other.ask(WRITE, &[stream, 1]), Err(Error::NotFound));
    world.end(31);
    assert_eq!(shell.take_back(31), Ok(()));
    assert_eq!(shell.contents("a.txt"), b"twelve bytes");

    // The stream has ended with program 31. Otherwise the file would still count.
    assert_eq!(shell.remove("a.txt", FILE), Ok(()));
    shell.expect_free(100, before);
}
