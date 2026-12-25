//! Folders that lie deeper than one request can say, and deeper than a stack could follow.

use protocol::files::{EntryKind, MAX_FROM_TOP, MAX_PATH};

use crate::world::{World, ran};

/// The name of all folders. It is short, so that many can lie in each other.
const NAME: &str = "deep";

/// How many of them fit into `/home`, with a file in the last one.
const DEPTH: usize = (MAX_FROM_TOP - "/home/file".len()) / (NAME.len() + 1);

/// Returns the path of the last folder, with `/` at its end.
fn last() -> String {
    format!("{NAME}/").repeat(DEPTH)
}

/// Makes the folders, and a file next to the first one.
fn deep() -> World {
    let world = World::with(&["y"]);
    let files = world.files();
    files.set_folder("/home").unwrap();
    for _ in 0..DEPTH {
        files.make_folder(NAME).unwrap();
        files.set_folder(NAME).unwrap();
    }
    world
}

/// Goes down from a folder in `/home`, and returns how many folders there are, and the names in
/// the last one.
fn follow(world: &World, top: &str) -> (usize, Vec<String>) {
    let files = world.files();
    files.set_folder(&format!("/home/{top}")).unwrap();
    let mut depth = 1;
    loop {
        let entries = files.list(".").unwrap();
        match &entries[..] {
            [entry] if entry.kind == EntryKind::Folder => files.set_folder(&entry.name).unwrap(),
            _ => return (depth, entries.into_iter().map(|entry| entry.name).collect()),
        }
        depth += 1;
    }
}

/// Runs a test with a stack that is too small for one call in each folder.
fn on_a_small_stack(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(128 << 10);
    thread.spawn(test).unwrap().join().unwrap();
}

#[test]
fn rm_removes_the_deepest_folders() {
    on_a_small_stack(|| {
        let world = deep();
        // The second path still begins in the current folder.
        world.quietly("rm -r deep y");
        assert_eq!(world.paths(), "");
    });
}

#[test]
fn cp_copies_the_deepest_folders() {
    on_a_small_stack(|| {
        let world = deep();
        world.quietly(&format!("cp y {}y", last()));
        world.quietly("cp -r deep copy");
        assert_eq!(follow(&world, "copy"), (DEPTH, vec!["y".into()]));
        assert_eq!(follow(&world, "deep"), (DEPTH, vec!["y".into()]));
    });
}

#[test]
fn find_and_grep_reach_the_deepest_folders() {
    on_a_small_stack(|| {
        let world = deep();
        let file = format!("{}y", last());
        world.quietly(&format!("cp y {file}"));
        let out = world.run("find deep y -name y").out;
        assert_eq!(out, format!("{file}\ny\n"));
        // The second path still begins in the current folder.
        let out = world.run("grep -r y deep y").out;
        assert_eq!(out, format!("{file}:y\ny:y\n"));
        for tool in ["head", "tail", "sort", "grep y"] {
            assert_eq!(world.run(&format!("{tool} {file}")).result, 0, "{tool}");
        }
    });
}

#[test]
fn a_copy_that_would_lie_too_deep_is_an_error() {
    let world = deep();
    world.add("longer-name/");
    let ran = world.run("cp -r deep y longer-name");
    assert_eq!(ran.result, 1);
    assert!(
        ran.errors.ends_with("/deep: the path is too long\n"),
        "{ran:?}"
    );
    assert_eq!(ran.errors.lines().count(), 1);
    assert_eq!(world.read("longer-name/y"), b"y");
}

#[test]
fn every_tool_understands_a_long_path() {
    let world = deep();
    let folder = last();
    assert!(folder.len() > 3 * MAX_PATH);
    let file = format!("{folder}file");
    world.quietly(&format!("cp y {file}"));
    assert_eq!(
        world.run(&format!("cat {file} y {file}")),
        ran(0, "yyy", "")
    );
    assert_eq!(world.run(&format!("ls {folder}")), ran(0, "file\n", ""));
    let ran = world.run(&format!("ls {file} y"));
    assert_eq!(ran, self::ran(0, &format!("{file}\ny\n"), ""));
    world.quietly(&format!("rm {file}"));
    world.fails(
        &format!("cp -r deep {folder}x"),
        &format!("cp: deep: cannot be copied into itself, to {folder}x"),
    );
    assert_eq!(follow(&world, "deep"), (DEPTH, vec![]));

    let world = World::new();
    world.quietly(&format!("mkdir -p {folder} other"));
    assert_eq!(follow(&world, "deep"), (DEPTH, vec![]));
    assert_eq!(world.run("ls"), self::ran(0, "deep\nother\n", ""));
}

#[test]
fn a_name_that_is_too_long_is_an_error_everywhere() {
    let world = World::with(&["a"]);
    for length in [253, 1_024, 1_025, 3_000] {
        let name = "n".repeat(length);
        for line in [
            "cat N",
            "ls N",
            "rm N",
            "rm -rf N",
            "mkdir N",
            "mkdir -p N",
            "cp a N",
            "mv a N",
        ] {
            let ran = world.run(&line.replace('N', &name));
            assert_ne!(ran.result, 0, "{line} with {length}");
            assert!(ran.errors.contains("path"), "{line}: {ran:?}");
        }
    }
    assert_eq!(world.paths(), "a");
}
