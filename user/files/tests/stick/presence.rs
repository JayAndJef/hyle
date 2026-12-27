//! When there is a `/usb`, and what happens when it goes.

use protocol::Error;
use protocol::files::{DISK_FAILED, NOT_A_FOLDER, OTHER_PLACE};

use crate::tree::Tree;
use crate::world::{KIND, LIST, LOOK_UP, OPEN, READ, SPACE, WRITE, World};

fn usual() -> Tree {
    Tree::default()
        .file("Readme", b"read me")
        .folder("Photos")
        .file("Photos/One.jpg", &[7; 1_300])
}

/// "**Without a stick, there is no `/usb`,** and nobody can make a folder or file with this name:
/// that is `NotAllowed`."
#[test]
fn without_a_stick() {
    for has_server in [false, true] {
        let world = if has_server {
            World::new()
        } else {
            World::alone()
        };
        let init = world.init();
        init.fill("/home/x", b"x");
        for path in ["/usb", "/usb/", "/usb/a", "/usb/a/b", "/home/../usb"] {
            assert_eq!(init.look_up(path), Err(Error::NotFound), "{path}");
            assert_eq!(init.names(path), Err(Error::NotFound), "{path}");
            // "It ends with `/`: `NotAFolder`" comes before "The file does not exist".
            let is_folder = path.ends_with('/');
            let error = if is_folder {
                NOT_A_FOLDER
            } else {
                Error::NotFound
            };
            assert_eq!(init.open(path, 1), Err(error), "{path}");
            assert_eq!(init.set_folder(path), Err(Error::NotFound), "{path}");
            assert_eq!(init.remove(path, 2), Err(Error::NotFound), "{path}");
        }
        assert_eq!(init.make_folder("/usb"), Err(Error::NotAllowed));
        assert_eq!(init.make_folder("/usb/"), Err(Error::NotAllowed));
        assert_eq!(init.make_folder("/home/../usb"), Err(Error::NotAllowed));
        assert_eq!(init.open("/usb", 2 | 8), Err(Error::NotAllowed));
        assert_eq!(init.rename("/home/x", "/usb"), Err(Error::NotAllowed));
        assert_eq!(init.make_folder("/usb/a"), Err(Error::NotFound));
        assert_eq!(init.open("/usb/a", 2 | 8), Err(Error::NotFound));
        assert_eq!(
            init.names("/"),
            Ok(["bin", "home", "tmp"].map(String::from).into())
        );
        // Other names are ordinary ones, also in other places.
        init.make_folder("/USB").unwrap();
        init.make_folder("/home/usb").unwrap();
        init.fill("/home/usb/a", b"a");
        assert_eq!(init.contents("/home/usb/a").unwrap(), b"a");
        assert!(world.stick.get().jobs().is_empty());
    }
}

/// "While there is a stick that Hyle can use, its files are in `/usb`."
#[test]
fn a_stick_comes_and_goes() {
    let world = World::new();
    let init = world.init();
    assert_eq!(init.names("/").unwrap().len(), 3);
    world.stick.get().plug(1, usual());
    assert_eq!(init.names("/").unwrap(), ["bin", "home", "tmp", "usb"]);
    assert_eq!(init.names("/usb").unwrap(), ["Photos", "Readme"]);
    assert_eq!(init.names("/usb/").unwrap(), ["Photos", "Readme"]);
    assert_eq!(init.contents("/usb/Readme").unwrap(), b"read me");
    assert_eq!(init.contents("/usb/PHOTOS/one.JPG").unwrap(), [7; 1_300]);
    let [kind, size, _, number] = init.look_up("/usb").unwrap();
    assert_eq!((kind, size), (2, 0));
    assert_ne!(number, 0);
    // The entry in `/` is a folder like the others.
    let (items, more) = init.list_once("/", "tmp").unwrap();
    assert!(!more);
    assert_eq!((items.len(), items[0].kind, items[0].size), (1, 2, 0));
    assert_eq!(init.names("/").unwrap(), ["bin", "home", "tmp", "usb"]);
    assert_eq!(init.list_once("/", "usb").unwrap().0, []);
    world.stick.get().pull();
    assert_eq!(init.names("/").unwrap(), ["bin", "home", "tmp"]);
    assert_eq!(init.names("/usb"), Err(Error::NotFound));
    world.stick.get().plug(2, Tree::default());
    assert_eq!(init.names("/usb").unwrap(), Vec::<String>::new());
}

/// "`/usb` itself can be neither removed nor renamed."
#[test]
fn the_folder_itself_stays() {
    let world = World::with(usual());
    let init = world.init();
    init.make_folder("/home/f").unwrap();
    let tree = world.stick.get().tree();
    let refused = Err(Error::NotAllowed);
    assert_eq!(init.remove("/usb", 2), refused);
    assert_eq!(init.remove("/usb/", 2), refused);
    assert_eq!(init.remove("/usb/Photos/..", 2), refused);
    // The page does not say which of the two rules counts first.
    for (old, new) in [
        ("/usb", "/home/usb"),
        ("/usb", "/stick"),
        ("/home/f", "/usb"),
    ] {
        let error = init.rename(old, new).unwrap_err();
        assert!(
            [Error::NotAllowed, OTHER_PLACE].contains(&error),
            "{old}: {error:?}"
        );
    }
    assert_eq!(init.rename("/usb", "/usb/Photos/new"), refused);
    // "It is of the other kind" counts first.
    assert_eq!(init.remove("/usb", 1), Err(protocol::files::IS_A_FOLDER));
    assert_eq!(init.make_folder("/usb"), Err(Error::AlreadyExists));
    assert_eq!(init.open("/usb", 1), Err(protocol::files::IS_A_FOLDER));
    assert_eq!(init.open("/usb", 2 | 8), Err(protocol::files::IS_A_FOLDER));
    world.stick.get().change(|now| assert!(*now == tree));
}

/// "The server connects to `stick` only after it has offered its own service, and never waits for
/// it. If there is no `stick` yet, or it has no room, there is no `/usb`. The server tries again
/// with each request that names `/usb` or lists `/`."
#[test]
fn a_server_that_comes_late() {
    let world = World::alone();
    let init = world.init();
    assert_eq!(
        init.ask_now(LOOK_UP, &[init.put(b"/usb")]),
        Err(Error::NotFound)
    );
    world.stick.get().is_full.set(true);
    world.stick.get().plug(1, usual());
    world.offer();
    for _ in 0..3 {
        assert_eq!(init.look_up("/usb"), Err(Error::NotFound));
        assert_eq!(init.names("/").unwrap(), ["bin", "home", "tmp"]);
    }
    world.stick.get().is_full.set(false);
    let requests = world.stick.get().requests.get();
    init.names("/home").unwrap();
    init.make_folder("/home/f").unwrap();
    assert_eq!(
        world.stick.get().requests.get(),
        requests,
        "nobody has named `/usb`"
    );
    assert_eq!(init.names("/").unwrap(), ["bin", "home", "tmp", "usb"]);
    assert_eq!(init.contents("/usb/Readme").unwrap(), b"read me");
}

/// "When the stick is gone, every request in progress and every stream there fails with
/// `DiskFailed`, also if the same stick comes back."
#[test]
fn everything_ends_with_the_stick() {
    for comes_back in [false, true] {
        let world = World::with(usual());
        let init = world.init();
        let others = [2, 3, 4].map(|number| world.child(number, &init, "/", "/usb", 3));
        let (reading, _) = init.open("/usb/Readme", 1).unwrap();
        let (writing, _) = init.open("/usb/Photos/One.jpg", 2).unwrap();
        // One request has a job, and the others are behind it.
        let waiting = [
            others[0].begin(READ, &[reading, 10]),
            others[1].begin(LOOK_UP, &[others[1].put(b"Readme")]),
            others[2].begin(LIST, &[others[2].put(b"/usb"), 0]),
        ];
        // Program 2 is no user of the stream, and that needs no stick.
        assert_eq!(waiting[0].result(), Some(Err(Error::NotFound)));
        assert!(waiting[1].is_waiting() && waiting[2].is_waiting());
        let stick = world.stick.get();
        let tree = stick.tree();
        stick.pull();
        if comes_back {
            stick.plug(2, tree);
        }
        world.work();
        assert_eq!(waiting[1].result(), Some(Err(DISK_FAILED)));
        // This one had not begun: "A request that the server cannot begin because the stick has
        // changed fails in the same way."
        assert_eq!(waiting[2].result(), Some(Err(DISK_FAILED)));
        for _ in 0..2 {
            assert_eq!(init.read(reading, 10), Err(DISK_FAILED));
            assert_eq!(init.write(writing, b"x"), Err(DISK_FAILED));
            assert_eq!(init.move_to(reading, 0), Err(DISK_FAILED));
        }
        // "Paths lead to the new stick then."
        let found = init.contents("/usb/Readme");
        if comes_back {
            assert_eq!(found.unwrap(), b"read me");
        } else {
            assert_eq!(found, Err(Error::NotFound));
        }
        // The streams still count until somebody closes them.
        assert_eq!(init.close(reading), Ok(()));
        assert_eq!(init.close(writing), Ok(()));
        assert_eq!(init.close(reading), Err(Error::NotFound));
        assert_eq!(
            stick.tree().find("Photos/One.jpg").unwrap().bytes.unwrap(),
            [7; 1_300]
        );
    }
}

/// "The same goes for the end of `stick`." The next one counts its sticks from 1 again, but an old
/// stream must not lead to its files.
#[test]
fn the_end_of_the_server() {
    let world = World::with(usual());
    let init = world.init();
    let program = world.child(2, &init, "/", "/usb", 3);
    let (stream, _) = init.open("/usb/Readme", 3).unwrap();
    let waiting = program.begin(LOOK_UP, &[program.put(b"Readme")]);
    assert!(waiting.is_waiting());
    world.end_stick();
    assert_eq!(waiting.result(), Some(Err(DISK_FAILED)));
    assert_eq!(init.read(stream, 1), Err(DISK_FAILED));
    assert_eq!(init.look_up("/usb"), Err(Error::NotFound));
    assert_eq!(init.make_folder("/usb"), Err(Error::NotAllowed));
    world.offer_new();
    world.stick.get().plug(1, usual());
    assert_eq!(init.contents("/usb/Readme").unwrap(), b"read me");
    for _ in 0..2 {
        assert_eq!(init.read(stream, 1), Err(DISK_FAILED));
        assert_eq!(init.write(stream, b"x"), Err(DISK_FAILED));
        assert_eq!(init.move_to(stream, 0), Err(DISK_FAILED));
    }
    assert_eq!(world.stick.get().tree(), usual());
    assert_eq!(init.close(stream), Ok(()));
}

/// A stick that changes between two jobs of one request. It must never do the second half with the
/// new stick, although that has the same files.
#[test]
fn another_stick_between_two_jobs() {
    type Request = fn(&crate::world::Program<'_>) -> crate::world::Waiting;
    let requests: [Request; 7] = [
        |p| p.begin(crate::world::RENAME, &p.put_both("Readme", "photos/new")),
        |p| p.begin(crate::world::REMOVE, &[p.put(b"photos/one.jpg"), 1]),
        |p| p.begin(crate::world::MAKE_FOLDER, &[p.put(b"photos/new")]),
        |p| p.begin(OPEN, &[p.put(b"photos/new"), 2 | 8]),
        |p| p.begin(OPEN, &[p.put(b"readme"), 2 | 16]),
        |p| p.begin(LIST, &[p.put(b"photos"), 0]),
        |p| {
            let [top, current] = p.put_both("photos", "photos");
            p.begin(crate::world::ADMIT_TO, &[9, top, current, 1])
        },
    ];
    for request in requests {
        for skip in 0..20 {
            let world = World::with(usual());
            let init = world.init();
            init.set_folder("/usb").unwrap();
            let waiting = request(&init);
            for _ in 0..skip {
                assert!(world.step());
                if !waiting.is_waiting() {
                    break;
                }
            }
            if !waiting.is_waiting() {
                assert!(skip > 0);
                assert!(waiting.result().unwrap().is_ok());
                break;
            }
            world.stick.get().plug(2, usual());
            world.work();
            assert_eq!(waiting.result(), Some(Err(DISK_FAILED)));
            assert_eq!(world.stick.get().tree(), usual(), "the new one has changed");
        }
    }
}

/// "`space` does not count the stick." And what needs no stick never asks for it.
#[test]
fn what_needs_no_stick() {
    let world = World::with(usual());
    let init = world.init();
    init.fill("/home/a", b"a");
    let before = init.ask_now(SPACE, &[]).unwrap();
    init.fill("/usb/large", &[1; 200_000]);
    assert_eq!(init.ask_now(SPACE, &[]).unwrap(), before);
    let (home, _) = init.open("/home/a", 3).unwrap();
    let (usb, _) = init.open("/usb/large", 3).unwrap();
    let jobs = world.stick.get().jobs().len();
    init.ask_now(READ, &[home, 1]).unwrap();
    init.ask_now(WRITE, &[home, 1]).unwrap();
    let [kind, direction, number, _] = init.ask_now(KIND, &[usb, 0]).unwrap();
    assert_eq!((kind, direction), (1, 3));
    assert_eq!(number, init.look_up("/usb/large").unwrap()[3]);
    assert_eq!(world.stick.get().jobs().len(), jobs + 1);
    init.close(home).unwrap();
    init.close(usb).unwrap();
}

/// "Numbers of files have bit 62 set", and "After a `rename`, a file has another number."
#[test]
fn numbers_of_files() {
    let world = World::with(usual());
    let init = world.init();
    let number = |path: &str| {
        let number = init.look_up(path).unwrap()[3];
        assert_eq!(number >> 62, 1, "{path}: {number:x}");
        number
    };
    let readme = number("/usb/Readme");
    assert_eq!(number("/usb/README"), readme);
    assert_eq!(number("/usb/photos/../readme"), readme);
    let mut all = vec![readme, number("/usb/Photos"), number("/usb/Photos/One.jpg")];
    init.rename("/usb/Readme", "/usb/other").unwrap();
    all.push(number("/usb/other"));
    init.fill("/usb/Readme", b"new");
    assert_eq!(
        number("/usb/Readme"),
        readme,
        "the number of the stick and the path"
    );
    world.stick.get().plug(2, usual());
    all.push(number("/usb/Readme"));
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 5);
    let home = init.look_up("/home").unwrap()[3];
    assert_eq!(home >> 62 & 1, 0);
}

/// "It is a file, and the path ends with `/`: `NotAFolder`", and a file on the way.
#[test]
fn files_are_no_folders() {
    let world = World::with(usual());
    let init = world.init();
    for path in [
        "/usb/Readme/",
        "/usb/Readme/a",
        "/usb/readme/a/b",
        "/usb/Photos/one.jpg/x",
    ] {
        assert_eq!(init.look_up(path), Err(NOT_A_FOLDER), "{path}");
        assert_eq!(init.names(path), Err(NOT_A_FOLDER), "{path}");
        assert_eq!(init.set_folder(path), Err(NOT_A_FOLDER), "{path}");
        assert_eq!(init.open(path, 1), Err(NOT_A_FOLDER), "{path}");
    }
    assert_eq!(init.names("/usb/Readme"), Err(NOT_A_FOLDER));
    assert_eq!(init.look_up("/usb/no/Readme"), Err(Error::NotFound));
}
