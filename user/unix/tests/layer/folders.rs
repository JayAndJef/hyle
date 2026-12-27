//! Folders that are open, and the current folder. An open folder "remembers the path of the
//! folder, without `..` and without the links before them".

use protocol::Error;
use protocol::files::EntryKind;
use unix::errno::Errno;
use unix::numbers::{file, request};

use crate::memory::{start, text};
use crate::program::{MAKE, Program};

/// Opens a folder.
fn open(p: &Program, path: &str) -> u64 {
    p.open(path, file::FOLDER).unwrap()
}

/// Checks that an open folder is a certain one, with everything that can use it.
fn check(p: &Program, folder: u64, path: &str) {
    let made = p.open_at(folder, "made", MAKE).unwrap();
    p.close(made).unwrap();
    assert!(p.stat(format!("{path}/made")).is_ok(), "it is not {path}");
    assert!(p.list(folder, 1_024).unwrap().contains(&"made".to_owned()));
    assert_eq!(
        p.stat_of(folder).unwrap().number,
        p.stat(path).unwrap().number
    );
    assert!(p.stat_at(folder, "made", 0).is_ok());
    assert_eq!(p.ask(request::FCHDIR, [folder]), Ok(0));
    assert_eq!(p.folder().unwrap(), path);
    p.with_path(request::UNLINK, "made", [0; 2]).unwrap();
    p.with_path(request::CHDIR, "/home", [0; 2]).unwrap();
}

/// `rm -r` opens `a/b/..`, removes `b`, and goes on in `a`.
#[test]
fn a_folder_with_dots_outlives_what_was_before_them() {
    for path in [
        "a/b/..",
        "a/b/../",
        "a/b/../.",
        "a/./b//..",
        "a/b/c/../..",
        "a/b/../b/..",
        "/home/a/b/..",
        "../home/a/b/..",
        "/../home/a/b/..",
        "a/b/../../a",
    ] {
        let p = Program::new();
        for folder in ["a", "a/b", "a/b/c"] {
            p.make_folder(folder).unwrap();
        }
        let folder = open(p, path);
        for gone in ["a/b/c", "a/b"] {
            assert_eq!(p.with_path(request::RMDIR, gone, [0; 2]), Ok(0));
        }
        check(p, folder, "/home/a");
        p.finish();
    }
}

/// `..` behind a link leads to the folder of its target. Nothing of that path has to stay.
#[test]
fn a_folder_behind_a_link_and_dots_outlives_both() {
    let p = Program::new();
    for folder in ["a", "a/b", "other", "other/b"] {
        p.make_folder(folder).unwrap();
    }
    p.link("a/b", "first").unwrap();
    p.link("../home/first", "second").unwrap();
    p.link("/home/a/b", "third").unwrap();
    let folders =
        ["first/..", "second/..", "third/../../a", "a/../first/.."].map(|path| open(p, path));
    for link in ["first", "second", "third"] {
        p.with_path(request::UNLINK, link, [0; 2]).unwrap();
        // Now they would lead elsewhere.
        p.link("other/b", link).unwrap();
    }
    p.with_path(request::RMDIR, "a/b", [0; 2]).unwrap();
    for folder in folders {
        check(p, folder, "/home/a");
    }
}

/// The same with `openat`, from an open folder.
#[test]
fn a_folder_can_be_opened_from_another_one() {
    let p = Program::new();
    for folder in ["a", "a/b", "a/b/c"] {
        p.make_folder(folder).unwrap();
    }
    let inner = open(p, "a/b/c");
    let middle = p.open_at(inner, "..", file::FOLDER).unwrap();
    let outer = p.open_at(middle, "../b/c/../..", file::FOLDER).unwrap();
    let same = p.open_at(outer, "", file::FOLDER);
    assert_eq!(same, Err(Errno::ENOENT));
    let same = p.open_at(outer, ".", file::FOLDER).unwrap();
    assert_eq!(
        p.ask(request::UNLINKAT, [middle, start(&text("c")), 0x200]),
        Ok(0)
    );
    assert_eq!(p.open_at(inner, "x", MAKE), Err(Errno::ENOENT));
    check(p, middle, "/home/a/b");
    p.with_path(request::RMDIR, "a/b", [0; 2]).unwrap();
    check(p, outer, "/home/a");
    check(p, same, "/home/a");
}

/// The current folder is "the same case".
#[test]
fn the_current_folder_is_remembered_without_dots() {
    let p = Program::new();
    for folder in ["a", "a/b"] {
        p.make_folder(folder).unwrap();
    }
    p.link("a/b", "link").unwrap();
    for path in ["a/b/..", "link/.."] {
        assert_eq!(p.with_path(request::CHDIR, path, [0; 2]), Ok(0));
        assert_eq!(p.folder().unwrap(), "/home/a");
        p.with_path(request::RMDIR, "b", [0; 2]).unwrap();
        p.make_file("x", b"x");
        assert_eq!(p.stat("/home/a/x").unwrap().size, 1);
        p.make_folder("b").unwrap();
        p.with_path(request::CHDIR, "/home", [0; 2]).unwrap();
    }
}

/// "More than 40 links on the way" are `ELOOP`, also if each of them has `..` behind it.
#[test]
fn forty_links_are_enough() {
    let p = Program::new();
    p.make_folder("a").unwrap();
    p.link("a", "0").unwrap();
    for number in 1..=41 {
        p.link(format!("{}", number - 1), format!("{number}"))
            .unwrap();
    }
    // The link with the number 39 needs 40 of them.
    let chain = |count: usize| format!("{}", count - 1);
    let dots = |count: usize| "0/../".repeat(count) + "a";
    let dots_at_the_end = |count: usize| "0/../".repeat(count - 1) + "0/..";
    let both = |count: usize| format!("{}/../{}", count - 5, 3);
    for path in [
        &chain as &dyn Fn(usize) -> String,
        &dots,
        &dots_at_the_end,
        &both,
    ] {
        for (count, expected) in [(40, Ok(0)), (41, Err(Errno::ELOOP))] {
            let path = path(count);
            let opened = p
                .open(&path, file::FOLDER)
                .map(|folder| p.close(folder).unwrap());
            assert_eq!(opened, expected, "open, {path}");
            assert_eq!(p.stat(&path).map(|_| 0), expected, "stat, {path}");
            assert_eq!(
                p.with_path(request::CHDIR, &path, [0; 2]),
                expected,
                "chdir, {path}"
            );
            p.with_path(request::CHDIR, "/home", [0; 2]).unwrap();
        }
    }
    p.link("round", "round").unwrap();
    for path in ["round", "round/..", "round/x", "a/../round/../a"] {
        assert_eq!(p.open(path, file::FOLDER), Err(Errno::ELOOP), "{path}");
        assert_eq!(p.stat(path).err(), Some(Errno::ELOOP), "{path}");
    }
}

/// Somebody else can make a circle of links after the server has found the folder, and before the
/// layer knows where it is. It must not follow them for ever.
#[test]
fn a_circle_can_appear_at_any_moment() {
    let mut has_failed = false;
    for count in 0..12 {
        let p = Program::new();
        p.make_folder("a").unwrap();
        p.link("a", "link").unwrap();
        p.at_step(count, || {
            let files = p.init_files();
            files.remove("/home/link", EntryKind::File).unwrap();
            files.make_link("link", "/home/link").unwrap();
        });
        match p.open("link/..", file::FOLDER) {
            Ok(folder) => check(p, folder, "/home"),
            Err(errno) => {
                assert_eq!(errno, Errno::ELOOP);
                has_failed = true;
            }
        }
        p.finish();
    }
    assert!(has_failed);
}

/// What is no folder on the way stays an error, also with `..` behind it.
#[test]
fn dots_do_not_hide_what_is_wrong_before_them() {
    let p = Program::new();
    p.make_file("file", b"");
    for (path, expected) in [
        ("missing/..", Errno::ENOENT),
        ("file/..", Errno::ENOTDIR),
        ("file/../file/..", Errno::ENOTDIR),
        ("missing/../file", Errno::ENOENT),
        ("file/.", Errno::ENOTDIR),
        ("file/", Errno::ENOTDIR),
    ] {
        assert_eq!(p.open(path, 0), Err(expected), "open, {path}");
        assert_eq!(
            p.open(path, file::FOLDER),
            Err(expected),
            "open as a folder, {path}"
        );
        assert_eq!(p.stat(path).err(), Some(expected), "stat, {path}");
        assert_eq!(
            p.with_path(request::CHDIR, path, [0; 2]),
            Err(expected),
            "chdir, {path}"
        );
    }
}

/// "If somebody renames the folder, `openat` and `fchdir` do not find it any more."
#[test]
fn a_renamed_folder_is_lost() {
    let p = Program::new();
    p.make_folder("a").unwrap();
    let folder = open(p, "a");
    let (old, new) = (text("a"), text("b"));
    let rename = [start(&old), start(&new)];
    assert_eq!(p.ask(request::RENAME, rename), Ok(0));
    assert_eq!(p.open_at(folder, "x", MAKE), Err(Errno::ENOENT));
    assert_eq!(p.ask(request::FCHDIR, [folder]), Err(Errno::ENOENT));
}

/// A folder can only be opened for reading, and `O_DIRECTORY` refuses everything else.
#[test]
fn what_can_be_opened_as_a_folder() {
    let p = Program::new();
    p.make_folder("a").unwrap();
    p.make_file("file", b"");
    p.link("a", "link").unwrap();
    let folder = p.open("a", 0).unwrap();
    assert_eq!(p.read(folder, 1), Err(Errno::EISDIR));
    assert_eq!(p.write(folder, b"x"), Err(Errno::EBADF));
    assert_eq!(p.open("a", file::WRITE_ONLY), Err(Errno::EISDIR));
    assert_eq!(
        p.open("a", file::READ_WRITE | file::FOLDER),
        Err(Errno::EISDIR)
    );
    assert_eq!(p.open("file", file::FOLDER), Err(Errno::ENOTDIR));
    assert_eq!(
        p.open("link", file::FOLDER | file::NO_LINK).err(),
        Some(Errno::ENOTDIR)
    );
    assert_eq!(
        p.open_at(p.open("file", 0).unwrap(), "x", 0),
        Err(Errno::ENOTDIR)
    );
    assert_eq!(p.open_at(200, "x", 0), Err(Errno::EBADF));
    assert_eq!(
        p.ask(request::FCHDIR, [p.open("file", 0).unwrap()]),
        Err(Errno::ENOTDIR)
    );
    assert_eq!(p.ask(request::FCHDIR, [200]), Err(Errno::EBADF));
    // A whole path does not need the folder.
    assert!(p.open_at(200, "/home/file", 0).is_ok());
}

/// A list has every name once, whatever fits into each piece, "`.` and `..` come first", and a
/// buffer without room for one name is `EINVAL`.
#[test]
fn lists_are_complete() {
    let p = Program::new();
    p.make_folder("a").unwrap();
    let mut expected: Vec<String> = (1..=100).map(|size| "0".repeat(size)).collect();
    for name in &expected {
        p.make_file(format!("a/{name}"), b"");
    }
    expected.sort();
    for size in [280, 512, 32_768] {
        let folder = open(p, "a");
        let mut names = p.list(folder, size).unwrap();
        assert_eq!(names[..2], [".", ".."]);
        names[2..].sort();
        assert_eq!(names[2..], expected, "pieces of {size} bytes");
        assert_eq!(p.list(folder, size), Ok(Vec::new()));
        // `rewinddir`.
        assert_eq!(p.seek(folder, 0, 0), Ok(0));
        assert_eq!(p.list(folder, size).unwrap().len(), 102);
        p.close(folder).unwrap();
    }
    let folder = open(p, "a");
    assert_eq!(p.list(folder, 16), Err(Errno::EINVAL));
    let file = p.open("a/0", 0).unwrap();
    assert_eq!(p.list(file, 1_024), Err(Errno::ENOTDIR));
}

/// If the current folder is gone, a copy still has all other files, as the original has.
#[test]
fn a_copy_after_the_current_folder_is_gone() {
    let p = Program::new();
    p.make_file("/home/file", b"abc");
    p.make_folder("d").unwrap();
    p.with_path(request::CHDIR, "d", [0; 2]).unwrap();
    p.with_path(request::RMDIR, "../d", [0; 2]).unwrap();
    assert_eq!(p.stat("/home/file").unwrap().size, 3);
    let child = p.fork().unwrap();
    assert_eq!(child.size_of("/home/file"), Ok(3));
    // A path from the current folder does not lead to another folder instead.
    assert_eq!(child.size_of("file"), Err(Error::NotFound.into()));
    assert_eq!(child.size_of("."), Err(Error::NotFound.into()));
}
