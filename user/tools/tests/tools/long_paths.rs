//! Folders that lie deeper than one request can say, and deeper than a stack could follow.

use protocol::files::{EntryKind, MAX_FROM_TOP, MAX_PATH, Thing};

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

/// In [`with_links`], every so many folders there is a link to a folder and one to a file.
const STEP: usize = 100;

/// The last folder with links. Below it, there would be no room for the longer name that a link has
/// for a moment when it replaces another one.
const LAST: usize = DEPTH - 3;

/// Makes the folders of [`deep`], with links on every level that [`STEP`] divides, and in [`LAST`]. They
/// lead to `keep`, which nobody names, or two folders up.
fn with_links() -> World {
    let world = deep();
    world.add("keep/k");
    world.add("keep/deep/k");
    let files = world.files();
    files.set_folder("/home").unwrap();
    for depth in 1..=DEPTH {
        files.set_folder(NAME).unwrap();
        if depth % STEP == 0 || depth == LAST {
            files.make_link("/home/keep", "a").unwrap();
            files.make_link("/home/keep/k", "k").unwrap();
            files.make_link("../..", "up").unwrap();
        }
    }
    world
}

/// Goes down from a folder in `/home`, and returns for each folder what is in it, apart from the next
/// one. Links end with `@` and their target.
fn levels(world: &World, top: &str) -> Vec<String> {
    let files = world.files();
    files.set_folder(&format!("/home/{top}")).unwrap();
    let mut levels = Vec::new();
    loop {
        let mut shown = Vec::new();
        let mut has_next = false;
        for entry in files.entries(".").unwrap() {
            let name = &entry.name;
            shown.push(match entry.thing {
                Thing::Folder if name == NAME => {
                    has_next = true;
                    continue;
                }
                Thing::Folder => format!("{name}/"),
                Thing::File => {
                    let text = files.read_all(name).unwrap();
                    format!("{name}={}", String::from_utf8(text).unwrap())
                }
                Thing::Link => {
                    let target = files.read_link(name).unwrap();
                    format!("{name}@{}", String::from_utf8(target).unwrap())
                }
            });
        }
        levels.push(shown.join(" "));
        if !has_next {
            return levels;
        }
        files.set_folder(NAME).unwrap();
    }
}

fn is_kept(world: &World) {
    let keep = [("deep/", ""), ("deep/k", "keep/deep/k"), ("k", "keep/k")];
    let keep = keep.map(|(path, text)| (path.to_owned(), text.to_owned()));
    assert_eq!(world.tree("/home/keep"), keep);
}

#[test]
fn rm_goes_through_no_link_in_the_deepest_folders() {
    on_a_small_stack(|| {
        let world = with_links();
        // The named folder itself lies deeper than a request can say.
        let middle = format!("{NAME}/").repeat(DEPTH / 2);
        assert!(middle.len() > MAX_PATH);
        world.quietly(&format!("rm -r {middle}"));
        assert_eq!(levels(&world, NAME).len(), DEPTH / 2 - 1);
        is_kept(&world);
        world.quietly("rm -r deep");
        assert_eq!(world.paths(), "keep/ keep/deep/ keep/deep/k keep/k y");
        is_kept(&world);
    });
}

#[test]
fn cp_copies_links_in_the_deepest_folders() {
    on_a_small_stack(|| {
        let world = with_links();
        world.quietly("cp -r deep copy");
        let expected = levels(&world, NAME);
        assert_eq!(expected.len(), DEPTH);
        assert_eq!(expected[LAST - 1], "a@/home/keep k@/home/keep/k up@../..");
        assert_eq!(levels(&world, "copy"), expected);
        // Every link replaces the one from before.
        world.quietly("cp -r deep/. copy");
        assert_eq!(levels(&world, "copy"), expected);
        assert_eq!(levels(&world, NAME), expected);
        is_kept(&world);
    });
}

/// In the target there are links where a file, a folder or a link would have to go.
#[test]
fn cp_goes_through_no_link_in_the_deepest_folders() {
    on_a_small_stack(|| {
        let world = with_links();
        let files = world.files();
        // The same folders, with a file and a folder in place of the links.
        files.make_folder("/home/from").unwrap();
        files.set_folder("/home/from").unwrap();
        for depth in 1..=DEPTH {
            if depth % STEP == 0 {
                files.make_folder("a").unwrap();
                files.make_link("new", "k").unwrap();
                files.make_folder("up").unwrap();
                files.make_folder("up/deep").unwrap();
            }
            if depth < DEPTH {
                files.make_folder(NAME).unwrap();
                files.set_folder(NAME).unwrap();
            }
        }
        world.quietly(&format!(
            "cp y from/{}k",
            format!("{NAME}/").repeat(LAST - 1)
        ));
        let ran = world.run("cp -r from/. deep");
        assert_eq!(ran.result, 1);
        // Two folders on some levels, and the file.
        assert_eq!(ran.errors.lines().count(), DEPTH / STEP * 2 + 1);
        let mut expected = vec![String::new(); DEPTH];
        for depth in (STEP..=DEPTH).step_by(STEP) {
            expected[depth - 1] = "a@/home/keep k@new up@../..".into();
        }
        expected[LAST - 1] = "a@/home/keep k@/home/keep/k up@../..".into();
        assert_eq!(levels(&world, NAME), expected);
        is_kept(&world);
    });
}

/// Somebody exchanges the first folder or one far below for a link, at some moment.
#[test]
fn nothing_goes_through_a_link_that_was_a_deep_folder_a_moment_ago() {
    for (line, top) in [("rm -r deep", NAME), ("cp -r deep copy", "copy")] {
        // Far below, a path from the top on would be too long for one request.
        for depth in [1, MAX_PATH / NAME.len()] {
            let mut exchanged = 0;
            for after in (2..).step_by(4_001) {
                let world = deep();
                world.add("keep/k");
                world.add("keep/deep/k");
                let files = world.files();
                let above = format!("{top}/{}", format!("{NAME}/").repeat(depth - 1));
                world.interrupt(after, move || {
                    files.set_folder("/home").unwrap();
                    // In parts, for the same reason.
                    for name in above.trim_end_matches('/').split('/') {
                        if files.set_folder(name).is_err() {
                            return;
                        }
                    }
                    files.set_folder("..").unwrap();
                    let name = if depth == 1 { top } else { NAME };
                    files.rename(name, "aside").unwrap();
                    files.make_link("/home/keep", name).unwrap();
                });
                world.run(line);
                is_kept(&world);
                let was_in_time = world.stop_interrupting();
                exchanged += usize::from(was_in_time);
                world.give_memory_back();
                if !was_in_time {
                    break;
                }
            }
            assert!(exchanged > 0, "{line}, {depth}");
        }
    }
}
