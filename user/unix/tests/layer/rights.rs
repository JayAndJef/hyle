//! Users and rights: answers that never change, and errors for what Hyle cannot do.

use unix::errno::Errno;
use unix::numbers::{file, request};

use crate::memory::{place, start, text};
use crate::program::{HERE, MAKE, Program};

/// More flags than any function knows.
const UNKNOWN: u64 = 0x8000;

/// `fchmodat` with flags.
fn change(p: &Program, path: &str, rights: u64, flags: u64) -> Result<u64, Errno> {
    let path = text(path);
    p.ask(request::FCHMODAT2, [HERE, start(&path), rights, flags])
}

/// Makes a file, a folder, links to both, and a program in `/bin`.
fn world() -> &'static Program {
    let p = Program::new();
    p.put("/bin/ls", b"x");
    p.make_file("file", b"");
    p.make_folder("folder").unwrap();
    p.link("file", "link").unwrap();
    p.link("missing", "broken").unwrap();
    p
}

/// "A link has no rights of its own: `fchmodat` with `AT_SYMLINK_NOFOLLOW` fails with
/// `EOPNOTSUPP` for one."
#[test]
fn a_link_has_no_rights() {
    let p = world();
    for link in ["link", "broken", "folder/../link"] {
        for rights in [0o777, 0o644, 0] {
            assert_eq!(
                change(p, link, rights, file::AT_NO_LINK),
                Err(Errno::ENOTSUP),
                "{link}"
            );
        }
    }
    // Nothing else is a link, and without the flag it is about the target.
    assert_eq!(change(p, "file", 0o600, file::AT_NO_LINK), Ok(0));
    assert_eq!(change(p, "folder", 0o700, file::AT_NO_LINK), Ok(0));
    assert_eq!(
        change(p, "missing", 0o600, file::AT_NO_LINK),
        Err(Errno::ENOENT)
    );
    assert_eq!(change(p, "link", 0o600, 0), Ok(0));
    assert_eq!(change(p, "broken", 0o600, 0), Err(Errno::ENOENT));
}

/// POSIX: `EINVAL` for a flag that nobody knows, whatever the path is.
#[test]
fn unknown_flags_are_errors() {
    let p = world();
    for path in ["file", "link", "folder"] {
        for flags in [
            UNKNOWN,
            UNKNOWN | file::AT_NO_LINK,
            1,
            file::AT_REMOVE_FOLDER,
        ] {
            assert_eq!(
                change(p, path, 0o644, flags),
                Err(Errno::EINVAL),
                "{path}, {flags:#x}"
            );
        }
    }
}

/// The same for the other functions. POSIX leaves it open there, but "what is missing never
/// pretends to have worked".
#[test]
fn unknown_flags_are_errors_everywhere() {
    let p = world();
    let path = text("file");
    let path = start(&path);
    let same = u64::from(u32::MAX);
    let mut accepted = Vec::new();
    for (number, words) in [
        (request::FCHOWNAT, [HERE, path, same, same, UNKNOWN]),
        (request::FACCESSAT2, [HERE, path, 0, UNKNOWN, 0]),
        (request::UNLINKAT, [HERE, path, UNKNOWN, 0, 0]),
        (request::UTIMENSAT, [HERE, path, 0, UNKNOWN, 0]),
        (
            request::NEWFSTATAT,
            [
                HERE,
                path,
                place(&mut unix::files::Stat::default()),
                UNKNOWN,
                0,
            ],
        ),
    ] {
        if p.ask(number, words) != Err(Errno::EINVAL) {
            accepted.push(number);
        }
    }
    assert!(accepted.is_empty(), "requests {accepted:?}");
}

/// "`chmod` succeeds if the new rights let the owner read and write, and changes nothing."
#[test]
fn chmod_needs_an_owner_who_reads_and_writes() {
    let p = world();
    let file = p.open("file", 0).unwrap();
    for rights in 0..0o1000 {
        let expected = if rights & 0o600 == 0o600 {
            Ok(0)
        } else {
            Err(Errno::EPERM)
        };
        assert_eq!(
            p.with_path(request::CHMOD, "file", [rights, 0]),
            expected,
            "{rights:o}"
        );
        assert_eq!(
            p.ask(request::FCHMOD, [file, rights]),
            expected,
            "{rights:o}"
        );
    }
    assert_eq!(p.stat("file").unwrap().mode, 0o100_755);
    // Also for a program: it stays one after `chmod -x`.
    assert_eq!(p.with_path(request::ACCESS, "file", [1, 0]), Ok(0));
}

/// "In `/bin` and `/usr`, `chmod` always fails with `EROFS`."
#[test]
fn nobody_changes_programs() {
    let p = world();
    for rights in [0o777, 0o555, 0] {
        for path in ["/bin/ls", "/bin", "/usr", "/usr/bin", "../bin/ls"] {
            let answer = p.with_path(request::CHMOD, path, [rights, 0]);
            assert_eq!(answer, Err(Errno::EROFS), "{path}, {rights:o}");
        }
    }
    assert_eq!(p.stat("/bin/ls").unwrap().mode, 0o100_555);
    assert_eq!(p.stat("/bin").unwrap().mode, 0o040_555);
    assert_eq!(p.stat("folder").unwrap().mode, 0o040_755);
    assert_eq!(
        p.with_path(request::CHMOD, "/bin/missing", [0o777, 0]),
        Err(Errno::ENOENT)
    );
    for (number, more) in [
        (request::UNLINK, [0, 0]),
        (request::TRUNCATE, [0, 0]),
        (request::OPEN, [file::WRITE_ONLY, 0]),
        (request::OPEN, [file::TRUNCATE, 0]),
    ] {
        let answer = p.with_path(number, "/bin/ls", more);
        assert_eq!(answer, Err(Errno::EROFS), "request {number}, {more:?}");
    }
    assert_eq!(p.open("/bin/new", MAKE), Err(Errno::EROFS));
    assert_eq!(p.make_folder("/usr/new"), Err(Errno::EROFS));
    assert_eq!(p.link("x", "/usr/new"), Err(Errno::EROFS));
    assert_eq!(
        p.with_path(request::RMDIR, "/usr/bin", [0; 2]),
        Err(Errno::EROFS)
    );
}

/// `access` "looks whether the program may change the place".
#[test]
fn access_knows_what_can_be_changed() {
    /// `R_OK`.
    const READ: u64 = 4;
    /// `W_OK`.
    const WRITE: u64 = 2;
    /// `X_OK`.
    const EXECUTE: u64 = 1;
    let p = world();
    let access = |path: &str, what: u64| p.with_path(request::ACCESS, path, [what, 0]);
    for path in ["file", "folder", "link", "."] {
        assert_eq!(access(path, READ | WRITE | EXECUTE), Ok(0), "{path}");
        assert_eq!(access(path, 0), Ok(0), "{path}");
    }
    for path in ["/bin/ls", "/bin", "/usr"] {
        assert_eq!(access(path, READ | EXECUTE), Ok(0), "{path}");
        assert_eq!(access(path, WRITE), Err(Errno::EROFS), "{path}");
    }
    assert_eq!(access("missing", 0), Err(Errno::ENOENT));
    assert_eq!(access("broken", 0), Err(Errno::ENOENT));
    assert_eq!(access("file/x", 0), Err(Errno::ENOTDIR));
    assert_eq!(access("/bin/missing", WRITE), Err(Errno::ENOENT));
    assert_eq!(access("file", 8), Err(Errno::EINVAL));
    assert_eq!(access("/dev/null", READ | WRITE), Ok(0));
}

/// The user is always 1000, and "`chown` and `setuid` with these numbers, or −1" are a success.
#[test]
fn there_is_one_user() {
    /// −1 as a `uid_t`: as it is.
    const SAME: u64 = 0xffff_ffff;
    let p = world();
    for number in [
        request::GETUID,
        request::GETEUID,
        request::GETGID,
        request::GETEGID,
    ] {
        assert_eq!(p.ask(number, []), Ok(1000));
    }
    let file = p.open("file", 0).unwrap();
    for (user, group, expected) in [
        (1000, 1000, Ok(0)),
        (SAME, SAME, Ok(0)),
        (u64::MAX, u64::MAX, Ok(0)),
        (SAME, 1000, Ok(0)),
        (0, 1000, Err(Errno::EPERM)),
        (1000, 0, Err(Errno::EPERM)),
        (SAME, 7, Err(Errno::EPERM)),
    ] {
        for number in [request::CHOWN, request::LCHOWN] {
            assert_eq!(
                p.with_path(number, "file", [user, group]),
                expected,
                "{user}, {group}"
            );
        }
        assert_eq!(p.ask(request::FCHOWN, [file, user, group]), expected);
        assert_eq!(p.ask(request::SETREUID, [user, group]), expected);
        assert_eq!(p.ask(request::SETREGID, [user, group]), expected);
        assert_eq!(p.ask(request::SETRESUID, [user, group, SAME]), expected);
        assert_eq!(p.ask(request::SETRESGID, [SAME, user, group]), expected);
    }
    for number in [request::SETUID, request::SETGID] {
        assert_eq!(p.ask(number, [1000]), Ok(0));
        assert_eq!(p.ask(number, [0]), Err(Errno::EPERM));
    }
    assert_eq!(p.ask(request::GETGROUPS, [0, 0]), Ok(0));
    let stat = p.stat("file").unwrap();
    assert_eq!((stat.user, stat.group, stat.links), (1000, 1000, 1));
    assert_eq!(
        p.with_path(request::CHOWN, "missing", [1000, 1000]),
        Err(Errno::ENOENT)
    );
}

/// `setuid` and `setgid` have one number, so −1 does not mean "as it is" there, and is one of "the
/// others": `EPERM`.
#[test]
fn minus_one_is_no_user() {
    let p = Program::new();
    for number in [request::SETUID, request::SETGID] {
        assert_eq!(p.ask(number, [u64::from(u32::MAX)]), Err(Errno::EPERM));
    }
}

/// `umask` "returns what was set before, and has no effect".
#[test]
fn umask_only_remembers() {
    let p = world();
    assert_eq!(p.ask(request::UMASK, [0o777]), Ok(0o022));
    // Only the 9 bits count, as POSIX has it.
    assert_eq!(p.ask(request::UMASK, [0o7027]), Ok(0o777));
    assert_eq!(p.ask(request::UMASK, [0]), Ok(0o027));
    p.ask(request::UMASK, [0o777]).unwrap();
    p.make_file("other", b"");
    assert_eq!(p.stat("other").unwrap().mode, 0o100_755);
}

/// What Hyle cannot do at all is `EPERM`.
#[test]
fn hard_links_and_devices_are_missing() {
    let p = world();
    let (old, new) = (text("file"), text("new"));
    assert_eq!(
        p.ask(request::LINK, [start(&old), start(&new)]),
        Err(Errno::EPERM)
    );
    // `S_IFIFO`, `S_IFCHR` and `S_IFSOCK`.
    for kind in [0o010_000, 0o020_000, 0o140_000] {
        let answer = p.with_path(request::MKNOD, "new", [kind | 0o600, 0]);
        assert_eq!(answer, Err(Errno::EPERM), "{kind:o}");
    }
    assert_eq!(p.stat("new").err(), Some(Errno::ENOENT));
}
