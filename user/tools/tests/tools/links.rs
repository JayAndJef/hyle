//! Links, written from `docs/spec/tools.md` and `docs/spec/files.md` alone. `linux_links.rs`
//! compares them with Linux, `links_exchanged.rs` changes folders while a tool runs, and
//! `links_random.rs` tries random lines.
//!
//! **The most important rule:** no tool changes or removes something outside of what was named
//! because a link led there. So each test looks at the whole tree afterwards.

use protocol::files::{MAX_LINKS, MAX_PATH};
use protocol::network::RESET;

use crate::net_on_paper::{Online, text};
use crate::world::{World, ran};

/// What is there in most tests. Each file has its own path as its contents.
const FILES: [&str; 9] = [
    "a",
    "b",
    "d/x",
    "d/sub/y",
    "e/",
    // What nobody names.
    "keep/k",
    "keep/x",
    "keep/sub/y",
    "keep/sub/deep/z",
];

/// The links there, each with its target.
const LINKS: [(&str, &str); 16] = [
    ("la", "a"),
    ("lla", "la"),
    ("lb", "/home/b"),
    ("ld", "d"),
    ("lld", "/home/ld"),
    ("le", "e/"),
    ("lsub", "keep/sub"),
    ("here", "."),
    ("gone", "nothing"),
    ("far", "none/nothing"),
    ("me", "me"),
    ("c1", "c2"),
    ("c2", "./c1"),
    ("d/file", "../b"),
    ("d/keep", "../keep"),
    ("d/up", ".."),
];

/// The links to folders.
const TO_FOLDERS: [&str; 6] = ["ld", "lld", "le", "lsub", "here", "d/keep"];

/// The links to files.
const TO_FILES: [&str; 4] = ["la", "lla", "lb", "d/file"];

/// The links that lead nowhere.
const TO_NOTHING: [&str; 5] = ["gone", "far", "me", "c1", "c2"];

fn world() -> World {
    let world = World::with(&FILES);
    for (path, target) in LINKS {
        world.link(path, target);
    }
    world
}

/// All that is there, from the top on. Paths look like `home/a`.
fn all(world: &World) -> Vec<(String, String)> {
    world.tree("/")
}

/// Writes a path as [`all`] does. Without a `/` at its start, it lies in `/home`.
fn whole(path: &str) -> String {
    match path.strip_prefix('/') {
        Some(path) => path.into(),
        None => format!("home/{path}"),
    }
}

/// Runs a line, and compares everything that is there before and after it. `gone` has the paths
/// that are not there any more, or that have other contents now, and `new` what came. Links end
/// with `@`, and folders with `/`. For a folder in `gone`, all that is in it is gone too.
#[track_caller]
fn check(world: &World, line: &str, result: u64, gone: &[&str], new: &[(&str, &str)]) {
    let mut expected = all(world);
    for path in gone {
        let path = whole(path);
        let before = expected.len();
        let is_in = |one: &str| one == path || path.ends_with('/') && one.starts_with(&path);
        expected.retain(|(one, _)| !is_in(one));
        assert!(expected.len() < before, "{path} was not there");
    }
    let new = new.iter();
    expected.extend(new.map(|(path, contents)| (whole(path), String::from(*contents))));
    expected.sort();
    let ran = world.run(line);
    assert_eq!(all(world), expected, "{line}: {ran:?}");
    assert_eq!((ran.result, ran.out.as_str()), (result, ""), "{line}");
    let name = line.split(' ').next().unwrap();
    assert_eq!(ran.errors.is_empty(), result == 0, "{line}: {ran:?}");
    let start = format!("{name}: ");
    assert!(ran.errors.lines().all(|row| row.starts_with(&start)));
}

/// Does the same in a new world with [`FILES`] and [`LINKS`].
#[track_caller]
fn changes(line: &str, gone: &[&str], new: &[(&str, &str)]) {
    let world = world();
    check(&world, line, 0, gone, new);
    world.give_memory_back();
}

/// Checks that a line fails there, and changes nothing.
#[track_caller]
fn refuses(line: &str) {
    let world = world();
    check(&world, line, 1, &[], &[]);
    world.give_memory_back();
}

/// Makes links from `1` to `count`, each to the next one, and the last one to `target`.
fn chain(world: &World, count: usize, target: &str) {
    for number in 1..count {
        world.link(&number.to_string(), &(number + 1).to_string());
    }
    world.link(&count.to_string(), target);
}

/// Returns a target of this length for something in the same folder.
fn long(length: usize, name: &str) -> String {
    let dots = "./".repeat((length - name.len()) / 2);
    // Two `/` count as one.
    let more = if dots.len() + name.len() < length {
        "/"
    } else {
        ""
    };
    format!("{dots}{more}{name}")
}

// rm

#[test]
fn rm_removes_a_link_and_not_its_target() {
    for link in [&TO_FOLDERS[..], &TO_FILES, &TO_NOTHING].concat() {
        for tool in ["rm", "rm -f", "rm -r", "rm -rf"] {
            changes(&format!("{tool} {link}"), &[&format!("{link}@")], &[]);
        }
    }
    changes("rm -r /home/ld ./here/la", &["ld@", "la@"], &[]);
    // All at once, also the target.
    changes(
        "rm c1 c2 lla la a",
        &["c1@", "c2@", "lla@", "la@", "a"],
        &[],
    );
    changes("rm -r ld d lld", &["ld@", "d/", "lld@"], &[]);
}

#[test]
fn rm_refuses_a_link_with_a_slash_at_its_end() {
    for link in [&TO_FOLDERS[..], &TO_FILES, &TO_NOTHING].concat() {
        for tool in ["rm", "rm -r"] {
            refuses(&format!("{tool} {link}/"));
            refuses(&format!("{tool} {link}//"));
        }
    }
}

/// With `-f`, `rm` says nothing about files that do not exist. But a link to a folder exists, its
/// target too, and nothing was removed.
#[test]
fn rm_with_f_does_not_hide_that_it_has_refused_a_link() {
    for link in TO_FOLDERS {
        refuses(&format!("rm -f {link}/"));
        refuses(&format!("rm -rf {link}/"));
    }
}

#[test]
fn rm_does_not_go_through_links_inside_a_folder() {
    let world = world();
    for (number, target) in [
        "..",
        "../..",
        "/",
        "/home",
        "/home/keep",
        "../keep/",
        "../keep/sub/deep",
        ".",
        "../d",
        "/bin",
        "/tmp",
        "../keep/k",
        "../lsub",
        "../here",
        "me",
    ]
    .into_iter()
    .enumerate()
    {
        world.link(&format!("d/sub/{number}"), target);
        // Also as the first one, before all files and folders.
        world.link(&format!("d/{number}"), target);
    }
    world.write("/bin/ls", b"ls");
    world.write("/tmp/t", b"t");
    check(&world, "rm -r d", 0, &["d/"], &[]);
}

#[test]
fn rm_follows_links_on_the_way_to_what_is_named() {
    changes("rm ld/x", &["d/x"], &[]);
    changes("rm -r lld/sub", &["d/sub/"], &[]);
    changes("rm -r d/keep/sub", &["keep/sub/"], &[]);
    changes("rm d/up/a", &["a"], &[]);
    changes("rm d/keep/../d/keep", &["d/keep@"], &[]);
    // `lsub/..` is `keep`, and not `/home`.
    changes("rm lsub/../x", &["keep/x"], &[]);
    changes("rm -r lsub/../sub", &["keep/sub/"], &[]);
    changes("rm -r lsub/deep/../../../e", &["e/"], &[]);
    refuses("rm lsub/../a");
    for path in ["la/x", "gone/x", "far/x", "me/x", "c1/x"] {
        refuses(&format!("rm -r {path}"));
    }
}

#[test]
fn rm_removes_no_folder_that_a_link_names_only_by_its_place() {
    for link in TO_FOLDERS {
        for end in ["/.", "/..", "/./", "/../", "/sub/..", "//."] {
            refuses(&format!("rm -r {link}{end}"));
            refuses(&format!("rm -rf {link}{end}"));
        }
    }
}

#[test]
fn rm_removes_links_in_deep_folders() {
    let world = World::with(&["keep/deep/deep/k", "y"]);
    let mut path = String::from("deep");
    for _ in 0..300 {
        path.push_str("/deep");
    }
    world.quietly(&format!("mkdir -p {path}"));
    let files = world.files();
    files.set_folder("/home").unwrap();
    for number in 0..300 {
        files.set_folder("deep").unwrap();
        files.make_link("/home/keep", &number.to_string()).unwrap();
        files.make_link("..", "up").unwrap();
    }
    world.quietly("rm -r deep y");
    assert_eq!(
        world.paths(),
        "keep/ keep/deep/ keep/deep/deep/ keep/deep/deep/k"
    );
}

// cp

#[test]
fn cp_follows_a_link_that_is_named() {
    for source in ["la", "lla", "here/la", "/home/lla", "lsub/../../la"] {
        changes(&format!("cp {source} new"), &[], &[("new", "a")]);
        changes(&format!("cp -r {source} new"), &[], &[("new", "a")]);
    }
    // The name is that of the link.
    changes("cp la lb e", &[], &[("e/la", "a"), ("e/lb", "b")]);
    changes("cp la le", &[], &[("e/la", "a")]);
    changes("cp la le/", &[], &[("e/la", "a")]);
    changes(
        "cp ld/x d/file lld/sub/../../e",
        &[],
        &[("e/x", "d/x"), ("e/file", "b")],
    );
    changes("cp lsub/../x new", &[], &[("new", "keep/x")]);
    changes("cp a lsub/../new", &[], &[("keep/new", "a")]);
    // The target of a link gets the contents, and the link stays.
    changes("cp a lb", &["b"], &[("b", "a")]);
    changes("cp b lla", &["a"], &[("a", "b")]);
}

#[test]
fn cp_with_r_follows_a_link_to_a_folder_that_is_named() {
    let d = [
        ("new/", ""),
        ("new/x", "d/x"),
        ("new/sub/", ""),
        ("new/sub/y", "d/sub/y"),
        ("new/file@", "../b"),
        ("new/keep@", "../keep"),
        ("new/up@", ".."),
    ];
    for source in [
        "d", "ld", "lld", "ld/", "ld/.", "lld//", "d/up/ld", "d/sub/..",
    ] {
        changes(&format!("cp -r {source} new"), &[], &d);
        refuses(&format!("cp {source} new"));
    }
    let inside: Vec<_> = d
        .iter()
        .map(|(path, contents)| (path.replace("new/", "e/ld/"), *contents))
        .collect();
    let inside: Vec<_> = inside
        .iter()
        .map(|(path, contents)| (path.as_str(), *contents))
        .collect();
    changes("cp -r ld e", &[], &inside);
    changes("cp -r ld le", &[], &inside);
}

#[test]
fn cp_copies_nothing_from_a_link_that_leads_nowhere() {
    for link in TO_NOTHING {
        for tool in ["cp", "cp -r"] {
            refuses(&format!("{tool} {link} new"));
            refuses(&format!("{tool} {link} e"));
            refuses(&format!("{tool} {link} a"));
            refuses(&format!("{tool} {link}/ new"));
        }
    }
    // The others are copied.
    let world = world();
    check(
        &world,
        "cp me a gone b e",
        1,
        &[],
        &[("e/a", "a"), ("e/b", "b")],
    );
    for target in ["far", "me", "c1", "la/", "gone/", "la/x", "gone/x", "me/x"] {
        refuses(&format!("cp b {target}"));
        refuses(&format!("cp -r keep {target}"));
    }
}

/// Every kind of target comes over as it is, also if it leads somewhere else from the new place.
#[test]
fn cp_with_r_copies_links_inside_as_links() {
    let world = world();
    let most = long(MAX_PATH, "x");
    let targets = [
        "x",
        "../a",
        "/home/a",
        "sub/",
        "..",
        ".",
        "/",
        "nothing",
        "me",
        "/bin/ls",
        "a//b/../c/.",
        "../../../../a",
        "ü",
        "a:b",
        " ",
        "\u{1b}[2J",
        &most,
        &"n".repeat(MAX_PATH),
    ];
    world.add("s/x");
    world.add("s/in/x");
    let mut new = vec![
        ("new/".to_owned(), ""),
        ("new/x".into(), "s/x"),
        ("new/in/".into(), ""),
        ("new/in/x".into(), "s/in/x"),
    ];
    for (number, target) in targets.into_iter().enumerate() {
        for folder in ["", "in/"] {
            world.link(&format!("s/{folder}{number}"), target);
            new.push((format!("new/{folder}{number}@"), target));
        }
    }
    let new: Vec<_> = new
        .iter()
        .map(|(path, text)| (path.as_str(), *text))
        .collect();
    check(&world, "cp -r s new", 0, &[], &new);
}

#[test]
fn cp_replaces_links_and_files_in_the_target_by_links() {
    let world = World::with(&["d/x", "d/y", "d/z", "to/x", "to/y", "keep/x", "keep/k"]);
    world.quietly("rm d/x d/y d/z");
    world.link("d/x", "one");
    world.link("d/y", "../keep");
    world.link("d/z", "../keep/k");
    // A file, a link to a file and one to a folder are in the way.
    world.quietly("rm to/y");
    world.link("to/y", "../keep/x");
    world.link("to/z", "../keep");
    let new = [
        ("to/x@", "one"),
        ("to/y@", "../keep"),
        ("to/z@", "../keep/k"),
    ];
    check(&world, "cp -r d/. to", 0, &["to/x", "to/y@", "to/z@"], &new);
    // Once more, which changes nothing.
    check(&world, "cp -r d/. to", 0, &[], &[]);
}

#[test]
fn cp_replaces_no_folder_by_a_link_and_no_link_by_a_folder() {
    let world = World::with(&["d/k", "to/sub/y", "keep/sub/y", "keep/k", "f/sub/y", "f/k"]);
    world.link("d/sub", "../keep/sub");
    check(&world, "cp -r d/. to", 1, &[], &[("to/k", "d/k")]);
    // The other way round. `keep/sub` would get another `y`.
    world.quietly("rm -r to/sub to/k");
    world.link("to/sub", "../keep/sub");
    check(&world, "cp -r f/. to", 1, &[], &[("to/k", "f/k")]);
    world.link("nothing", "none");
    check(&world, "cp -r f nothing", 1, &[], &[]);
}

/// `e` is named, but nobody has named `keep`. On Linux, `cp` refuses this too.
#[test]
fn cp_with_r_does_not_put_a_folder_into_a_link_that_is_not_named() {
    let world = World::with(&["d/x", "d/k", "e/", "keep/k"]);
    world.link("e/d", "../keep");
    check(&world, "cp -r d e", 1, &[], &[]);
}

/// The same with a file. Its contents would go into `keep/k`, as they do on Linux.
#[test]
fn cp_with_r_does_not_write_through_a_link_that_is_not_named() {
    for line in ["cp -r d e", "cp -r d/. e/d", "cp -r ld/. le/d"] {
        let world = World::with(&["d/k", "e/d/", "keep/k"]);
        world.link("ld", "d");
        world.link("le", "e");
        world.link("e/d/k", "../../keep/k");
        let keep = world.tree("/home/keep");
        world.run(line);
        assert_eq!(world.tree("/home/keep"), keep, "{line}");
    }
}

/// Everything else is copied. On Linux, `cp` writes `d/k` to where the link `e/k` leads.
#[test]
fn cp_with_r_leaves_a_link_in_the_target_and_goes_on() {
    let links = [
        ("file", "keep/k"),
        ("folder", "keep"),
        ("nothing", "none"),
        ("me", "e/me"),
    ];
    for sub in ["", "sub/"] {
        // They are files in one case, and folders in the other.
        for end in ["", "/x"] {
            let world = World::with(&["d/", "e/", "keep/k", "keep/x"]);
            world.add(&format!("d/{sub}a"));
            world.add(&format!("d/{sub}z"));
            world.add(&format!("e/{sub}"));
            for (name, target) in links {
                world.add(&format!("d/{sub}{name}{end}"));
                world.link(&format!("e/{sub}{name}"), &format!("/home/{target}"));
            }
            let new = ["a", "z"].map(|name| (format!("e/{sub}{name}"), format!("d/{sub}{name}")));
            let new = new
                .each_ref()
                .map(|(to, from)| (to.as_str(), from.as_str()));
            check(&world, "cp -r d/. e", 1, &[], &new);
            // One message for each link.
            let ran = world.run("cp -r d/. e");
            assert_eq!(ran.errors.lines().count(), links.len(), "{ran:?}");
        }
    }
}

/// The page speaks of `cp -r`, and of every file that would have to go through a link inside the
/// target. It does not matter whether the file was named itself.
#[test]
fn cp_with_r_does_not_write_a_named_file_through_a_link() {
    for line in ["cp -r k e", "cp -r k d e", "cp -r d/k e/"] {
        for target in ["../keep/k", "../keep/new"] {
            let world = World::with(&["k", "d/k", "e/", "keep/k"]);
            world.link("e/k", target);
            let keep = world.tree("/home/keep");
            let ran = world.run(line);
            assert_eq!(world.tree("/home/keep"), keep, "{line}: {ran:?}");
            assert_eq!(ran.result, 1, "{line}");
        }
    }
}

/// The link is a copy that the same command has made, so this can also happen if `e` was empty before. On
/// Linux, `cp` refuses it only if the link leads to nothing.
#[test]
fn cp_does_not_write_through_a_link_that_it_has_made_itself() {
    for line in ["cp -r d/. f/. e", "cp -r d f/d e", "cp -r d/. f/k e"] {
        let world = World::with(&["d/", "f/k", "f/d/k", "keep/k", "e/"]);
        world.link("d/k", "../keep/k");
        // In `e/d`, it has to lead there too.
        world.link("e/keep", "../keep");
        let keep = world.tree("/home/keep");
        world.run(line);
        assert_eq!(world.tree("/home/keep"), keep, "{line}");
    }
}

#[test]
fn cp_puts_no_folder_into_a_link_that_it_has_made_itself() {
    let world = World::with(&["d/", "f/sub/k", "keep/k", "e/"]);
    world.link("d/sub", "../keep");
    check(&world, "cp -r d/. f/. e", 1, &[], &[("e/sub@", "../keep")]);
}

#[test]
fn a_file_is_the_same_also_through_a_link() {
    for line in [
        "cp la a",
        "cp a la",
        "cp a lla",
        "cp la lla",
        "cp la la",
        "cp -r la a",
        "cp a here/a",
        "cp a here",
        "cp la d/up/a",
        "cp ld/x d",
        "cp d/x ld",
        "cp lsub/../x keep",
        "cp d/file b",
        "cp b d/file",
        "mv a here/a",
        "mv a d/up",
        "mv ld/x d",
        "mv ld/x lld",
        "mv la here/la",
        "mv la here",
        "mv lsub/../x keep/x",
        "cat la >> a",
        "cat a >> la",
        "cat lla >> la",
        "cat b a >> here/la",
        "cat d/keep/x >> lsub/../x",
    ] {
        let world = world();
        let before = all(&world);
        let ran = world.run(line);
        assert_eq!((ran.result, ran.out.as_str()), (1, ""), "{line}");
        assert!(!ran.errors.is_empty(), "{line}");
        if line.starts_with("cat b") {
            // `b` is another file, so it was added.
            assert_eq!(world.read("a"), b"ab");
        } else {
            assert_eq!(all(&world), before, "{line}");
        }
        world.give_memory_back();
    }
}

#[test]
fn a_folder_cannot_lie_in_itself_also_through_a_link() {
    for end in [
        "d",
        "ld",
        "d/sub",
        "ld/sub/new",
        "lld/new",
        "d/up/d",
        "d/up/ld/new",
        "lsub/../../d/sub",
        "d/keep/../ld",
        "/home/lld/sub/",
    ] {
        for source in ["d", "ld", "lld/", "d/up/d", "/home/d", "lsub/../../d"] {
            refuses(&format!("cp -r {source} {end}"));
        }
        for source in ["d", "d/", "d/up/d", "/home/d", "lsub/../../d"] {
            refuses(&format!("mv {source} {end}"));
        }
    }
    refuses("cp -r here e");
    refuses("cp -r here new");
    refuses("cp -r d/up d/keep/new");
}

/// It only looks as if the target were in the source.
#[test]
fn a_link_in_a_folder_can_lead_out_of_it() {
    changes("mv d/x d/keep/sub", &["d/x"], &[("keep/sub/x", "d/x")]);
    let new = [("keep/sub/sub/", ""), ("keep/sub/sub/y", "d/sub/y")];
    changes("cp -r d/sub d/keep/sub", &[], &new);
    let world = World::with(&["d/x", "keep/"]);
    world.link("d/keep", "../keep");
    let new = [
        ("keep/d/", ""),
        ("keep/d/x", "d/x"),
        ("keep/d/keep@", "../keep"),
    ];
    check(&world, "cp -r d d/keep", 0, &[], &new);
    check(&world, "rm -r keep/d", 0, &["keep/d/"], &[]);
    check(&world, "mv d d/keep", 0, &["d/"], &new);
}

#[test]
fn cp_does_not_lose_one_of_two_files_with_the_same_name() {
    // `la` names `a` too, but the copies have two names.
    changes("cp a la e", &[], &[("e/a", "a"), ("e/la", "a")]);
    let world = World::with(&["p/f", "keep/f", "e/"]);
    world.link("q", "keep");
    world.link("r", "keep/f");
    check(&world, "cp p/f q/f e", 1, &[], &[("e/f", "p/f")]);
    world.quietly("rm p/f");
    check(&world, "mv e/f q/f p", 1, &["e/f"], &[("p/f", "p/f")]);
}

// mv

#[test]
fn mv_renames_the_link_itself() {
    for (link, target) in LINKS {
        let world = world();
        let files = world.files();
        let before = files.look_at(&format!("/home/{link}"), false).unwrap();
        let old = format!("{link}@");
        check(
            &world,
            &format!("mv {link} new"),
            0,
            &[&old],
            &[("new@", target)],
        );
        // It is still the same link, and no new one.
        assert_eq!(files.look_at("/home/new", false), Ok(before));
        check(
            &world,
            "mv new keep/sub",
            0,
            &["new@"],
            &[("keep/sub/new@", target)],
        );
        assert_eq!(files.look_at("/home/keep/sub/new", false), Ok(before));
        world.give_memory_back();
    }
    for link in [&TO_FOLDERS[..], &TO_FILES, &TO_NOTHING].concat() {
        refuses(&format!("mv {link}/ new"));
        refuses(&format!("mv {link}/ e"));
        refuses(&format!("mv {link}/. e"));
    }
}

/// They may lead somewhere else from the new place.
#[test]
fn mv_leaves_links_inside_a_folder_as_they_are() {
    let inside = [
        ("e/d/", ""),
        ("e/d/x", "d/x"),
        ("e/d/sub/", ""),
        ("e/d/sub/y", "d/sub/y"),
        ("e/d/file@", "../b"),
        ("e/d/keep@", "../keep"),
        ("e/d/up@", ".."),
    ];
    changes("mv d e", &["d/"], &inside);
    changes("mv d le", &["d/"], &inside);
}

#[test]
fn mv_replaces_a_link_and_not_its_target() {
    changes("mv a lb", &["a", "lb@"], &[("lb", "a")]);
    changes("mv a gone", &["a", "gone@"], &[("gone", "a")]);
    changes("mv lb la", &["lb@", "la@"], &[("la@", "/home/b")]);
    changes("mv ld la", &["ld@", "la@"], &[("la@", "d")]);
    changes("mv lb d/x", &["lb@", "d/x"], &[("d/x@", "/home/b")]);
    // In a folder too.
    let world = World::with(&["d/k", "e/", "keep/k", "file"]);
    world.link("e/k", "../keep/k");
    world.link("e/file", "../keep");
    let new = [("e/k", "d/k"), ("e/file", "file")];
    let gone = ["d/k", "file", "e/k@", "e/file@"];
    check(&world, "mv d/k file e", 0, &gone, &new);
}

#[test]
fn mv_replaces_no_folder_by_a_link_and_no_link_by_a_folder() {
    refuses("mv d la");
    refuses("mv d gone");
    refuses("mv d lb/");
    let world = World::with(&["d/x", "e/", "l/d/", "keep/k"]);
    world.link("e/d", "../keep");
    world.link("d/l", "../keep");
    check(&world, "mv d e", 1, &[], &[]);
    check(&world, "mv d/l .", 1, &[], &[]);
    check(&world, "mv e/d l", 1, &[], &[]);
}

#[test]
fn mv_follows_links_to_the_folder_that_it_fills() {
    changes("mv a le", &["a"], &[("e/a", "a")]);
    changes(
        "mv a la le/",
        &["a", "la@"],
        &[("e/a", "a"), ("e/la@", "a")],
    );
    changes("mv ld le", &["ld@"], &[("e/ld@", "d")]);
    changes("mv a lsub/..", &["a"], &[("keep/a", "a")]);
    changes("mv a lsub/../new", &["a"], &[("keep/new", "a")]);
    changes("mv lld/x lsub", &["d/x"], &[("keep/sub/x", "d/x")]);
    // This is the link itself, and it goes into the folder to which it leads.
    changes("mv ld d", &["ld@"], &[("d/ld@", "d")]);
    changes("mv ld ld", &["ld@"], &[("d/ld@", "d")]);
    refuses("mv a b la");
    refuses("mv a b gone");
    refuses("mv a la/");
    refuses("mv a gone/");
    refuses("mv a la/x");
    refuses("mv a me/x");
}

/// There, `mv` makes a new link. It leads to the same words, and so perhaps to another file.
#[test]
fn mv_to_another_place_makes_a_new_link() {
    let long = long(MAX_PATH, "x");
    let strange = "n".repeat(MAX_PATH);
    let more = [("long", long.as_str()), ("strange", &strange), ("top", "/")];
    for (link, target) in LINKS.into_iter().chain(more) {
        let world = world();
        for (link, target) in more {
            world.link(link, target);
        }
        let old = format!("{link}@");
        let name = link.rsplit('/').next().unwrap();
        let there = format!("/tmp/{name}@");
        check(
            &world,
            &format!("mv {link} /tmp"),
            0,
            &[&old],
            &[(&there, target)],
        );
        // And back, under another name.
        let line = format!("mv /tmp/{name} e/new");
        check(&world, &line, 0, &[&there], &[("e/new@", target)]);
        refuses(&format!("mv {link}/ /tmp"));
        world.give_memory_back();
    }
}

#[test]
fn mv_to_another_place_replaces_what_can_be_replaced() {
    let world = world();
    world.write("/tmp/la", b"file");
    world.link("/tmp/lb", "la");
    world.add("/tmp/ld/x");
    world.add("/tmp/here/");
    check(
        &world,
        "mv la lb /tmp",
        0,
        &["la@", "lb@", "/tmp/la", "/tmp/lb@"],
        &[("/tmp/la@", "a"), ("/tmp/lb@", "/home/b")],
    );
    // No link takes the place of a folder.
    check(&world, "mv ld /tmp", 1, &[], &[]);
    check(&world, "mv here /tmp", 1, &[], &[]);
    // Files and folders must be copied, also if a link leads to the other place.
    world.link("t", "/tmp");
    check(&world, "mv a t", 1, &[], &[]);
    check(&world, "mv d t/new", 1, &[], &[]);
    // The second one would replace the first.
    world.add("p/");
    world.link("p/me", "p");
    check(&world, "mv me p/me t", 1, &["me@"], &[("/tmp/me@", "me")]);
}

// Folders that nobody can change

#[test]
fn links_change_nothing_in_bin_and_usr() {
    let make = || {
        let world = world();
        world.write("/bin/ls", b"ls");
        world.link("/bin/l", "ls");
        world.files().make_folder("/usr").unwrap();
        world.files().make_folder("/usr/lib").unwrap();
        world.write("/usr/lib/f", b"f");
        world.link("/usr/lib/l", "f");
        world.link("/usr/sub", "lib");
        world.link("bin", "/bin");
        world.link("usr", "/usr");
        world.link("ls", "/bin/ls");
        world.link("new", "/usr/lib/new");
        world.link("f", "../usr/lib/f");
        world
    };
    for line in [
        "rm bin/ls",
        "rm -rf bin/ls",
        "rm /bin/l",
        "rm -r usr/lib",
        "rm /usr/sub",
        "rm -r usr/sub/l",
        "rm -r /usr",
        "cp a bin",
        "cp a ls",
        "cp a f",
        "cp a new",
        "cp a usr/sub/../new",
        "cp -r d bin",
        "cp -r d usr/lib/new",
        "mv a bin",
        "mv la bin",
        "mv la ls bin",
        "mv la /usr/sub",
        "mv la usr/lib/l",
        "mv /bin/l .",
        "mv /bin/l e/l",
        "mv /usr/sub .",
        "mv usr/lib/l /tmp",
        "mv usr/lib /tmp",
        "mv /bin/l /usr/lib",
        "mkdir bin/new",
        "mkdir -p usr/sub/new/x",
        "mkdir new",
        "mkdir -p new",
    ] {
        let world = make();
        check(&world, line, 1, &[], &[]);
        world.give_memory_back();
    }
    let world = make();
    // The links to them belong to the user.
    let gone = ["bin@", "usr@", "ls@", "new@"];
    check(&world, "rm -r bin usr ls new", 0, &gone, &[]);
    let copied = [
        ("e/usr/", ""),
        ("e/usr/lib/", ""),
        ("e/usr/lib/f", "f"),
        ("e/usr/lib/l@", "f"),
        ("e/usr/sub@", "lib"),
    ];
    check(&world, "cp -r /usr e", 0, &[], &copied);
    check(
        &world,
        "cp /bin/l e/usr/sub/l2",
        0,
        &[],
        &[("e/usr/lib/l2", "ls")],
    );
    check(&world, "rm -r e/usr", 0, &["e/usr/"], &[]);
}

#[test]
fn who_may_only_read_changes_nothing_through_a_link() {
    let world = world();
    world.link("t", "/tmp");
    world.link("/tmp/l", "x");
    world.forbid_changes();
    for line in [
        "rm la",
        "rm -rf ld",
        "rm -r d",
        "cp a lb",
        "cp a gone",
        "cp -r ld new",
        "mv la new",
        "mv la /tmp",
        "mv la t",
        "mv /tmp/l .",
        "mv /tmp/l la",
        "mkdir ld/new",
    ] {
        check(&world, line, 1, &[], &[]);
    }
}

#[test]
fn a_stick_gets_no_links() {
    let make = || {
        let world = World::with_stick(&["old", "d/", "d/k", "sub/"]);
        for path in ["a", "d/k", "d/x", "d/z", "keep/"] {
            world.add(path);
        }
        world.link("d/new", "x");
        world.link("d/file", "../a");
        world.link("d/sub", "../keep");
        world.link("old", "a");
        world.link("la", "a");
        world.link("ld", "d");
        world.link("usb", "/usb");
        world
    };
    // Whoever is named is followed.
    check(&make(), "cp la usb", 0, &[], &[("/usb/la", "a")]);
    check(&make(), "cp la usb/x/../new", 0, &[], &[("/usb/new", "a")]);
    let world = make();
    check(
        &world,
        "cp old usb/OLD",
        0,
        &["/usb/old"],
        &[("/usb/old", "a")],
    );
    check(&world, "cp usb/d/k e", 0, &[], &[("e", "d/k")]);
    check(&world, "rm usb/D/K", 0, &["/usb/d/k"], &[]);
    // The files go there, and each link is an error. What was there stays.
    let new = [("/usb/d/x", "d/x"), ("/usb/d/z", "d/z")];
    let world = make();
    check(&world, "cp -r d /usb", 1, &[], &new);
    assert_eq!(world.run("cp -r d usb").errors.lines().count(), 3);
    // None can be moved there either.
    for line in [
        "mv la usb",
        "mv la /usb/new",
        "mv ld /usb",
        "mv la /usb/none/new",
        "mv ld usb/d",
        "mv usb/old la",
        "mv usb/d .",
    ] {
        check(&make(), line, 1, &[], &[]);
    }
}

/// A stick has no links, so nothing can take the place of the file there.
#[test]
fn a_link_that_cannot_lie_on_a_stick_removes_nothing_there() {
    for line in [
        "mv old /usb",
        "mv la /usb/old",
        "mv la /usb/OLD",
        "mv la usb/d/k",
        "cp -r d /usb",
        "cp -r d/. usb/d",
    ] {
        let world = World::with_stick(&["old", "d/", "d/k"]);
        world.add("a");
        world.add("d/");
        world.link("d/k", "../a");
        world.link("old", "a");
        world.link("la", "a");
        world.link("usb", "/usb");
        check(&world, line, 1, &[], &[]);
    }
}

// Tools that only read

#[test]
fn cat_and_the_others_follow_links() {
    let world = world();
    for (line, out) in [
        ("cat la lla lb d/file here/a", "aabba"),
        ("cat ld/x lsub/../x lsub/y", "d/xkeep/xkeep/sub/y"),
        ("cat ld/keep/../b", "b"),
        ("head lb", "b"),
        ("tail lla", "a"),
        ("sort lb la", "a\nb\n"),
        ("grep b la lb", "lb:b\n"),
        ("wc -c ld/x", "3 ld/x\n"),
    ] {
        let ran = world.run(line);
        assert_eq!((ran.result, ran.errors.as_str()), (0, ""), "{line}");
        assert_eq!(ran.out.trim_start(), out, "{line}");
    }
    for tool in ["cat", "wc", "head", "tail", "sort", "grep b"] {
        for link in TO_NOTHING.iter().chain(&TO_FOLDERS).chain(&["la/", "la/x"]) {
            let ran = world.run(&format!("{tool} {link}"));
            assert_ne!(ran.result, 0, "{tool} {link}");
            assert!(!ran.errors.is_empty(), "{tool} {link}");
        }
        // The next file still comes.
        let ran = world.run(&format!("{tool} me lb"));
        assert!(ran.result != 0 && ran.out.contains('b'), "{ran:?}");
    }
}

#[test]
fn ls_shows_links_and_with_l_their_targets() {
    let world = world();
    let names = "a\nb\nc1\nc2\nd\ne\nfar\ngone\nhere\nkeep\nla\nlb\nld\nle\nlla\nlld\nlsub\nme\n";
    assert_eq!(world.run("ls"), ran(0, names, ""));
    assert_eq!(world.run("ls here"), ran(0, names, ""));
    let time = "2026-06-28 00:00";
    let long = |rows: &[&str]| -> String {
        let rows = rows.iter();
        rows.map(|row| row.replace('T', time) + "\n").collect()
    };
    let d = long(&[
        "l 4 T file -> ../b",
        "l 7 T keep -> ../keep",
        "d 0 T sub",
        "l 2 T up -> ..",
        "- 3 T x",
    ]);
    // With `-l`, only a `/` at the end leads into the folder.
    for path in ["d", "ld/", "lld/", "ld/.", "d/up/ld/"] {
        assert_eq!(
            world.run(&format!("ls -l {path}")),
            ran(0, &d, ""),
            "{path}"
        );
    }
    for path in ["d", "ld", "ld/", "lld"] {
        let out = "file\nkeep\nsub\nup\nx\n";
        assert_eq!(world.run(&format!("ls {path}")), ran(0, out, ""), "{path}");
    }
    for (link, target) in LINKS {
        let out = long(&[&format!("l {} T {link} -> {target}", target.len())]);
        assert_eq!(world.run(&format!("ls -l {link}")), ran(0, &out, ""));
    }
    // Links to files and to nothing are shown themselves.
    for link in TO_FILES.iter().chain(&TO_NOTHING) {
        let out = format!("{link}\n");
        assert_eq!(world.run(&format!("ls {link}")), ran(0, &out, ""));
        assert_eq!(world.run(&format!("ls -l {link}/")).result, 2, "{link}");
        assert_eq!(world.run(&format!("ls {link}/")).result, 2, "{link}");
    }
    // `..` is the folder above the target.
    let out = world.run("ls -a lsub/..").out;
    assert_eq!(out, ".\n..\nk\nsub\nx\n");
}

#[test]
fn ls_shows_every_target() {
    let world = World::new();
    let most = "n".repeat(MAX_PATH);
    world.link("a", &most);
    world.link("b", "x\u{1b}[2J\n\u{9b}y");
    let out = world.run("ls -l").out;
    assert_eq!(
        out,
        format!(
            "l 1024 2026-06-28 00:00 a -> {most}\n\
        l    9 2026-06-28 00:00 b -> x\u{1b}[2J\n\u{9b}y\n"
        )
    );
    // Whoever has made the link cannot control the terminal.
    world.set_columns(80);
    let out = world.run("ls -l b").out;
    assert!(out.ends_with("x?[2J??y\n"), "{out:?}");
    assert!(world.run("ls -l").out.contains(&most));
}

#[test]
fn find_does_not_follow_links_inside_a_folder() {
    let world = world();
    let below = ["/file", "/keep", "/sub", "/sub/y", "/up", "/x"];
    for (path, before) in [("d", "d"), ("ld/", "ld"), ("lld/", "lld"), ("ld/.", "ld/.")] {
        let mut out = format!("{path}\n");
        for name in below {
            out += &format!("{before}{name}\n");
        }
        assert_eq!(world.run(&format!("find {path}")), ran(0, &out, ""));
    }
    // A link is neither a file nor a folder, but it has a name.
    for (line, out) in [
        ("find d -type f", "d/sub/y\nd/x\n"),
        ("find d -type d", "d\nd/sub\n"),
        ("find d -name keep", "d/keep\n"),
        ("find d -name k* -type d", ""),
        ("find la me gone", "la\nme\ngone\n"),
        ("find la -type f", ""),
        ("find lsub/.. -name z", "lsub/../sub/deep/z\n"),
    ] {
        assert_eq!(world.run(line), ran(0, out, ""), "{line}");
    }
    // It ends, although links lead back.
    let ran = world.run("find /home");
    assert_eq!(
        (ran.result, ran.out.lines().count()),
        (0, all(&world).len() - 2)
    );
    assert_eq!(world.run("find gone/").result, 1);
}

#[test]
fn grep_with_r_does_not_follow_links_inside_a_folder() {
    let world = world();
    // `d/file` leads to `b`, and `d/keep` and `d/up` to more.
    assert_eq!(world.run("grep -r b d").out, "d/sub/y:d/sub/y\n");
    assert_eq!(world.run("grep -r e d"), ran(1, "", ""));
    let out = "a:a\n";
    assert_eq!(world.run("grep -r a"), ran(0, out, ""));
    // One that is named is followed.
    assert_eq!(world.run("grep -r b lb"), ran(0, "b\n", ""));
    let out = "ld/sub/y:d/sub/y\nld/x:d/x\n";
    assert_eq!(world.run("grep -r d ld"), ran(0, out, ""));
    let out = "lsub/deep/z:keep/sub/deep/z\nlsub/y:keep/sub/y\n";
    assert_eq!(world.run("grep -r k lsub/"), ran(0, out, ""));
    assert_eq!(world.run("grep -r b me").result, 2);
}

// The rest

#[test]
fn mkdir_makes_nothing_in_place_of_a_link() {
    for link in [&TO_FOLDERS[..], &TO_FILES, &TO_NOTHING].concat() {
        refuses(&format!("mkdir {link}"));
    }
    for link in TO_FOLDERS {
        // An existing one is no error.
        changes(&format!("mkdir -p {link}"), &[], &[]);
        changes(&format!("mkdir -p {link}/"), &[], &[]);
    }
    for link in TO_FILES.iter().chain(&TO_NOTHING) {
        refuses(&format!("mkdir -p {link}"));
        refuses(&format!("mkdir -p {link}/x"));
        refuses(&format!("mkdir {link}/x"));
    }
    changes("mkdir ld/new", &[], &[("d/new/", "")]);
    changes("mkdir lsub/../new", &[], &[("keep/new/", "")]);
    let new = [("keep/new/", ""), ("keep/new/x/", "")];
    changes("mkdir -p lsub/../new/x", &[], &new);
    changes("mkdir -p d/keep/new/x", &[], &new);
}

#[test]
fn a_path_can_lead_through_40_links() {
    let world = World::with(&["a", "d/x", "e/"]);
    chain(&world, MAX_LINKS + 1, "a");
    world.go_to("/home/d");
    chain(&world, MAX_LINKS + 1, "/home/d");
    world.go_to("/home");
    // From `2` on, there are 40.
    assert_eq!(world.run("cat 2"), ran(0, "a", ""));
    assert_eq!(world.run("cat 1").result, 1);
    assert_eq!(world.run("cat d/2/x"), ran(0, "d/x", ""));
    assert_eq!(world.run("cat d/1/x").result, 1);
    // Both links of the path count.
    world.link("y", "d/2/x");
    assert_eq!(world.run("cat y").result, 1);
    assert_eq!(world.run("ls d/2/x"), ran(0, "d/2/x\n", ""));
    assert_eq!(world.run("ls 1 2"), ran(0, "1\n2\n", ""));
    check(&world, "cp 2 new", 0, &[], &[("new", "a")]);
    check(&world, "cp 1 new", 1, &[], &[]);
    check(&world, "cp new 2", 0, &["a"], &[("a", "a")]);
    check(&world, "cp -r d/1 new2", 1, &[], &[]);
    check(&world, "cp a d/1", 1, &[], &[]);
    check(&world, "cp a d/2/new", 0, &[], &[("d/new", "a")]);
    check(&world, "rm -r d/1/new", 1, &[], &[]);
    check(&world, "rm -r d/2/new", 0, &["d/new"], &[]);
    check(&world, "mkdir d/2/new d/1/new", 1, &[], &[("d/new/", "")]);
    // The links themselves can be longer chains.
    check(&world, "mv 1 e", 0, &["1@"], &[("e/1@", "2")]);
    check(&world, "mv e/1 /tmp", 0, &["e/1@"], &[("/tmp/1@", "2")]);
    check(&world, "rm -r d", 0, &["d/"], &[]);
}

/// Every path below begins at the top folder of the tool, and no link leads out of it.
#[test]
fn a_tool_that_sees_only_one_folder_stays_in_it() {
    let make = || {
        let world = World::with(&["a", "secret", "work/a", "work/d/x", "work/d/secret", "a/"]);
        world.link("work/abs", "/a");
        world.link("work/d/abs", "/d");
        world.link("work/out", "../secret");
        world.link("work/top", "/home/secret");
        world.link("work/up", "..");
        world.link("work/d/up", "../../..");
        world.let_see_only("/home/work");
        world.go_to("/home/work/d");
        world
    };
    for (line, result, gone, new) in [
        ("cp ../abs new", 0, &[][..], &[("work/d/new", "work/a")][..]),
        ("cp x ../abs", 0, &["work/a"], &[("work/a", "work/d/x")]),
        ("cp ../out new", 1, &[], &[]),
        ("cp ../top new", 1, &[], &[]),
        ("rm up/a", 0, &["work/a"], &[]),
        ("rm up/up/up/a", 0, &["work/a"], &[]),
        ("rm up", 0, &["work/d/up@"], &[]),
        ("rm -r /d", 0, &["work/d/"], &[]),
        ("rm -r abs/abs", 0, &["work/d/abs@"], &[]),
        ("mv x up/up", 0, &["work/d/x"], &[("work/x", "work/d/x")]),
        ("mv x ../up", 0, &["work/d/x"], &[("work/x", "work/d/x")]),
        ("mkdir ../up/new", 0, &[], &[("work/new/", "")]),
    ] {
        let world = make();
        let gone: Vec<_> = gone.to_vec();
        check(&world, line, result, &gone, new);
        world.give_memory_back();
    }
}

// fetch

/// Fetches a page with the text `page` into this file.
fn fetch(world: World, path: &str) -> (Online, u64) {
    let online = Online::with(world);
    online.serve([text("HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\npage")]);
    let ran = online.world.run(&format!("fetch -o {path} 10.0.2.2"));
    assert_eq!(
        (ran.result == 0, ran.out.as_str()),
        (ran.errors.is_empty(), "")
    );
    (online, ran.result)
}

#[test]
fn fetch_replaces_the_file_to_which_a_link_leads() {
    for (path, file) in [
        ("la", "a"),
        ("lla", "a"),
        ("here/lla", "a"),
        ("lb", "b"),
        ("d/file", "b"),
        ("ld/file", "b"),
        ("lld/x", "d/x"),
        ("lsub/../x", "keep/x"),
        ("d/deep", "keep/sub/deep/z"),
        ("d/abs", "b"),
        ("ld/abs", "b"),
        ("gone", "nothing"),
    ] {
        let world = world();
        world.link("d/abs", "/home/b");
        // `..` in it begins at the target of `keep`.
        world.link("d/deep", "keep/sub/../../keep/sub/deep/z");
        let mut expected = world.tree("/home");
        expected.retain(|(path, _)| path != file);
        expected.push((file.into(), "page".into()));
        expected.sort();
        let (online, result) = fetch(world, path);
        assert_eq!(
            (result, online.world.tree("/home")),
            (0, expected),
            "{path}"
        );
        online.world.give_memory_back();
    }
}

/// The server follows such a link, so `cat` and `cp` do too.
#[test]
fn fetch_follows_a_target_that_is_as_long_as_allowed() {
    for length in MAX_PATH - 8..=MAX_PATH {
        for path in ["l", "d/l"] {
            let world = World::with(&["a", "d/a"]);
            world.link(path, &long(length, "a"));
            let file = path.replace('l', "a");
            assert_eq!(world.run(&format!("cat {path}")), ran(0, &file, ""));
            let (online, result) = fetch(world, path);
            let read = online.world.read(&file);
            assert_eq!((result, read), (0, b"page".into()), "{path} {length}");
            online.world.give_memory_back();
        }
    }
}

#[test]
fn fetch_leaves_everything_if_the_link_leads_to_no_place_for_a_file() {
    for path in [
        "ld", "here", "far", "me", "c1", "la/", "ld/", "gone/", "la/x", "ls", "new",
    ] {
        let world = world();
        world.write("/bin/ls", b"ls");
        world.link("ls", "/bin/ls");
        world.link("new", "/bin/new");
        let before = all(&world);
        let (online, result) = fetch(world, path);
        assert_eq!((result, all(&online.world)), (1, before), "{path}");
        online.world.give_memory_back();
    }
}

/// The new file lies beside the target, so that is where something can be in the way. It can be a
/// link too, and nothing goes through that one.
#[test]
fn fetch_stops_if_there_is_something_beside_the_target() {
    for target in ["keep/k", "none", "keep", "keep/k.new"] {
        for (path, new) in [("la", "a.new"), ("a", "a.new"), ("gone", "nothing.new")] {
            let world = world();
            world.link(new, target);
            let before = all(&world);
            let (online, result) = fetch(world, path);
            assert_eq!((result, all(&online.world)), (1, before), "{path}");
            online.world.give_memory_back();
        }
    }
    // Beside the link, it does not matter.
    let world = world();
    world.link("lb.new", "keep/k");
    let (online, result) = fetch(world, "lb");
    assert_eq!((result, online.world.read("b")), (0, b"page".into()));
    assert_eq!(online.world.read("keep/k"), b"keep/k");
}

#[test]
fn a_fetch_that_breaks_off_leaves_the_target() {
    let world = world();
    let before = all(&world);
    let online = Online::with(world);
    let half = "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\npage";
    for path in ["la", "gone"] {
        online.serve([text(half).then(RESET)]);
        let ran = online.world.run(&format!("fetch -o {path} 10.0.2.2"));
        assert_eq!((ran.result, all(&online.world)), (1, before.clone()));
    }
}

#[test]
fn fetch_follows_a_link_to_a_stick() {
    for (path, file) in [
        ("usb/old", "/usb/old"),
        ("usb/new", "/usb/new"),
        ("l", "/usb/old"),
        ("usb/d/../new", "/usb/new"),
    ] {
        let world = World::with_stick(&["old", "d/"]);
        world.link("usb", "/usb");
        world.link("l", "usb/OLD");
        let home = world.tree("/home");
        let (online, result) = fetch(world, path);
        assert_eq!((result, online.world.read(file)), (0, b"page".into()));
        assert_eq!(online.world.tree("/home"), home, "{path}");
        online.world.give_memory_back();
    }
}

/// The chain has 40 links, as many as a path can lead through.
#[test]
fn fetch_follows_40_links() {
    let world = World::with(&["a"]);
    chain(&world, MAX_LINKS + 1, "a");
    let (online, result) = fetch(world, "2");
    assert_eq!((result, online.world.read("a")), (0, b"page".into()));
    online.world.write("a", b"old");
    online.serve([text("HTTP/1.1 200 OK\r\n\r\npage")]);
    assert_eq!(online.world.run("fetch -o 1 10.0.2.2").result, 1);
    assert_eq!(online.world.read("a"), b"old");
}

/// Otherwise the tests above would notice nothing.
#[test]
fn the_tests_see_links() {
    let world = world();
    // `bin`, `home` and `tmp`, and five folders on the way to the files.
    assert_eq!(all(&world).len(), 3 + 5 + FILES.len() + LINKS.len());
    assert_eq!(long(MAX_PATH, "x").len(), MAX_PATH);
    assert_eq!(long(MAX_PATH, "ab").len(), MAX_PATH);
}

/// `mv` first makes the new link, and then removes the old one. The new one can take the place of a
/// link on the way to the old one, and then the same path leads somewhere else.
#[test]
fn mv_removes_nothing_else_if_it_replaces_a_link_on_the_way() {
    let world = World::with(&["keep/l", "keep/k", "/tmp/x/k"]);
    world.link("/tmp/x/l", "/home/keep");
    world.link("l", "/tmp/x");
    let gone = ["l@", "/tmp/x/l@"];
    check(&world, "mv l/l .", 0, &gone, &[("l@", "/home/keep")]);
}

/// After the first link, the path of the source would lead somewhere else.
#[test]
fn cp_reads_nothing_else_if_it_replaces_a_link_on_the_way() {
    let world = World::with(&["keep/z", "p/z"]);
    world.link("p/l", "/home/keep");
    world.link("l", "p");
    let new = [("l@", "/home/keep"), ("z", "p/z")];
    check(&world, "cp -r l/. .", 0, &["l@"], &new);
}

/// The same with the path of the target.
#[test]
fn cp_changes_nothing_else_if_it_replaces_a_link_on_the_way() {
    let world = World::with(&["keep/up/z", "p/z", "d/"]);
    world.link("d/up", "..");
    world.link("p/l", "/home/keep");
    world.link("l", "d");
    let new = [("l@", "/home/keep"), ("z", "p/z")];
    check(&world, "cp -r p/. l/up", 0, &["l@"], &new);
}
