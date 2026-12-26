//! That no program reaches anything outside of its top folder.

use protocol::Error;
use protocol::files::NOT_A_FOLDER;

use crate::tree::{Tree, lies_in};
use crate::world::{World, wrong};

fn usual() -> Tree {
    Tree::default()
        .file("secret", b"secret")
        .folder("Work")
        .file("Work/a", b"a")
        .folder("Work/Deep")
        .folder("Workshop")
        .file("Workshop/tool", b"tool")
}

/// "So `/usb/A` and `/usb/a` count as the same folder for `admit_to`".
#[test]
fn admissions_with_other_letters() {
    let world = World::with(usual());
    let init = world.init();
    // The current folder lies in the top folder, or is the same.
    let good = [
        ("/usb/work", "/usb/WORK"),
        ("/usb/WORK", "/usb/work/deep"),
        ("/usb", "/usb/work"),
        ("/", "/usb/work/DEEP"),
        ("/usb/x/../work", "/usb/work/./deep"),
    ];
    for (number, (top, current)) in (10..).zip(good) {
        let child = world.child(number, &init, top, current, 3);
        assert!(child.look_up(".").is_ok(), "{top}, {current}");
    }
    for (top, current) in [
        ("/usb/work", "/usb"),
        ("/usb/work", "/usb/workshop"),
        ("/usb/work/deep", "/usb/work"),
        ("/usb/work", "/home"),
        ("/home", "/usb/work"),
        ("/usb/work", "/usb/work/.."),
        ("/usb/work", "/usb/work/../workshop"),
    ] {
        assert_eq!(
            init.admit_to(9, top, current, 1),
            Err(wrong(3)),
            "{top}, {current}"
        );
    }
    assert_eq!(init.admit_to(9, "/usb/no", "/usb", 1), Err(Error::NotFound));
    assert_eq!(
        init.admit_to(9, "/usb/secret", "/usb", 1),
        Err(NOT_A_FOLDER)
    );
    assert_eq!(
        init.admit_to(9, "/usb/work", "/usb/work/a", 1),
        Err(NOT_A_FOLDER)
    );
}

/// "`..` stops at the top folder of the program."
#[test]
fn no_way_up() {
    let world = World::with(usual());
    let init = world.init();
    let child = world.child(2, &init, "/usb/WORK", "/usb/work/deep", 3);
    assert_eq!(child.folder().unwrap(), "/Deep");
    assert_eq!(child.names("/").unwrap(), ["Deep", "a"]);
    let jobs = world.stick.get().jobs().len();
    for path in [
        "../../secret",
        "/../secret",
        "../../../../usb/secret",
        "/usb/secret",
        "/../Workshop/tool",
        "../../workshop/tool",
        "/../../home",
        "x/../../../secret",
        "/x/y/../../../../secret",
    ] {
        assert_eq!(child.look_up(path), Err(Error::NotFound), "{path}");
        assert_eq!(child.names(path), Err(Error::NotFound), "{path}");
        assert!(child.rename("/a", path).is_err() || child.rename(path, "/a").is_ok());
    }
    for (path, size) in [("../a", 1), ("/a", 1), ("../../a", 1), ("/../../a", 1)] {
        assert_eq!(child.look_up(path).unwrap()[1], size, "{path}");
    }
    for job in &world.stick.get().jobs()[jobs..] {
        assert!(lies_in(&job.path, "Work"), "{job:?}");
    }
    assert_eq!(child.remove("/", 2), Err(Error::NotAllowed));
    assert_eq!(child.rename("/", "/x"), Err(Error::NotAllowed));
    assert_eq!(
        world
            .stick
            .get()
            .tree()
            .find("secret")
            .unwrap()
            .bytes
            .unwrap(),
        b"secret"
    );
}

/// "Nobody can pass on more than they have."
#[test]
fn nobody_passes_on_more() {
    let world = World::with(usual());
    let init = world.init();
    let child = world.child(2, &init, "/usb/work", "/usb/work", 1);
    assert_eq!(child.admit_to(3, "/", "/", 3), Err(Error::NotAllowed));
    assert_eq!(child.admit_to(3, "/..", "/../..", 1), Ok(()));
    let grandchild = world.child(3, &child, "/..", "/DEEP", 1);
    assert_eq!(grandchild.folder().unwrap(), "/Deep");
    assert_eq!(grandchild.names("/").unwrap(), ["Deep", "a"]);
    assert_eq!(grandchild.look_up("/../secret"), Err(Error::NotFound));
    assert_eq!(grandchild.make_folder("/x"), Err(Error::NotAllowed));
}

/// A program with a top folder on another stick: its text leads to the new one. "If somebody renames
/// such a folder, the program gets `NotFound` from then on, and if a new one takes the old name, it
/// sees that one."
#[test]
fn a_top_folder_on_another_stick() {
    let world = World::with(usual());
    let init = world.init();
    let child = world.child(2, &init, "/usb/work", "/usb/work/deep", 3);
    assert_eq!(child.look_up("/a").unwrap()[1], 1);
    world.stick.get().pull();
    assert_eq!(child.look_up("/a"), Err(Error::NotFound));
    assert_eq!(child.make_folder("/new"), Err(Error::NotFound));
    let other = Tree::default().file("secret", b"").file("a", b"wrong");
    world.stick.get().plug(2, other.clone());
    assert_eq!(child.look_up("/a"), Err(Error::NotFound));
    assert_eq!(child.make_folder("/new"), Err(Error::NotFound));
    assert_eq!(world.stick.get().tree(), other);
    world.stick.get().plug(3, usual().file("Work/a", b"longer"));
    assert_eq!(child.look_up("/a").unwrap()[1], 6);
}

/// A program outside of `/usb` never learns that there is a stick, by its own `/usb` or by `..`.
#[test]
fn a_program_beside_the_stick() {
    let world = World::with(usual());
    let init = world.init();
    init.make_folder("/home/usb").unwrap();
    init.fill("/home/usb/own", b"own");
    let child = world.child(2, &init, "/home", "/home", 3);
    let jobs = world.stick.get().jobs().len();
    assert_eq!(child.names("/").unwrap(), ["usb"]);
    assert_eq!(child.names("/usb").unwrap(), ["own"]);
    assert_eq!(child.look_up("/usb/secret"), Err(Error::NotFound));
    assert_eq!(child.look_up("/../usb/secret"), Err(Error::NotFound));
    // Its own `/usb` is an ordinary folder.
    child.rename("/usb", "/other").unwrap();
    child.make_folder("/usb").unwrap();
    child.remove("/usb", 2).unwrap();
    assert_eq!(world.stick.get().jobs().len(), jobs);
}
