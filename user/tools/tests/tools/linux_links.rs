//! The lines of `linux.rs` once more, in a folder with links: our tools and those of this computer
//! must do the same.
//!
//! **What is missing here, because the two differ:**
//!
//! | Line | Here | On Linux |
//! |---|---|---|
//! | `cp -r link new` | Copies what is behind the link | Copies the link |
//! | `cp a link`, and the link leads to nothing | Makes the target | Refuses it |
//! | `rm -r link/` | Refuses it | Empties the target, and then says that it has failed |
//! | `mv a link`, and the link leads in a circle | Refuses it | Replaces the link |
//! | `cp -r d d/new` | Refuses it | Copies a part |
//! | `cp -r d/. t`, and a file would go to where `t` has a link | Leaves the link, and fails | Writes the file to where the link leads |
//!
//! `links.rs` checks these by the page.

use crate::linux::{Folder, has_gnu_tools};
use crate::world::World;

/// What is there before each line.
const FILES: [&str; 12] = [
    "a",
    "b",
    "d/x",
    "d/sub/y",
    "e/",
    "f/x",
    "full/a/",
    "full/d",
    "keep/k",
    "keep/sub/m",
    "g/ld",
    "t/",
];

/// The links, each with its target. None leads out of the folder.
const LINKS: [(&str, &str); 24] = [
    ("la", "a"),
    ("lla", "la"),
    ("lb", "/home/b"),
    ("ld", "d"),
    ("lld", "/home/ld"),
    ("lsub", "d/sub"),
    ("le", "e"),
    ("gone", "nothing"),
    ("far", "none/nothing"),
    ("me", "me"),
    ("c1", "c2"),
    ("c2", "c1"),
    ("here", "."),
    ("d/file", "../b"),
    ("d/keep", "../keep"),
    ("d/gone", "nothing"),
    ("d/me", "me"),
    ("d/sub/back", ".."),
    ("e/a", "../b"),
    ("e/sub", "../keep/sub"),
    ("t/x", "../b"),
    ("t/sub", "../keep"),
    ("t/file", "../a"),
    ("t/keep", "nothing"),
];

fn compare(lines: &[&str]) {
    if !has_gnu_tools() {
        return;
    }
    for line in lines {
        let (theirs, ours) = (Folder::with(&FILES), World::with(&FILES));
        for (path, target) in LINKS {
            theirs.link(path, target);
            ours.link(path, target);
        }
        assert_eq!(theirs.tree(), ours.tree("/home"));
        let (result, out, has_message) = theirs.run(line);
        let ran = ours.run(line);
        // `find` and `grep -r` take the entries of a folder in any order on Linux.
        let sort = |out: &str| {
            let mut rows: Vec<_> = out.lines().map(String::from).collect();
            if line.starts_with("find") || line.starts_with("grep") {
                rows.sort();
            }
            rows
        };
        assert_eq!(ran.result, result, "{line}: {ran:?}");
        assert_eq!(sort(&ran.out), sort(&out), "{line}");
        assert_eq!(!ran.errors.is_empty(), has_message, "{line}: {ran:?}");
        assert_eq!(ours.tree("/home"), theirs.tree(), "{line}");
        ours.give_memory_back();
    }
}

#[test]
fn rm_does_with_links_what_it_does_on_linux() {
    compare(&[
        "rm la",
        "rm ld",
        "rm -r ld",
        "rm -rf lld",
        "rm ld/",
        "rm la/",
        "rm -f la/",
        "rm -r la/",
        "rm -f gone/",
        "rm gone/",
        "rm -rf me/",
        "rm gone",
        "rm me",
        "rm c1 c2",
        "rm -r ld/.",
        "rm -r ld/..",
        "rm -r lsub/../x",
        "rm ld/x",
        "rm -r ld/sub",
        "rm me/x",
        "rm -f me/x",
        "rm -rf gone/x",
        "rm -r d",
        "rm -r d ld",
        "rm -r ld d",
        "rm -r here/d",
        "rm lla la a",
        "rm -r d/keep",
        "rm -r d/keep/sub",
        "rm -r here",
        "rm -r here/.",
    ]);
}

#[test]
fn cp_does_with_links_what_it_does_on_linux() {
    compare(&[
        "cp la new",
        "cp lla new",
        "cp la e",
        "cp la le",
        "cp la a",
        "cp a la",
        "cp a lla",
        "cp la lla",
        "cp la la",
        "cp b la",
        "cp a lb",
        "cp a far",
        "cp a me",
        "cp me new",
        "cp gone new",
        "cp c1 e",
        "cp ld new",
        "cp -r ld/ new",
        "cp -r ld/. e",
        "cp -r la a",
        "cp -r d new",
        "cp -r d le",
        "cp -r d le/",
        "cp -r d e/",
        "cp -r d gone",
        "cp -r d la",
        "cp -r d/. f",
        "cp -r f/. d",
        "cp f/x t",
        "cp a e",
        "cp d/x t",
        "cp -r keep/. d",
        "cp -r keep t",
        "cp -r keep d",
        "cp -r d/keep/ new",
        "cp -r t/. d",
        "cp -r t/. f/. new",
        "cp -r t/. keep/. full/a",
        "cp -r d/. t/. full/a",
        "cp -r t/. t/. full/a",
        "cp e/a la full/a",
        "cp la a e",
        "cp a la full/a",
        "cp a b le",
        "cp a b la",
        "cp a b gone",
        "cp a b ld/",
        "cp ld/x ld/sub/y le",
        "cp a la/",
        "cp a gone/",
        "cp a ld/sub/../new",
        "cp a lsub/../new",
        "cp la/ new",
        "cp -r here/d here/e",
    ]);
}

#[test]
fn mv_does_with_links_what_it_does_on_linux() {
    compare(&[
        "mv la new",
        "mv ld new",
        "mv gone new",
        "mv me new",
        "mv ld/ new",
        "mv la/ new",
        "mv la e",
        "mv ld e",
        "mv ld le",
        "mv la ld",
        "mv la b",
        "mv b la",
        "mv a la",
        "mv la a",
        "mv lla a",
        "mv lla la",
        "mv la lla",
        "mv a lla",
        "mv la lb",
        "mv la la",
        "mv la ./la",
        "mv la here/la",
        "mv a here/a",
        "mv a gone",
        "mv me gone",
        "mv gone la",
        "mv d gone",
        "mv d la",
        "mv d le",
        "mv d le/",
        "mv d ld",
        "mv ld d",
        "mv d ld/",
        "mv ld ld",
        "mv ld full",
        "mv e full",
        "mv d lsub",
        "mv d d/sub/back",
        "mv d lsub/back/new",
        "mv sub ld",
        "mv ld/x new",
        "mv ld/x b",
        "mv ld/. new",
        "mv ld/.. new",
        "mv here new",
        "mv here/ new",
        "mv a d/sub/back",
        "mv a b ld",
        "mv a b ld/",
        "mv a b la",
        "mv a b gone",
        "mv g/ld full/d",
        "mv ld g/ld",
        "mv ld g",
        "mv f/x t",
        "mv t/x f",
        "mv a la/",
        "mv a gone/",
        "mv d gone/",
        "mv ld gone/",
        "mv d here",
        "mv d here/",
        "mv la full",
        "mv keep d",
        "mv keep t",
        "mv t/x d/file full/a",
        "mv t/x f/x full/a",
        "mv f/x t/x full/a",
        "mv lsub/../x new",
    ]);
}

#[test]
fn mkdir_does_with_links_what_it_does_on_linux() {
    compare(&[
        "mkdir la",
        "mkdir ld",
        "mkdir ld/",
        "mkdir gone",
        "mkdir gone/",
        "mkdir gone/x",
        "mkdir me",
        "mkdir me/x",
        "mkdir ld/new",
        "mkdir lsub/../new",
        "mkdir here/new",
        "mkdir -p la",
        "mkdir -p ld",
        "mkdir -p ld/",
        "mkdir -p gone",
        "mkdir -p gone/",
        "mkdir -p gone/x",
        "mkdir -p far",
        "mkdir -p me",
        "mkdir -p me/x",
        "mkdir -p la/x",
        "mkdir -p ld/new/x",
        "mkdir -p lsub/../new/x",
        "mkdir -p lsub/back/new/x",
        "mkdir -p here",
    ]);
}

#[test]
fn cat_and_the_others_do_with_links_what_they_do_on_linux() {
    compare(&[
        "cat la",
        "cat lla lb",
        "cat ld",
        "cat me",
        "cat gone",
        "cat la >> a",
        "cat a >> la",
        "cat la >> lla",
        "cat la >> lb",
        "cat a > la",
        "cat d/file ld/x",
        "cat lsub/../x",
        "cat la/",
        "head la",
        "tail la",
        "sort la lb",
    ]);
}

#[test]
fn ls_does_with_links_what_it_does_on_linux() {
    compare(&[
        "ls",
        "ls -a",
        "ls la",
        "ls ld",
        "ls ld/",
        "ls lld",
        "ls -a ld",
        "ls gone",
        "ls me",
        "ls gone a",
        "ls me a",
        "ls la/",
        "ls me/",
        "ls gone/",
        "ls ld la gone d",
        "ls d",
        "ls d/keep",
        "ls d/keep/",
        "ls lsub/..",
        "ls d/sub/back",
        "ls here",
        "ls far",
    ]);
}

#[test]
fn find_and_grep_do_with_links_what_they_do_on_linux() {
    compare(&[
        "find",
        "find d",
        "find ld",
        "find ld/",
        "find lld",
        "find la",
        "find gone",
        "find me",
        "find gone/",
        "find ld/.",
        "find ld/sub",
        "find here/d",
        "find d -type f",
        "find d -type d",
        "find ld -type d",
        "find ld -type f",
        "find ld/ -type d",
        "find d -name k*",
        "find d -name keep",
        "find d/keep",
        "find d/keep/",
        "find lsub/..",
        "grep a a",
        "grep a la",
        "grep a gone",
        "grep a me",
        "grep a ld",
        "grep -r b d",
        "grep -r b ld",
        "grep -r b ld/",
        "grep -rF . d",
        "grep -r b la d/file",
        "grep -r b",
        "grep -r b gone",
        "grep -r b gone a",
        "grep -r b me",
        "grep -rc b d",
        "grep -r y d",
        "grep -r y ld",
        "grep -r y ld/",
        "grep -r y d/keep",
        "grep -r y d d/keep",
        "grep -r b d/keep",
        "grep -r k d/keep",
        "grep -r k d/keep/",
        "grep -r k lsub/..",
        "grep -r b d/file",
        "grep -rc b d/file la",
        "grep b lb ld",
    ]);
}
