//! Somebody exchanges a file or folder for a link, while a tool works with it. This happens before
//! each request of the tool once, so no moment is left out.
//!
//! Whatever happens then, the link leads to `keep`, which nobody has named. So nothing in there may
//! change. What the tool says about it is open.

use protocol::files::LOOK_UP;

use crate::net_on_paper::{Online, text};
use crate::world::World;

/// In `keep`, everything has the same names as in `d`. So a tool that lands there finds what it is
/// looking for.
const FILES: [&str; 14] = [
    "a",
    "d/a",
    "d/sub/deep/y",
    "d/sub/x",
    "d/z",
    "e/other",
    "keep/a",
    "keep/deep/y",
    "keep/d/a",
    "keep/sub/deep/y",
    "keep/sub/x",
    "keep/x",
    "keep/y",
    "keep/z",
];

/// Lets somebody do that before the next request that comes after so many others: `path` moves to
/// [`ASIDE`], and a link to `target` takes its place. If there is no `path` yet, nothing happens.
fn exchange(world: &World, after: usize, path: &str, target: &str) {
    let files = world.files();
    let [path, target] = [path, target].map(|path| format!("/home/{path}"));
    world.interrupt(after, move || {
        if files.rename(&path, ASIDE).is_ok() {
            files.make_link(&target, &path).unwrap();
        }
    });
}

/// Returns whether it has happened.
fn is_exchanged(world: &World) -> bool {
    world.files().look_at(ASIDE, false).is_ok()
}

/// Returns `keep` with all that is in it. `rm` could remove the folder itself too.
fn keep(world: &World) -> Vec<(String, String)> {
    let mut tree = world.tree("/home");
    tree.retain(|(path, _)| path.starts_with("keep"));
    tree
}

/// Where the thing goes that a link replaces.
const ASIDE: &str = "/home/aside";

/// Runs a line in a new world again and again, and calls [`exchange`] before each of its requests once.
/// `prepare` is a line for before. Returns after how many requests that could damage `keep`.
fn moments(prepare: &str, line: &str, path: &str, target: &str) -> Vec<usize> {
    let mut damaged = Vec::new();
    let mut exchanged = 0;
    for after in 0.. {
        let world = World::with(&FILES);
        if !prepare.is_empty() {
            world.quietly(prepare);
        }
        let before = keep(&world);
        exchange(&world, after, path, target);
        world.run(line);
        let was_in_time = world.stop_interrupting();
        exchanged += usize::from(is_exchanged(&world));
        if keep(&world) != before {
            damaged.push(after);
        }
        world.give_memory_back();
        if !was_in_time {
            break;
        }
    }
    assert!(exchanged > 0, "{line}: {path} was never there");
    damaged
}

/// Checks that `keep` is never damaged. The cases are those of [`moments`].
#[track_caller]
fn check(cases: &[[&str; 4]]) {
    let mut wrong = String::new();
    for [prepare, line, path, target] in cases {
        let moments = moments(prepare, line, path, target);
        if !moments.is_empty() {
            wrong += &format!("{line}, {path} becomes a link after request {moments:?}\n");
        }
    }
    assert!(
        wrong.is_empty(),
        "this has changed something in `keep`:\n{wrong}"
    );
}

#[test]
fn rm_does_not_go_through_a_link_that_was_a_folder_a_moment_ago() {
    for line in ["rm -r d", "rm -rf d", "rm -r d/", "rm -r ./e/../d"] {
        check(&[
            ["", line, "d", "keep"],
            ["", line, "d/sub", "keep/sub"],
            ["", line, "d/sub/deep", "keep/deep"],
        ]);
    }
}

/// An empty folder is the only one that a single request can remove. So in `keep` there are some with
/// the same names.
#[test]
fn rm_removes_no_empty_folder_behind_a_link() {
    for line in ["rm -r d", "rm -rf d", "rm -r d/sub"] {
        for (path, target) in [("d", "keep"), ("d/sub", "keep/sub")] {
            // The first moments of `rm -r d/sub` are in `rm_stays_in_the_folder_that_it_has_found`.
            let first = if line.ends_with("sub") { 4 } else { 0 };
            for after in first..40 {
                let world = World::with(&["d/sub/deep/x", "d/x", "keep/sub/deep/", "keep/deep/"]);
                let keep = world.tree("/home/keep");
                exchange(&world, after, path, target);
                let ran = world.run(line);
                let what = format!("{line}, {path} becomes a link after {after}: {ran:?}");
                assert_eq!(world.tree("/home/keep"), keep, "{what}");
                world.give_memory_back();
            }
        }
    }
}

#[test]
fn rm_removes_a_link_that_was_a_file_a_moment_ago() {
    check(&[
        ["", "rm d/a", "d/a", "keep/a"],
        ["", "rm -r d", "d/a", "keep/a"],
        ["", "rm -r d", "d/a", "keep/sub"],
        ["", "rm -r d", "d/sub/deep/y", "keep/deep"],
        ["", "rm -r d", "d/z", "keep/z"],
    ]);
}

/// Folders in the target, which `cp` has made itself, or which were there before.
#[test]
fn cp_does_not_go_through_a_link_that_was_a_folder_a_moment_ago() {
    for prepare in ["", "cp -r d e"] {
        check(&[
            [prepare, "cp -r d e", "e/d", "keep"],
            [prepare, "cp -r d e", "e/d/sub", "keep/sub"],
            [prepare, "cp -r d e", "e/d/sub/deep", "keep/deep"],
        ]);
    }
}

/// The requests before the first look at a folder in which something lies: for a buffer, and for the
/// current folder.
const BEFORE: usize = 2;

/// The requests of `cp` before the first look at the last argument. It has to find the folder in
/// which that lies before, and needs three requests for it.
const BEFORE_TARGET: usize = BEFORE + 3;

/// Like [`moments`], but without what the tool may do before it has looked at the path once. Whoever
/// exchanges the folder before that has changed what the command means.
fn moments_after_the_first_look(prepare: &str, line: &str, path: &str) -> Vec<usize> {
    let mut moments = moments(prepare, line, path, "keep");
    moments.retain(|after| *after > BEFORE);
    moments
}

/// The folder in which the named one lies becomes a link. From the first look on, the tool has to
/// stay in the folder that it has found.
#[test]
fn rm_stays_in_the_folder_that_it_has_found() {
    for line in [
        "rm -r d/sub",
        "rm -r d/sub/deep",
        "rm -r /home/d/sub",
        "rm -rf ./d//sub/",
        "rm -r d/sub/../sub",
    ] {
        let moments = moments_after_the_first_look("", line, "d");
        assert!(moments.is_empty(), "{line}: {moments:?}");
    }
}

#[test]
fn cp_stays_in_the_folder_that_it_fills() {
    for (prepare, line) in [
        ("", "cp -r d e"),
        ("", "cp -r d/. e"),
        ("", "cp -r a d e"),
        ("", "cp -r d a e"),
        ("cp -r d e", "cp -r d e"),
        ("cp -r d e", "cp -r d/sub e/d"),
    ] {
        let mut moments = moments_after_the_first_look(prepare, line, "e");
        if line.ends_with(" e") {
            moments.retain(|after| *after > BEFORE_TARGET);
        }
        assert!(moments.is_empty(), "{line}: {moments:?}");
    }
}

/// Here, `e/new` does not exist yet, so `cp` has to find `e` by itself.
#[test]
fn cp_makes_a_new_folder_only_in_the_folder_that_it_has_found() {
    for (prepare, line) in [
        ("", "cp -r d e/new"),
        ("", "cp -r d ./e/../e/new"),
        ("cp -r d e", "cp -r d e/d/new"),
    ] {
        let moments = moments_after_the_first_look(prepare, line, "e");
        assert!(moments.is_empty(), "{line}: {moments:?}");
    }
}

/// `cp` first checks that `e/new` does not lie in `d`. If `e` becomes a link into `d` after that,
/// the copy would lie in what is copied, and would never end.
#[test]
fn cp_never_copies_a_folder_into_itself() {
    for after in 0..20 {
        let world = World::with(&["d/a", "d/sub/b", "e/"]);
        exchange(&world, after, "e", "d/sub");
        let result = world.run("cp -r d e/new").result;
        // Not through `tree`, because the folders can be deeper than a path can say.
        let into = world.files().entries("/home/d/sub").unwrap();
        let names: Vec<_> = into.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["b"], "{after}: {result}");
        world.give_memory_back();
    }
}

/// Returns before which request a line looks at its source for the first time.
fn first_look_up(line: &str) -> usize {
    let world = World::with(&FILES);
    world.run(line);
    let first = world.first(LOOK_UP);
    world.give_memory_back();
    first
}

/// "The rest of this folder fails", says the page. If `d/sub` becomes a link while `cp` works in
/// it, no file from `keep` may turn up in the copy, as if it had been in `d`.
#[test]
fn cp_copies_nothing_from_behind_a_link_that_was_a_folder_a_moment_ago() {
    let mut wrong = Vec::new();
    for (path, target) in [
        ("d/sub", "keep/sub"),
        ("d/sub/deep", "keep/deep"),
        ("d", "keep"),
    ] {
        // Before that, `cp` has only looked for the target.
        let first = if path == "d" {
            first_look_up("cp -r d e/new")
        } else {
            0
        };
        for after in first + 1.. {
            let world = World::with(&FILES);
            exchange(&world, after, path, target);
            let ran = world.run("cp -r d e/new");
            let was_in_time = world.stop_interrupting();
            let mut tree = world.tree("/home/e");
            tree.retain(|(path, text)| !path.ends_with('@') && text.starts_with("keep"));
            if !tree.is_empty() {
                wrong.push((path, after, ran.result, tree.len()));
            }
            world.give_memory_back();
            if !was_in_time {
                break;
            }
        }
    }
    assert!(wrong.is_empty(), "path, request, result, files: {wrong:?}");
}

/// `mv` makes a new link in the other place, and removes the old one. The page does not say that it
/// stays in the folder that it fills. But it may neither lose the link nor remove anything from the
/// folder in which the link seems to be.
#[test]
fn mv_to_another_place_loses_no_link() {
    for (line, path) in [
        ("mv d/l /tmp/t", "/home/d"),
        ("mv d/l /tmp/t", "/tmp/t"),
        ("mv d/l /tmp/t/new", "/tmp/t"),
        ("mv d/l /tmp/t/l", "/home/d"),
    ] {
        for after in 0..40 {
            let world = World::with(&["d/x", "keep/l", "/tmp/t/l"]);
            world.link("d/l", "x");
            let files = world.files();
            world.interrupt(after, move || {
                let aside = format!("{path}-aside");
                if files.rename(path, &aside).is_ok() {
                    files.make_link("/home/keep", path).unwrap();
                }
            });
            let ran = world.run(line);
            let tree = world.tree("/");
            let mut links = tree.iter().filter(|(path, _)| !path.ends_with("/d@"));
            let context = format!("{line}, {path} after {after}: {ran:?}, {tree:?}");
            assert!(links.any(|(_, text)| text == "x"), "{context}");
            // In the source, `mv` may only take away the link itself.
            if path == "/home/d" {
                assert_eq!(world.read("keep/l"), b"keep/l", "{context}");
            }
            world.give_memory_back();
        }
    }
}

#[test]
fn cp_with_r_does_not_write_through_a_link_that_was_a_file_a_moment_ago() {
    for prepare in ["", "cp -r d e"] {
        check(&[
            [prepare, "cp -r d e", "e/d/a", "keep/a"],
            [prepare, "cp -r d e", "e/d/sub/deep/y", "keep/y"],
        ]);
    }
}

/// `cp` only reads there. It may copy what is in `keep`, and leaves it as it is.
#[test]
fn cp_changes_no_source() {
    check(&[
        ["", "cp -r d new", "d", "keep"],
        ["", "cp -r d new", "d/a", "keep/a"],
        ["", "cp -r d new", "d/sub", "keep/sub"],
        ["", "cp -r d new", "d/sub/deep", "keep/deep"],
        ["", "cp d/a new", "d/a", "keep/a"],
    ]);
}

#[test]
fn mv_replaces_a_link_that_was_a_file_a_moment_ago() {
    check(&[
        ["", "mv a new", "a", "keep/a"],
        ["", "mv d new", "d", "keep"],
        ["", "mv d new", "d/sub", "keep/sub"],
        ["cp a e", "mv a e", "e/a", "keep/a"],
        ["cp a e", "mv a d/z e", "e/a", "keep/a"],
        ["cp a new", "mv a new", "new", "keep/a"],
        ["cp a new", "mv a new", "new", "keep/none"],
    ]);
    // To another place, where `mv` first makes a new link, and then removes the old one.
    for after in 0..20 {
        let world = World::with(&FILES);
        world.link("l", "a");
        world.link("/tmp/l", "a");
        let keep = world.tree("/home/keep");
        exchange(&world, after, "l", "keep/sub");
        world.run("mv l /tmp");
        assert_eq!(world.tree("/home/keep"), keep, "{after}");
        world.give_memory_back();
    }
}

/// Both the file and the new one beside it can become links.
#[test]
fn fetch_does_not_write_through_a_link_that_was_a_file_a_moment_ago() {
    for (path, target) in [("a", "keep/a"), ("a", "keep/none"), ("a.new", "keep/a")] {
        let mut exchanged = 0;
        for after in 0..40 {
            let world = World::with(&FILES);
            let keep = world.tree("/home/keep");
            exchange(&world, after, path, target);
            let online = Online::with(world);
            online.serve([text("HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\npage")]);
            online.world.run("fetch -o a 10.0.2.2");
            let after = format!("{path} becomes a link after request {after}");
            // A link that was there before `fetch` has looked is followed.
            let tree = online.world.tree("/home/keep");
            let mut followed = keep.clone();
            followed.retain(|(name, _)| format!("keep/{name}") != target);
            followed.push((target["keep/".len()..].into(), "page".into()));
            followed.sort();
            assert!(
                tree == keep || path == "a" && tree == followed,
                "{after}: {tree:?}"
            );
            exchanged += usize::from(is_exchanged(&online.world));
            online.world.give_memory_back();
        }
        assert!(exchanged > 0, "{path}");
    }
}
