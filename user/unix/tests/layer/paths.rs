//! Where a path leads. A small model follows POSIX step by step, and has to come to the same place.

use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use unix::errno::Errno;
use unix::numbers::{file, request};

use crate::memory::{place, start, text};
use crate::program::{BOTH, HERE, MAKE, Program, READ};

/// Something in the tree of the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A folder.
    Folder,
    /// A file.
    File,
    /// A link with its target.
    Link(&'static str),
}

/// Everything below the top folder.
const TREE: [(&str, Kind); 14] = [
    ("/home", Kind::Folder),
    ("/tmp", Kind::Folder),
    ("/home/a", Kind::Folder),
    ("/home/a/b", Kind::Folder),
    ("/home/a/f", Kind::File),
    ("/home/a/b/f", Kind::Link("../f")),
    ("/home/l", Kind::Link("a/b")),
    ("/home/a/up", Kind::Link("..")),
    ("/home/a/b/abs", Kind::Link("/home//a/")),
    ("/home/round", Kind::Link("a/../round")),
    ("/home/broken", Kind::Link("a/missing")),
    ("/home/far", Kind::Link("/tmp/t")),
    ("/home/strict", Kind::Link("a/f/")),
    ("/tmp/t", Kind::Folder),
];

/// The names in paths. The empty one makes a double slash.
const NAMES: [&str; 15] = [
    "a", "b", "f", "l", "up", "abs", "round", "broken", "far", "strict", "t", "missing", ".", "..",
    "",
];

/// Returns what is at a path without links and dots.
fn kind(path: &str) -> Option<Kind> {
    if path.is_empty() {
        return Some(Kind::Folder);
    }
    TREE.iter()
        .find(|(known, _)| *known == path)
        .map(|(_, kind)| *kind)
}

/// Follows a path from a folder. Returns the path without links and dots. `links` counts how many
/// it has followed.
fn follow(from: &str, path: &str, last: bool, links: &mut u32) -> Result<String, Errno> {
    let mut at = if path.starts_with('/') {
        String::new()
    } else {
        from.to_owned()
    };
    let names: Vec<&str> = path.split('/').collect();
    let needs_folder = path.ends_with('/');
    let count = names
        .iter()
        .rposition(|name| !name.is_empty())
        .map_or(0, |last| last + 1);
    for (place, name) in names[..count].iter().enumerate() {
        if kind(&at) != Some(Kind::Folder) {
            return Err(Errno::ENOTDIR);
        }
        match *name {
            "" | "." => continue,
            ".." => {
                at.truncate(at.rfind('/').unwrap_or(0));
                continue;
            }
            _ => {}
        }
        let next = format!("{at}/{name}");
        let is_last = place + 1 == count;
        at = match kind(&next).ok_or(Errno::ENOENT)? {
            Kind::Link(target) if !is_last || last || needs_folder => {
                *links += 1;
                if *links > 40 {
                    return Err(Errno::ELOOP);
                }
                follow(&at, target, true, links)?
            }
            _ => next,
        };
    }
    if needs_folder && kind(&at) != Some(Kind::Folder) {
        return Err(Errno::ENOTDIR);
    }
    Ok(at)
}

/// Returns a strategy for paths.
fn path() -> impl Strategy<Value = String> {
    let names = prop::collection::vec(prop::sample::select(&NAMES[..]), 1..9);
    let start = prop::sample::select(&["", "", "/", "/home/", "//home/a/", "../"][..]);
    (start, names).prop_map(|(start, names)| start.to_owned() + &names.join("/"))
}

/// Makes the tree.
fn world() -> &'static Program {
    let p = Program::new();
    for (path, kind) in TREE {
        match kind {
            Kind::Folder if path == "/home" || path == "/tmp" => {}
            Kind::Folder => assert_eq!(p.make_folder(path), Ok(0)),
            Kind::File => p.make_file(path, b"x"),
            Kind::Link(target) => assert_eq!(p.link(target, path), Ok(0)),
        }
    }
    p
}

/// `stat`, `lstat`, `open`, `openat`, `access` and `chdir` find what the model finds.
#[test]
fn paths_lead_where_the_model_says() {
    let p = world();
    let folder = p.open("a/b", file::FOLDER).unwrap();
    let mut runner = TestRunner::new(Config {
        cases: 3_000,
        failure_persistence: None,
        ..Config::default()
    });
    let check = |(path, is_inner): (String, bool)| {
        if path.is_empty() {
            return Ok(());
        }
        let (from, at) = if is_inner {
            (folder, "/home/a/b")
        } else {
            (HERE, "/home")
        };
        let found = follow(at, &path, true, &mut 0);
        // The place on the disk and the number are the name of a thing.
        let name = |stat: unix::files::Stat| (stat.device, stat.number);
        let same = |found: &Result<String, Errno>| {
            let found = found.clone()?;
            let whole = if found.is_empty() {
                "/".to_owned()
            } else {
                found
            };
            Ok::<_, Errno>(name(p.stat_at(HERE, whole, file::AT_NO_LINK).unwrap()))
        };
        prop_assert_eq!(p.stat_at(from, &path, 0).map(name), same(&found), "stat");
        let itself = follow(at, &path, false, &mut 0);
        let stat = p.stat_at(from, &path, file::AT_NO_LINK);
        prop_assert_eq!(stat.map(name), same(&itself), "lstat");
        let c_path = text(&path);
        let access = p.ask(request::FACCESSAT, [from, start(&c_path), 0]);
        prop_assert_eq!(access, found.clone().map(|_| 0), "access");
        let opened = p.open_at(from, &path, READ);
        prop_assert_eq!(opened.is_ok(), found.is_ok(), "open: {:?}", opened);
        if let Ok(opened) = opened {
            prop_assert_eq!(p.stat_of(opened).map(name), same(&found), "fstat");
            p.close(opened).unwrap();
        }
        let folder = found.and_then(|found| match kind(&found) {
            Some(Kind::Folder) if found.is_empty() => Ok("/".to_owned()),
            Some(Kind::Folder) => Ok(found),
            _ => Err(Errno::ENOTDIR),
        });
        let opened = p.open_at(from, &path, file::FOLDER);
        prop_assert_eq!(
            opened.map(|opened| p.close(opened).unwrap()),
            folder.clone().map(|_| 0)
        );
        if !is_inner {
            let moved = p.with_path(request::CHDIR, &path, [0; 2]);
            prop_assert_eq!(moved, folder.clone().map(|_| 0), "chdir");
            prop_assert_eq!(p.folder().unwrap(), folder.unwrap_or("/home".to_owned()));
            p.with_path(request::CHDIR, "/home", [0; 2]).unwrap();
        }
        Ok(())
    };
    runner.run(&(path(), any::<bool>()), check).unwrap();
}

/// POSIX: an empty path is `ENOENT`, for every function. A trailing slash is only for folders.
#[test]
fn empty_paths_and_slashes_at_the_end() {
    let p = world();
    assert_eq!(p.open("", READ), Err(Errno::ENOENT));
    assert_eq!(p.open("", MAKE), Err(Errno::ENOENT));
    assert_eq!(p.stat("").err(), Some(Errno::ENOENT));
    for number in [
        request::CHDIR,
        request::MKDIR,
        request::RMDIR,
        request::UNLINK,
        request::ACCESS,
        request::CHMOD,
        request::TRUNCATE,
        request::READLINK,
        request::CHOWN,
        request::EXECVE,
    ] {
        assert_eq!(
            p.with_path(number, "", [0; 2]),
            Err(Errno::ENOENT),
            "request {number}"
        );
    }
    assert_eq!(p.link("", "new"), Err(Errno::ENOENT));
    assert_eq!(p.link("x", ""), Err(Errno::ENOENT));
    assert_eq!(p.make_folder("new/"), Ok(0));
    assert_eq!(p.make_folder("new//"), Err(Errno::EEXIST));
    assert!(p.open("other/", MAKE).is_err());
    assert_eq!(p.stat("other").err(), Some(Errno::ENOENT));
    assert_eq!(
        p.with_path(request::UNLINK, "a/f/", [0; 2]),
        Err(Errno::ENOTDIR)
    );
    assert_eq!(p.with_path(request::RMDIR, "new/", [0; 2]), Ok(0));
}

/// `..` at the top stays there, also in the answer of `getcwd`.
#[test]
fn the_top_folder_is_the_end() {
    let p = world();
    assert_eq!(p.with_path(request::CHDIR, "/../..", [0; 2]), Ok(0));
    assert_eq!(p.folder().unwrap(), "/");
    assert_eq!(
        p.stat("home/a").unwrap().number,
        p.stat("/../home/a").unwrap().number
    );
    let mut bytes = [0_u8; 6];
    p.with_path(request::CHDIR, "/home", [0; 2]).unwrap();
    // `/home` and the 0 need 6 bytes.
    assert_eq!(
        p.ask(request::GETCWD, [place(&mut bytes), 5]),
        Err(Errno::ERANGE)
    );
    assert_eq!(p.ask(request::GETCWD, [place(&mut bytes), 6]), Ok(6));
    assert_eq!(&bytes, b"/home\0");
}

/// "They can have 252 bytes, and a path 1,024."
#[test]
fn the_longest_names_and_paths() {
    let p = Program::new();
    let name = "n".repeat(252);
    p.make_file(&name, b"x");
    assert_eq!(p.stat(&name).unwrap().size, 1);
    assert_eq!(p.open("n".repeat(253), MAKE), Err(Errno::ENAMETOOLONG));
    assert_eq!(p.stat("n".repeat(253)).err(), Some(Errno::ENAMETOOLONG));
    assert_eq!(p.make_folder("n".repeat(253)), Err(Errno::ENAMETOOLONG));
    p.make_file("f", b"y");
    let path =
        |size: usize| "./".repeat((size - 1) / 2) + if size.is_multiple_of(2) { "/f" } else { "f" };
    for size in [1_023, 1_024] {
        assert_eq!(path(size).len(), size);
        assert_eq!(p.stat(path(size)).unwrap().size, 1, "{size}");
        assert!(p.open(path(size), READ).is_ok(), "{size}");
    }
    assert_eq!(p.stat(path(1_025)).err(), Some(Errno::ENAMETOOLONG));
    assert_eq!(p.open(path(1_025), READ), Err(Errno::ENAMETOOLONG));
}

/// Names "cannot contain `:` or bytes that are no UTF-8. Making one fails with `EILSEQ`, and
/// looking for one with `ENOENT`."
#[test]
fn names_that_hyle_does_not_know() {
    let p = world();
    for name in [&b"a:b"[..], b"a/x\xff", b":", b"a/b/\xc3("] {
        assert_eq!(p.open(name, MAKE), Err(Errno::EILSEQ), "{name:?}");
        assert_eq!(p.make_folder(name), Err(Errno::EILSEQ), "{name:?}");
        assert_eq!(p.link("x", name), Err(Errno::EILSEQ), "{name:?}");
        let (old, new) = (text("a/f"), text(name));
        let renamed = p.ask(request::RENAME, [start(&old), start(&new)]);
        assert_eq!(renamed, Err(Errno::EILSEQ), "{name:?}");
        assert_eq!(p.open(name, READ), Err(Errno::ENOENT), "{name:?}");
        assert_eq!(p.stat(name).err(), Some(Errno::ENOENT), "{name:?}");
        assert_eq!(
            p.with_path(request::UNLINK, name, [0; 2]),
            Err(Errno::ENOENT),
            "{name:?}"
        );
    }
    assert!(p.stat("a/f").is_ok());
}

/// `/dev` "counts as a folder that nobody can change", and has the files of the table.
#[test]
fn the_files_in_dev() {
    let p = world();
    let null = p.open("/dev/null", BOTH).unwrap();
    assert_eq!(p.read(null, 9), Ok(Vec::new()));
    assert_eq!(p.write(null, b"text"), Ok(4));
    let zero = p.open("/dev/./zero", BOTH).unwrap();
    assert_eq!(p.read(zero, 9), Ok(vec![0; 9]));
    assert_eq!(p.write(zero, b"text"), Ok(4));
    let other = p.open("/..//dev//null", READ).unwrap();
    assert_eq!(p.write(other, b"x"), Err(Errno::EBADF));
    let other = p.open("/home/../dev/zero", file::WRITE_ONLY).unwrap();
    assert_eq!(p.read(other, 1), Err(Errno::EBADF));

    let about = |path: &str| {
        let stat = p.stat(path).unwrap();
        (
            stat.mode & 0o170_000,
            stat.device,
            stat.number,
            stat.size,
            stat.links,
        )
    };
    assert_eq!(about("/dev/null"), (file::IS_DEVICE as u32, 4, 1, 0, 1));
    assert_eq!(about("/dev/zero"), (file::IS_DEVICE as u32, 4, 2, 0, 1));
    assert_eq!(about("/dev"), (file::IS_FOLDER as u32, 4, 4, 0, 1));
    assert_eq!(about("/dev/"), about("/dev"));
    assert_eq!(p.stat("/dev/zero").unwrap().kind_of_device, 4 * 256 + 2);
    assert_eq!(p.stat_of(null).unwrap().number, 1);

    assert_eq!(p.stat("/dev/missing").err(), Some(Errno::ENOENT));
    assert_eq!(p.open("/dev/missing", READ), Err(Errno::ENOENT));
    assert_eq!(p.open("/dev/null/x", READ), Err(Errno::ENOTDIR));
    assert_eq!(p.open("/dev/tty", READ), Err(Errno::ENXIO));
    assert_eq!(
        p.with_path(request::CHDIR, "/dev", [0; 2]),
        Err(Errno::EACCES)
    );
    assert_eq!(p.open("/dev/new", MAKE), Err(Errno::EROFS));
    assert_eq!(p.make_folder("/dev/new"), Err(Errno::EROFS));
    assert_eq!(p.link("x", "/dev/new"), Err(Errno::EROFS));
    assert_eq!(
        p.with_path(request::UNLINK, "/dev/null", [0; 2]),
        Err(Errno::EROFS)
    );
    assert_eq!(
        p.with_path(request::RMDIR, "/dev", [0; 2]),
        Err(Errno::EROFS)
    );
    let folder = p.open("/dev", file::FOLDER).unwrap();
    let names = p.list(folder, 1_024).unwrap();
    assert!(names.is_empty() || names == [".", ".."], "{names:?}");
    // `O_TRUNC` and `O_CREAT` change nothing here.
    assert!(p.open("/dev/null", MAKE | file::TRUNCATE).is_ok());
    assert_eq!(
        p.open("/dev/null", MAKE | file::EXCLUSIVE),
        Err(Errno::EEXIST)
    );
}

/// A link can lead into `/dev`, as `/dev/null` is a usual target, and so can `..`.
#[test]
fn a_link_leads_into_dev() {
    let p = world();
    p.link("/dev/null", "nothing").unwrap();
    p.link("../dev", "devices").unwrap();
    for path in [
        "nothing",
        "devices/null",
        "a/up/nothing",
        "../dev/null",
        "/home/a/up/../dev/null",
    ] {
        assert_eq!(p.stat(path).unwrap().device, 4, "{path}");
        let null = p.open(path, BOTH).unwrap();
        assert_eq!(p.read(null, 1), Ok(Vec::new()), "{path}");
    }
}

/// `..` behind a link or a missing folder does not lead to `/dev` if it leads elsewhere.
#[test]
fn dots_lead_to_dev_only_if_they_do() {
    let p = world();
    // `l` is `/home/a/b`, so this is `/home/dev/null`.
    assert_eq!(p.stat("/home/l/../../dev/null").err(), Some(Errno::ENOENT));
    p.make_folder("dev").unwrap();
    p.make_file("dev/null", b"text");
    let file = p.open("/home/l/../../dev/null", READ).unwrap();
    assert_eq!(p.read(file, 9), Ok(b"text".to_vec()));
    assert_eq!(p.stat("/missing/../dev/null").err(), Some(Errno::ENOENT));
}

/// `/dev/fd/N` and its relatives are "the same as `dup` of this descriptor. If it is closed,
/// `EBADF`".
#[test]
fn paths_of_descriptors() {
    let p = world();
    p.make_file("abc", b"abcdef");
    let zero = p.open("/dev/null", READ).unwrap();
    assert_eq!(zero, 0);
    let one = p.open("abc", READ).unwrap();
    let seven = p.ask(request::DUP2, [one, 7]).unwrap();
    for (path, expected) in [
        ("/dev/stdout", &b"ab"[..]),
        ("/dev/fd/1", b"cd"),
        ("/dev/fd/7", b"ef"),
    ] {
        let copy = p.open(path, READ).unwrap();
        assert_eq!(p.read(copy, 2), Ok(expected.to_vec()), "{path}");
        let stat = p.stat(path).unwrap();
        assert_eq!(stat.number, p.stat("abc").unwrap().number, "{path}");
        p.close(copy).unwrap();
    }
    assert_eq!(p.read(seven, 1), Ok(Vec::new()));
    let copy = p.open("/dev/stdin", READ | file::CLOSE_AT_EXEC).unwrap();
    assert_eq!(p.fcntl(copy, file::F_GETFD, 0), Ok(1));
    for path in ["/dev/stderr", "/dev/fd/9", "/dev/fd/255"] {
        p.close(2).ok();
        assert_eq!(p.open(path, READ), Err(Errno::EBADF), "{path}");
        assert!(p.stat(path).is_err(), "{path}");
    }
    for path in ["/dev/fd/x", "/dev/fd/-1", "/dev/fd/1/x"] {
        assert!(p.open(path, READ).is_err(), "{path}");
    }
}

/// `O_NOFOLLOW` refuses a link at the end, and only there. `O_EXCL` never follows one.
#[test]
fn flags_about_links() {
    let p = world();
    assert_eq!(p.open("a/b/f", file::NO_LINK), Err(Errno::ELOOP));
    assert_eq!(p.open("broken", file::NO_LINK), Err(Errno::ELOOP));
    assert!(p.open("l/../f", file::NO_LINK).is_ok());
    assert_eq!(p.open("broken", MAKE | file::EXCLUSIVE), Err(Errno::EEXIST));
    assert_eq!(p.open("a/f", MAKE | file::EXCLUSIVE), Err(Errno::EEXIST));
    assert_eq!(p.stat("a/missing").err(), Some(Errno::ENOENT));
    // Without it, `O_CREAT` makes the target.
    assert!(p.open("broken", MAKE).is_ok());
    assert!(p.stat("a/missing").is_ok());
}

/// `readlink` returns the target as it was given, cut off without an error, and `st_size` is its
/// length.
#[test]
fn links_can_be_read() {
    let p = world();
    let read = |path: &str, size: usize| {
        let mut bytes = vec![0_u8; size];
        let to = place(&mut bytes[..]);
        let count = p.with_path(request::READLINK, path, [to, size as u64])?;
        bytes.truncate(usize::try_from(count).unwrap());
        Ok::<_, Errno>(bytes)
    };
    assert_eq!(read("a/b/abs", 100).unwrap(), b"/home//a/");
    assert_eq!(read("a/b/abs", 4).unwrap(), b"/hom");
    assert_eq!(
        p.stat_at(HERE, "a/b/abs", file::AT_NO_LINK).unwrap().size,
        9
    );
    assert_eq!(read("a", 9), Err(Errno::EINVAL));
    assert_eq!(read("a/f", 9), Err(Errno::EINVAL));
    assert_eq!(read("missing", 9), Err(Errno::ENOENT));
    assert_eq!(read("/dev/null", 9), Err(Errno::EINVAL));
}

/// `rename`, `unlink` and `rmdir`, with the errors of POSIX and those of the page.
#[test]
fn moving_and_removing() {
    let p = world();
    let rename = |old: &str, new: &str| {
        let (old, new) = (text(old), text(new));
        p.ask(request::RENAME, [start(&old), start(&new)])
    };
    p.make_folder("empty").unwrap();
    p.make_folder("full").unwrap();
    p.make_file("full/x", b"x");
    p.make_file("one", b"1");
    p.make_file("two", b"22");
    assert_eq!(rename("one", "two"), Ok(0));
    assert_eq!(p.stat("two").unwrap().size, 1);
    assert_eq!(p.stat("one").err(), Some(Errno::ENOENT));
    assert_eq!(rename("two", "two"), Ok(0));
    assert_eq!(rename("two", "empty"), Err(Errno::EISDIR));
    assert_eq!(rename("empty", "two"), Err(Errno::ENOTDIR));
    assert_eq!(rename("empty", "full"), Err(Errno::ENOTEMPTY));
    assert_eq!(rename("full", "full/inner"), Err(Errno::EINVAL));
    assert_eq!(rename("full", "empty"), Ok(0));
    assert_eq!(rename("missing", "x"), Err(Errno::ENOENT));
    assert_eq!(rename("two", "/tmp/two"), Err(Errno::EXDEV));
    assert_eq!(rename("empty/.", "x"), Err(Errno::EINVAL));
    // It moves the link, and not its target.
    assert_eq!(rename("broken", "moved"), Ok(0));
    assert!(p.stat_at(HERE, "moved", file::AT_NO_LINK).is_ok());

    let remove = |number: u64, path: &str| p.with_path(number, path, [0; 2]);
    assert_eq!(remove(request::UNLINK, "empty"), Err(Errno::EISDIR));
    assert_eq!(remove(request::RMDIR, "empty"), Err(Errno::ENOTEMPTY));
    assert_eq!(remove(request::RMDIR, "two"), Err(Errno::ENOTDIR));
    assert_eq!(remove(request::RMDIR, "l"), Err(Errno::ENOTDIR));
    assert_eq!(remove(request::RMDIR, "empty/."), Err(Errno::EINVAL));
    assert_eq!(remove(request::RMDIR, "/home"), Err(Errno::EBUSY));
    assert_eq!(remove(request::UNLINK, "l"), Ok(0));
    assert!(p.stat("a/b").is_ok());
    assert_eq!(remove(request::UNLINK, "missing"), Err(Errno::ENOENT));
}
