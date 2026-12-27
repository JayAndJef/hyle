//! `rm` and `mkdir`: what they say, and what stays after an error. `linux.rs` has the rest.

use protocol::Error;
use protocol::files::{self, ENTRIES, FULL, MAKE_FOLDER, NOT_EMPTY, REMOVE};

use crate::world::{World, ran};

#[test]
fn rm_says_what_it_refuses() {
    let world = World::with(&["a", "d/x"]);
    let before = world.tree("/home");
    let no_name = "only a folder with a name can be removed";
    for (line, message) in [
        ("rm", "it needs a path"),
        ("rm -r", "it needs a path"),
        ("rm -i a", "-i: there is no such option"),
        ("rm -rfi a", "-i: there is no such option"),
        ("rm a --force", "--force: there is no such option"),
        ("rm d", "d: is a folder, which needs -r"),
        ("rm -f d", "d: is a folder, which needs -r"),
        ("rm .", ".: is a folder, which needs -r"),
        ("rm none", "none: not found"),
        ("rm ''", ": not found"),
        ("rm a/", "a/: not a folder"),
        ("rm -r .", &format!(".: {no_name}")),
        ("rm -r ..", &format!("..: {no_name}")),
        ("rm -rf d/..", &format!("d/..: {no_name}")),
        ("rm -rf d/./", &format!("d/./: {no_name}")),
        ("rm -rf /", &format!("/: {no_name}")),
        ("rm -rf //", &format!("//: {no_name}")),
        ("rm -r none/..", &format!("none/..: {no_name}")),
    ] {
        world.fails(line, &format!("rm: {message}"));
        assert_eq!(world.tree("/home"), before, "{line}");
    }
    world.quietly("rm -f");
}

#[test]
fn what_cannot_be_removed_stays_with_all_folders_on_the_way() {
    let world = World::with(&["d/a", "d/b/k", "d/b/l/m", "d/c/n", "d/z"]);
    // `d/a` is the first one, and `d/b/k` the second.
    world.refuse(files::NUMBER.get(), REMOVE, 2, Error::NotAllowed);
    world.fails("rm -r d", "rm: d/b/k: not allowed");
    assert_eq!(world.paths(), "d/ d/b/ d/b/k");

    let world = World::with(&["d/a/x", "d/b/y"]);
    world.refuse(files::NUMBER.get(), ENTRIES, 1, Error::NotAllowed);
    world.fails("rm -r d/", "rm: d/a: not allowed");
    assert_eq!(world.paths(), "d/ d/a/ d/a/x");

    // Somebody has made something new in the meantime.
    world.refuse(files::NUMBER.get(), REMOVE, 2, NOT_EMPTY);
    world.fails("rm -rf ./d", "rm: ./d/a: the folder is not empty");
}

#[test]
fn with_f_only_missing_files_are_no_mistake() {
    let world = World::with(&["d/a", "d/b"]);
    // Somebody else removes `d/a` at the same moment.
    world.refuse(files::NUMBER.get(), REMOVE, 1, Error::NotFound);
    let ran = world.run("rm -rf d");
    // It is still there on paper, so the server refuses the folder.
    assert_eq!(ran, self::ran(1, "", "rm: d: the folder is not empty\n"));
    world.refuse(files::NUMBER.get(), REMOVE, 1, Error::NotFound);
    world.fails("rm -r d", "rm: d/a: not found");
}

#[test]
fn a_folder_in_which_somebody_works_can_be_removed() {
    let world = World::with(&["a/b/c/x", "a/y", "z"]);
    world.go_to("/home/a/b/c");
    world.quietly("rm -r ../../../a");
    world.go_to("/home");
    assert_eq!(world.paths(), "z");
}

#[test]
fn folders_that_belong_to_the_system_stay() {
    let world = World::with(&["a"]);
    world.write("/bin/ls", b"");
    world.fails("rm -r /bin", "rm: /bin/ls: not allowed");
    // As on Linux: what is in it goes, and only then it turns out that the folder has to stay.
    world.fails("rm -r /home", "rm: /home: not allowed");
    world.write("/tmp/a", b"");
    world.fails("rm -r /tmp", "rm: /tmp: not allowed");
    let paths = ["bin/", "bin/ls", "home/", "tmp/"].map(|path| (path.into(), String::new()));
    assert_eq!(world.tree("/"), paths);
}

#[test]
fn mkdir_says_what_it_refuses() {
    let world = World::with(&["a", "d/x"]);
    let before = world.tree("/home");
    for (line, message) in [
        ("mkdir", "it needs a path"),
        ("mkdir -p", "it needs a path"),
        ("mkdir -m new", "-m: there is no such option"),
        ("mkdir new --parents", "--parents: there is no such option"),
        ("mkdir d", "d: exists already"),
        ("mkdir a", "a: exists already"),
        ("mkdir -p a", "a: exists already"),
        ("mkdir -p a/", "a: exists already"),
        ("mkdir -p a/new", "a: not a folder"),
        ("mkdir a/new", "a/new: not a folder"),
        ("mkdir none/new", "none/new: not found"),
        ("mkdir ''", ": not found"),
        ("mkdir -p ''", ": not found"),
        ("mkdir /bin/new", "/bin/new: not allowed"),
        ("mkdir -p /bin/new/x", "/bin/new: not allowed"),
    ] {
        world.fails(line, &format!("mkdir: {message}"));
        assert_eq!(world.tree("/home"), before, "{line}");
    }
    world.quietly("mkdir -p / // . .. /bin");
}

#[test]
fn mkdir_goes_on_after_an_error() {
    let world = World::new();
    world.refuse(files::NUMBER.get(), MAKE_FOLDER, 1, FULL);
    world.fails("mkdir -p a/b c/d", "mkdir: a/b: no room is left");
    assert_eq!(world.paths(), "a/ c/ c/d/");
}
