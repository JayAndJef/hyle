//! `/bin`, `/usr` and `/tmp`: who can change them, what goes from one to another, and the room
//! that each has.

use protocol::Error;
use protocol::files::{FULL, IS_A_FOLDER, NOT_EMPTY, OTHER_PLACE};
use runtime::stand_in::StandIn;

use crate::common::*;
use crate::place::{self, ON_DISK};

/// "Files for a while. Nobody can remove or rename `/tmp` itself."
#[test]
fn everybody_can_use_tmp_but_nobody_can_remove_it() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    assert_eq!(init.names("/tmp"), Ok(vec![]));
    let program = world.child(20, &init, ("/", "/tmp"), READ_WRITE);
    program.fill("a", b"abc");
    program.make_folder("f").unwrap();
    program.rename("a", "f/b").unwrap();
    assert_eq!(init.contents("/tmp/f/b"), b"abc");
    let refused = Err(Error::NotAllowed);
    for who in [&init, &program] {
        assert_eq!(who.remove("/tmp", FOLDER_KIND), refused);
        assert_eq!(who.remove("/tmp/", FOLDER_KIND), refused);
        assert_eq!(who.remove("/tmp", FILE), Err(IS_A_FOLDER));
        for new in ["/other", "/tmp", "/tmp/x", "/home", "/bin", "/home/x"] {
            assert_eq!(who.rename("/tmp", new), refused, "{new}");
        }
    }
    program.remove("f/b", FILE).unwrap();
    program.remove("f", FOLDER_KIND).unwrap();
    // Also an empty one.
    assert_eq!(init.remove("/tmp", FOLDER_KIND), refused);
    // For a program whose top folder it is, it is one more reason.
    let inside = world.child(21, &init, ("/tmp", "/tmp"), READ_WRITE);
    assert_eq!(inside.remove("/", FOLDER_KIND), refused);
    assert_eq!(inside.rename("/", "/x"), refused);
    // A `/tmp` elsewhere is an ordinary folder.
    program.make_folder("/home/tmp").unwrap();
    assert_eq!(program.rename("/home/tmp", "/home/t"), Ok(()));
    assert_eq!(program.remove("/home/t", FOLDER_KIND), Ok(()));
}

/// "Only `init` can change anything in it, or `/usr` itself."
#[test]
fn only_init_can_change_usr() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    let refused = Err(Error::NotAllowed);
    let make = FOR_WRITING | MAKE;
    // Before there is one.
    assert_eq!(program.make_folder("/usr"), refused);
    assert_eq!(program.open("/usr", make).map(drop), refused);
    assert_eq!(program.make_link("home", "/usr"), refused);
    program.make_folder("/home/usr").unwrap();
    assert_eq!(program.rename("/home/usr", "/usr"), refused);
    assert_eq!(init.make_folder("/usr"), Ok(()));
    init.fill("/usr/a", b"abc");
    init.make_folder("/usr/empty").unwrap();

    assert_eq!(program.contents("/usr/a"), b"abc");
    assert_eq!(program.names("/usr").unwrap(), ["a", "empty"]);
    assert_eq!(program.open("/usr/a", FOR_WRITING).map(drop), refused);
    assert_eq!(program.open("/usr/new", make).map(drop), refused);
    assert_eq!(program.make_folder("/usr/new"), refused);
    assert_eq!(program.make_link("x", "/usr/new"), refused);
    assert_eq!(program.remove("/usr/a", FILE), refused);
    assert_eq!(program.remove("/usr/empty", FOLDER_KIND), refused);
    assert_eq!(program.rename("/usr/a", "/usr/b"), refused);
    assert_eq!(program.rename("/home/usr", "/usr/empty"), refused);
    assert_eq!(program.rename("/usr", "/usr"), refused);
    assert_eq!(program.remove("/usr", FOLDER_KIND), refused);
    assert_eq!(program.set_time("/usr", 5, 5), refused);
    // The same through its own top folder.
    let inside = world.child(21, &init, ("/usr", "/usr"), READ_WRITE);
    assert_eq!(inside.make_folder("/new"), refused);
    // An open stream can be used by all its users.
    let (stream, _) = init.open("/usr/a", FOR_WRITING).unwrap();
    init.let_in(stream, 20).unwrap();
    assert_eq!(program.write_all(stream, b"X"), Ok(()));
    assert_eq!(program.set_size(stream, 2), Ok(()));
    assert_eq!(program.contents("/usr/a"), b"Xb");

    assert_eq!(init.rename("/usr/a", "/usr/empty/a"), Ok(()));
    assert_eq!(init.remove("/usr", FOLDER_KIND), Err(NOT_EMPTY));
    init.remove("/usr/empty/a", FILE).unwrap();
    init.remove("/usr/empty", FOLDER_KIND).unwrap();
    assert_eq!(init.remove("/usr", FOLDER_KIND), Ok(()));
    assert_eq!(init.look_up("/usr"), Err(Error::NotFound));
    // Names that begin in the same way are ordinary ones.
    assert_eq!(program.make_folder("/usr2"), Ok(()));
    assert_eq!(program.make_folder("/us"), Ok(()));
}

/// "The numbers of files in RAM have bit 63 set, and those on the disk do not."
#[test]
fn numbers_say_what_is_in_ram() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/usr").unwrap();
    let mut numbers = Vec::new();
    for folder in ["", "/home", "/bin", "/usr", "/tmp"] {
        init.fill(&format!("{folder}/a"), b"");
        init.make_link("a", &format!("{folder}/b")).unwrap();
        let is_in_ram = !ON_DISK || ["/bin", "/usr", "/tmp"].contains(&folder);
        let paths = [
            format!("{folder}/"),
            format!("{folder}/a"),
            format!("{folder}/b"),
        ];
        for path in paths {
            let number = init.look_at(&path, !path.ends_with('/')).unwrap().number;
            assert_eq!(number >> 63 == 1, is_in_ram, "{path}");
            // Bit 62 is for sticks.
            assert_eq!(number >> 62 & 1, 0, "{path}");
            numbers.push(number);
        }
    }
    numbers.sort_unstable();
    assert!(numbers.is_sorted_by(|a, b| a < b), "two have the same");
}

/// Step 4 of the errors of `rename`.
#[test]
fn rename_stays_in_one_place() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/usr").unwrap();
    let places = ["/home", "/bin", "/usr", "/tmp"];
    for folder in places {
        init.fill(&format!("{folder}/file"), folder.as_bytes());
        init.make_folder(&format!("{folder}/folder")).unwrap();
    }
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    for from in places {
        for to in places {
            let expected = match (from, to) {
                (from, to) if from == to => continue,
                ("/bin" | "/usr", _) | (_, "/bin" | "/usr") => Error::NotAllowed,
                _ => OTHER_PLACE,
            };
            for name in ["file", "folder"] {
                // It counts before all that comes later in the list: another kind, a folder that
                // is not empty, and a `/` behind a file.
                for new in ["new", "file", "folder", "new/", "."] {
                    let (old, new) = (format!("{from}/{name}"), format!("{to}/{new}"));
                    assert_eq!(init.rename(&old, &new), Err(expected), "{old} {new}");
                    assert_eq!(program.rename(&old, &new), Err(expected));
                }
            }
        }
    }
    // What does not exist counts before, and so do the rights.
    assert_eq!(init.rename("/tmp/none", "/home/x"), Err(Error::NotFound));
    let reader = world.child(21, &init, ("/", "/"), READ_ONLY);
    let refused = Err(Error::NotAllowed);
    assert_eq!(reader.rename("/tmp/file", "/home/x"), refused);
    // From `/` into a place, or the place itself as the new path.
    init.make_folder("/f").unwrap();
    assert_eq!(program.rename("/f", "/tmp"), Err(OTHER_PLACE));
    assert_eq!(program.rename("/f", "/tmp/f"), Err(OTHER_PLACE));
    assert_eq!(program.rename("/tmp/folder", "/"), Err(OTHER_PLACE));
    assert_eq!(program.rename("/tmp/folder", "/folder"), Err(OTHER_PLACE));
    assert_eq!(init.rename("/f", "/usr"), refused);
    assert_eq!(init.rename("/usr", "/f"), refused);
    // In `/tmp`, this one is the same place.
    assert_eq!(program.rename("/tmp/folder", "/tmp"), Err(NOT_EMPTY));
    assert_eq!(program.rename("/tmp/file", "/tmp"), Err(IS_A_FOLDER));
    // Nothing has moved.
    for folder in places {
        assert_eq!(init.contents(&format!("{folder}/file")), folder.as_bytes());
        assert_eq!(init.names(folder).unwrap(), ["file", "folder"]);
    }
}

/// "An empty `/home` can be replaced."
#[test]
fn an_empty_home_can_be_replaced() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.make_folder("/new").unwrap();
    init.fill("/new/a", b"abc");
    init.fill("/home/x", b"");
    assert_eq!(init.rename("/new", "/home"), Err(NOT_EMPTY));
    init.remove("/home/x", FILE).unwrap();
    assert_eq!(init.rename("/new", "/home"), Ok(()));
    assert_eq!(init.contents("/home/a"), b"abc");
    // And it is as safe as the old one.
    assert_eq!(init.rename("/home", "/new"), Err(Error::NotAllowed));
}

/// "`/bin`, `/usr` and `/tmp` do not count, and have room of their own, also if there is no
/// disk."
#[test]
fn each_place_has_room_of_its_own() {
    let root = StandIn::root();
    let world = World::with_tmp(&root, 5, Some(4), place::files(5));
    let init = world.init();
    init.make_folder("/usr").unwrap();
    init.fill("/bin/a", b"abc");
    // The main part is full.
    let mut count = 0;
    while init.free(5) > 0 {
        init.make_folder(&format!("/home/{count}")).unwrap();
        count += 1;
    }
    let make = FOR_WRITING | MAKE;
    assert_eq!(init.open("/home/new", make), Err(FULL));
    assert_eq!(init.make_folder("/home/new"), Err(FULL));
    assert_eq!(init.make_link("x", "/home/new"), Err(FULL));
    // The others are not.
    for folder in ["/bin", "/usr"] {
        // More than `limit` and `tmp` together.
        init.fill(&format!("{folder}/long"), &[b'x'; 80_000]);
        init.make_folder(&format!("{folder}/f")).unwrap();
        init.make_link("x", &format!("{folder}/l")).unwrap();
    }
    init.fill("/tmp/a", &[b'x'; 8_192]);
    // Now `/tmp` is full: itself, the file, and its two Pages.
    assert_eq!(init.space_at("/tmp"), Ok([4, 0, TMP]));
    assert_eq!(init.open("/tmp/new", make), Err(FULL));
    assert_eq!(init.make_folder("/tmp/new"), Err(FULL));
    assert_eq!(init.make_link("x", "/tmp/new"), Err(FULL));
    let (stream, _) = init.open("/tmp/a", FOR_WRITING).unwrap();
    assert_eq!(init.write_at(stream, b"x", 8_192), Err(FULL));
    assert_eq!(init.set_size(stream, 8_193), Err(FULL));
    // What is there already can change, and a file can become shorter.
    assert_eq!(init.write_at(stream, b"y", 8_191), Ok(1));
    assert_eq!(init.rename("/tmp/a", "/tmp/b"), Ok(()));
    assert_eq!(init.set_size(stream, 4_096), Ok(()));
    assert_eq!(init.make_link("x", "/tmp/new"), Ok(()));
    assert_eq!(init.free(5), 0);
    // `/tmp` has given nothing to the others.
    init.remove("/tmp/b", FILE).unwrap();
    init.remove("/tmp/new", FILE).unwrap();
    assert_eq!(init.make_folder("/home/new"), Err(FULL));
    // And when there is room in the main part, `/tmp` gets nothing of it.
    init.remove("/home/0", FOLDER_KIND).unwrap();
    // The stream still holds the removed file with its first Page.
    assert_eq!(init.space_at("/tmp"), Ok([4, 1, TMP]));
    init.close(stream).unwrap();
    assert_eq!(init.space_at("/tmp"), Ok([4, 3, TMP]));
}

/// The setting `tmp` is "4,096" if nobody says anything else.
#[test]
fn tmp_has_4096_pages_at_first() {
    let root = StandIn::root();
    let world = World::new(&root, 10);
    assert_eq!(world.init().space_at("/tmp"), Ok([4_096, 4_095, TMP]));
}

/// "A program that starts many others can use up all of the room", but a stream in `/tmp` takes
/// what fits.
#[test]
fn a_write_takes_what_fits_in_tmp() {
    let root = StandIn::root();
    let world = World::with_tmp(&root, 100, Some(5), place::files(100));
    let init = world.init();
    let (stream, _) = init.open("/tmp/a", FOR_WRITING | MAKE).unwrap();
    // `/tmp` and the file itself need one each.
    assert_eq!(init.write(stream, &[b'x'; 20_000]), Ok(3 * PAGE));
    assert_eq!(init.write(stream, b"x"), Err(FULL));
    assert_eq!(init.contents("/tmp/a").len() as u64, 3 * PAGE);
}
