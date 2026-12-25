//! `mv`: what it says. `linux.rs` has what it does.

use protocol::files::{self, RENAME};

use crate::world::World;

#[test]
fn it_says_what_it_refuses() {
    let world = World::with(&["a", "b", "d/x", "e/", "f/a/", "g/d", "h/d/x"]);
    let before = world.tree("/home");
    let long = "n".repeat(300);
    for (line, message) in [
        ("mv", "it needs a source and a target"),
        ("mv a", "it needs a source and a target"),
        ("mv -f a c", "-f: there is no such option"),
        ("mv a a", "a: is the same as a"),
        ("mv a d/../a", "a: is the same as d/../a"),
        ("mv d/x d", "d/x: is the same as d/x"),
        (
            "mv d d/c",
            "d: cannot become d/c: a folder cannot lie in itself",
        ),
        (
            "mv d d",
            "d: cannot become d/d: a folder cannot lie in itself",
        ),
        (
            "mv a f",
            "a: cannot become f/a: a folder has this name, and no file can replace it",
        ),
        (
            "mv d g",
            "d: cannot become g/d: a file has this name, and no folder can replace it",
        ),
        (
            "mv d a",
            "d: cannot become a: a file has this name, and no folder can replace it",
        ),
        (
            "mv d h",
            "d: cannot become h/d: the folder there is not empty",
        ),
        ("mv a c/", "a: cannot become c/: not a folder"),
        ("mv a none/c", "a: cannot become none/c: not found"),
        ("mv none c", "none: not found"),
        ("mv a/ c", "a/: not a folder"),
        ("mv a b c", "c: not found"),
        ("mv a d b", "b: not a folder"),
        ("mv a b/", "b/: not a folder"),
        ("mv . e", ".: only a folder with a name can be moved"),
        ("mv d/.. e", "d/..: only a folder with a name can be moved"),
        ("mv / e", "/: only a folder with a name can be moved"),
        ("mv /home /new", "/home: cannot become /new: not allowed"),
        ("mv a /bin", "a: cannot become /bin/a: not allowed"),
        (&format!("mv a {long}"), &format!("{long}: no valid path")),
    ] {
        world.fails(line, &format!("mv: {message}"));
        assert_eq!(world.tree("/home"), before, "{line}");
    }
    // It has asked the server only where the server decides.
    assert_eq!(world.count(files::NUMBER.get(), RENAME), 10);
}

#[test]
fn a_file_keeps_its_number() {
    let world = World::with(&["a", "b", "e/"]);
    let number = |path: &str| world.files().look_up(path).unwrap().number;
    let before = number("/home/a");
    world.quietly("mv a b");
    world.quietly("mv b e");
    assert_eq!(number("/home/e/b"), before);
    assert_eq!(world.paths(), "e/ e/b");
    assert_eq!(world.read("e/b"), b"a");
}

#[test]
fn two_files_with_one_name_do_not_replace_each_other() {
    let world = World::with(&["p/f", "q/f", "a", "e/"]);
    let message = "mv: q/f: would replace e/f, which was moved there just now";
    world.fails("mv p/f q/f a e", message);
    assert_eq!(world.paths(), "e/ e/a e/f p/ q/ q/f");
    assert_eq!(world.read("e/f"), b"p/f");
}
