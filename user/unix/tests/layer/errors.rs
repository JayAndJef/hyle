//! Which error of a server becomes which `errno`, and what is missing.

use protocol::{Argument, Error, Failure, files, pipes};
use unix::errno::{About, Errno};
use unix::numbers::request;

use crate::program::{BOTH, IN, MAKE, Program, READ, Wish};

/// All kinds of things that an error can be about.
const ALL: [About; 8] = [
    About::Path,
    About::Change,
    About::Stream,
    About::Pipe,
    About::Program,
    About::NewProgram,
    About::Memory,
    About::Other,
];

/// The first table of the page.
#[test]
fn errors_that_all_servers_have() {
    let errno = |about: About, error: Error| about.errno(Failure::Error(error));
    for about in ALL {
        assert_eq!(
            errno(about, Error::InvalidArgument(Argument::Word1)),
            Errno::EINVAL,
            "{about:?}"
        );
        assert_eq!(
            errno(about, Error::AlreadyExists),
            Errno::EEXIST,
            "{about:?}"
        );
        assert_eq!(errno(about, Error::OutOfMemory), Errno::ENOMEM, "{about:?}");
        assert_eq!(errno(about, Error::Gone), Errno::EIO, "{about:?}");
        assert_eq!(
            errno(about, Error::UnknownOperation),
            Errno::EIO,
            "{about:?}"
        );
        assert_eq!(errno(about, Error::NotYet), Errno::EAGAIN, "{about:?}");
        assert_eq!(about.errno(Failure::Malformed), Errno::EIO, "{about:?}");
    }
    for (about, not_found) in [
        (About::Path, Errno::ENOENT),
        (About::Change, Errno::ENOENT),
        (About::Stream, Errno::EBADF),
        (About::Program, Errno::ESRCH),
    ] {
        assert_eq!(errno(about, Error::NotFound), not_found, "{about:?}");
    }
    for (about, not_allowed) in [
        (About::Path, Errno::EACCES),
        (About::Stream, Errno::EBADF),
        (About::Program, Errno::EPERM),
    ] {
        assert_eq!(errno(about, Error::NotAllowed), not_allowed, "{about:?}");
    }
    for (about, limit) in [
        (About::Path, Errno::EMFILE),
        (About::Stream, Errno::EMFILE),
        (About::NewProgram, Errno::EAGAIN),
        (About::Memory, Errno::ENOMEM),
        (About::Other, Errno::EAGAIN),
    ] {
        assert_eq!(errno(about, Error::LimitReached), limit, "{about:?}");
    }
}

/// The second one.
#[test]
fn errors_of_files_and_pipes() {
    let errno = |about: About, own: Error| about.errno(Failure::Error(own));
    for about in [About::Path, About::Change, About::Stream] {
        for (own, expected) in [
            (files::NOT_A_FOLDER, Errno::ENOTDIR),
            (files::IS_A_FOLDER, Errno::EISDIR),
            (files::NOT_EMPTY, Errno::ENOTEMPTY),
            (files::FULL, Errno::ENOSPC),
            (files::TOO_FAR, Errno::EFBIG),
            (files::PATH_TOO_LONG, Errno::ENAMETOOLONG),
            (files::DISK_FAILED, Errno::EIO),
            (files::OTHER_PLACE, Errno::EXDEV),
        ] {
            assert_eq!(errno(about, own), expected, "{about:?}, {own:?}");
        }
    }
    assert_eq!(errno(About::Pipe, pipes::FULL), Errno::ENFILE);
    // `NoReader` has the number of `NotAFolder`. The tests for `SIGPIPE` look at it.
}

/// "The end of a server shows as `EIO` for all descriptors that led to it." The others go on.
#[test]
fn a_server_ends() {
    let p = Program::new();
    p.make_file("a", b"abc");
    let a = p.open("a", BOTH).unwrap();
    let [from, to] = p.pipe(0).unwrap();
    p.end_server("files");
    assert_eq!(p.read(a, 1), Err(Errno::EIO));
    assert_eq!(p.write(a, b"x"), Err(Errno::EIO));
    assert_eq!(p.write(to, b"x"), Ok(1));
    assert_eq!(p.read(from, 1), Ok(b"x".to_vec()));
    // POSIX allows `EIO` here, but the number has to be free afterwards.
    assert!(matches!(p.close(a), Ok(0) | Err(Errno::EIO)));
    assert_eq!(p.close(a), Err(Errno::EBADF));
    p.end_server("pipes");
    assert_eq!(p.read(from, 1), Err(Errno::EIO));
    assert_eq!(p.write(to, b"x"), Err(Errno::EIO));
}

/// "If the server does not run, it is `EIO`" for what needs it.
#[test]
fn no_server_for_files() {
    let p = Program::new();
    p.make_file("a", b"abc");
    p.end_server("files");
    assert_eq!(p.stat("a").err(), Some(Errno::EIO));
    assert_eq!(p.open("a", READ), Err(Errno::EIO));
    assert_eq!(p.open("new", MAKE), Err(Errno::EIO));
}

/// The same for `pipes`.
#[test]
fn no_server_for_pipes() {
    let p = Program::new();
    p.end_server("pipes");
    assert_eq!(p.pipe(0).err(), Some(Errno::EIO));
}

/// The same for somebody who waits at the moment.
#[test]
fn a_server_ends_while_somebody_waits() {
    let p = Program::new();
    let [from, _to] = p.pipe(0).unwrap();
    p.after(5, || p.end_server("pipes"));
    // It learns that at the latest from the next thing that wakes it up.
    p.handle(10, unix::signals::RESTART, || {});
    let child = p.fork().unwrap();
    p.after(9, move || child.send(crate::world::PROGRAM, 10));
    assert_eq!(p.read(from, 1), Err(Errno::EIO));
    let mut wishes = [Wish::new(from, IN)];
    assert_eq!(p.poll(&mut wishes, 0), Ok(1));
    assert!(wishes[0].found != 0);
}

/// "For `files`, a new `open` works again", and the old descriptors stay `EIO`.
#[test]
fn a_new_server_for_files() {
    let p = Program::new();
    p.make_file("a", b"abc");
    let old = p.open("a", BOTH).unwrap();
    p.end_server("files");
    p.start_files();
    let new = p.open("/home/b", MAKE).unwrap();
    assert_eq!(p.write(new, b"new"), Ok(3));
    assert_eq!(p.read(old, 1), Err(Errno::EIO));
    assert_eq!(p.stat_of(old).err(), Some(Errno::EIO));
    assert_eq!(p.stat("/home/b").unwrap().size, 3);
}

/// "Without another one there, that is `ENOSYS`", also for a number that Linux does not have.
#[test]
fn missing_functions() {
    let p = Program::new();
    // `sched_setparam` to `sched_rr_get_interval`, `timer_create` and its relatives, `mq_open` and
    // its relatives, `shmget`, `semget`, `msgget`, `rt_sigqueueinfo`.
    let missing = (142..=148)
        .chain(222..=226)
        .chain(240..=245)
        .chain([29, 64, 68, 129]);
    for number in missing.chain([10_000, u64::MAX, 0x4800_0099]) {
        assert_eq!(
            p.ask(number, [1, 2, 3, 4, 5, 6]),
            Err(Errno::ENOSYS),
            "request {number}"
        );
    }
    for number in [request::SOCKET, request::SOCKETPAIR] {
        assert_eq!(p.ask(number, [1, 1, 0]), Err(Errno::EAFNOSUPPORT));
    }
}

/// Requests for terminals fail at everything else, and "any other `ioctl`" at all.
#[test]
fn requests_for_devices() {
    use unix::numbers::device;
    let p = Program::new();
    p.make_file("a", b"");
    let a = p.open("a", BOTH).unwrap();
    let [from, _] = p.pipe(0).unwrap();
    let null = p.open("/dev/null", BOTH).unwrap();
    let mut words = [0_u64; 16];
    let to = crate::memory::place(&mut words);
    for descriptor in [a, from, null] {
        for wish in [
            device::TCGETS,
            device::TCSETS,
            device::TIOCGWINSZ,
            device::TIOCGPGRP,
            0x1234,
        ] {
            let answer = p.ask(request::IOCTL, [descriptor, wish, to]);
            assert_eq!(answer, Err(Errno::ENOTTY), "{descriptor}, {wish:#x}");
        }
    }
    assert_eq!(
        p.ask(request::IOCTL, [99, device::TCGETS, to]),
        Err(Errno::EBADF)
    );
}

/// "`setrlimit`: success if nothing changes, otherwise `EPERM`", and its relatives.
#[test]
fn limits_do_not_change() {
    /// `RLIMIT_NOFILE`.
    const FILES: u64 = 7;
    let p = Program::new();
    let mut limit = [0_u64; 2];
    let to = crate::memory::place(&mut limit);
    assert_eq!(p.ask(request::GETRLIMIT, [FILES, to]), Ok(0));
    assert_eq!(limit, [256, 256]);
    assert_eq!(p.ask(request::SETRLIMIT, [FILES, to]), Ok(0));
    let other = [100_u64, 256];
    let answer = p.ask(request::SETRLIMIT, [FILES, crate::memory::address(&other)]);
    assert_eq!(answer, Err(Errno::EPERM));
    assert_eq!(p.ask(request::GETRLIMIT, [99, to]), Err(Errno::EINVAL));
}
