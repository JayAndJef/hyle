//! `exec` and `posix_spawn`. On this system no other program can really run, so these tests read
//! the start page that the new one would find.

use std::ffi::CString;

use protocol::programs::SignalSet;
use protocol::start_page::{Object, StartPage, UnixPage, UnixStart, Use};
use unix::errno::Errno;
use unix::numbers::{file, request};
use unix::signals::RESTART;

use crate::memory::{address, start, text};
use crate::program::{Answer, BOTH, MAKE, Program, READ, set};
use crate::world::{MS, PROGRAM, START, number};

/// `POSIX_SPAWN_SETPGROUP`.
const SET_GROUP: u64 = 2;
/// `POSIX_SPAWN_SETSIGDEF`.
const SET_USUAL: u64 = 4;
/// `POSIX_SPAWN_SETSIGMASK`.
const SET_BLOCKED: u64 = 8;
/// `POSIX_SPAWN_SETSID`.
const SET_SESSION: u64 = 128;

/// Makes the smallest file that can be a program: one Page of code. A program for Unix has the
/// number 72 in byte 7.
fn program(is_unix: bool) -> Vec<u8> {
    let mut file = vec![0; 128];
    file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    file[7] = if is_unix { 72 } else { 0 };
    for (at, byte) in [
        (16, 2),
        (18, 62),
        (20, 1),
        (32, 64),
        (54, 56),
        (56, 1),
        (64, 1),
        (68, 5),
    ] {
        file[at] = byte;
    }
    for (at, number) in [
        (24, 0x40_0000),
        (72, 120),
        (80, 0x40_0000),
        (96, 8),
        (104, 8),
    ] {
        file[at..at + 8].copy_from_slice(&u64::to_le_bytes(number));
    }
    file
}

/// Starts everything, with programs in `/usr/bin` and `/bin`.
fn world(start: &UnixStart) -> &'static Program {
    let p = Program::with(start);
    p.put("/usr/bin/env", &program(true));
    p.put("/bin/ls", &program(false));
    p
}

/// A list of texts as `exec` wants it, which ends with 0.
struct List {
    /// The texts, which the addresses lead to.
    _texts: Vec<CString>,
    /// Their addresses.
    addresses: Vec<u64>,
}

impl List {
    /// Makes one.
    fn new(texts: &[&str]) -> Self {
        let texts: Vec<CString> = texts.iter().map(text).collect();
        let addresses = texts.iter().map(start).chain([0]).collect();
        Self {
            _texts: texts,
            addresses,
        }
    }

    /// Returns the address of the list.
    fn at(&self) -> u64 {
        address(&self.addresses[..])
    }
}

/// `execve`. If it works, the program is replaced, and nobody can use the answer.
fn exec(p: &Program, path: &str, words: &[&str], environment: &[&str]) -> Result<Vec<u8>, Errno> {
    let (words, environment) = (List::new(words), List::new(environment));
    let answer = p.with_path(request::EXECVE, path, [words.at(), environment.at()]);
    start_page(p, PROGRAM).ok_or(answer.unwrap_err())
}

/// Returns the start page of a program. `None` if nobody has begun it with one.
fn start_page(p: &Program, program: u64) -> Option<Vec<u8>> {
    let root = p.root.server();
    let (_, address) = root.start_of(number(program))?;
    let mut bytes = Vec::new();
    while let Some((page, _)) = root.page(number(program), address + bytes.len() as u64) {
        bytes.extend(page);
    }
    let size = StartPage::used_size(bytes.first_chunk().unwrap()).unwrap();
    bytes.truncate(size);
    Some(bytes)
}

/// Returns the words of a page as text.
fn words(page: &UnixPage<'_>) -> Vec<String> {
    let text = |word: &[u8]| String::from_utf8(word.to_vec()).unwrap();
    page.words().map(text).collect()
}

/// The new program gets its words, the environment, and everything that is not marked with
/// `FD_CLOEXEC`, with the same numbers.
#[test]
fn exec_hands_over_everything() {
    let p = world(&UnixStart {
        umask: 0o27,
        ..crate::program::plain_start()
    });
    p.make_file("a", b"abc");
    p.make_folder("folder").unwrap();
    assert_eq!(p.open("/dev/null", READ), Ok(0));
    assert_eq!(p.open("a", BOTH | file::APPEND), Ok(1));
    assert_eq!(p.open("a", READ | file::CLOSE_AT_EXEC), Ok(2));
    assert_eq!(p.pipe(file::NEVER_WAIT), Ok([3, 4]));
    assert_eq!(p.open("folder/../folder", file::FOLDER), Ok(5));
    assert_eq!(p.ask(request::DUP2, [1, 9]), Ok(9));
    // One of two copies is marked.
    assert_eq!(p.fcntl(4, file::F_SETFD, 1), Ok(0));
    assert_eq!(p.ask(request::DUP2, [4, 7]), Ok(7));
    let streams = [1, 3, 7].map(|number| p.stream(number));

    let bytes = exec(p, "/usr/bin/env", &["env", "", "two words"], &["A=1", "B="]).unwrap();
    let page = UnixPage::read(&bytes).unwrap();
    assert_eq!(words(&page), ["env", "", "two words"]);
    assert!(page.environment().eq([&b"A=1"[..], b"B="]));
    let start = page.start();
    assert_eq!(
        (start.program.get(), start.creator.get(), start.umask),
        (PROGRAM, 1, 0o27)
    );
    assert_eq!(
        (start.ignored, start.blocked),
        (SignalSet::EMPTY, SignalSet::EMPTY)
    );
    assert_eq!(
        (start.alarm, start.interval, start.terminal),
        (None, 0, None)
    );
    let found: Vec<_> = page
        .descriptors()
        .map(|one| {
            let object = match one.object {
                Object::Stream(stream) => format!("{:?} {}", stream.service, stream.number),
                Object::Folder(path) => String::from_utf8(path.to_vec()).unwrap(),
                Object::Null => "null".to_owned(),
                other => format!("{other:?}"),
            };
            (one.number, object, one.usage, one.same_as)
        })
        .collect();
    let name = |service: &str, stream: u64| format!("{:?} {stream}", crate::world::name(service));
    let append = Use::READ.with(Use::WRITE).with(Use::APPEND);
    assert_eq!(
        found,
        [
            (0, "null".to_owned(), Use::READ, 0),
            (1, name("files", streams[0]), append, 1),
            (
                3,
                name("pipes", streams[1]),
                Use::READ.with(Use::NEVER_WAIT),
                3
            ),
            (5, "/home/folder".to_owned(), Use::READ, 5),
            (
                7,
                name("pipes", streams[2]),
                Use::WRITE.with(Use::NEVER_WAIT),
                7
            ),
            (9, name("files", streams[0]), append, 1),
        ]
    );
}

/// "Alarm, and which signals are ignored or blocked" stay. Handlers become the usual effect.
#[test]
fn exec_keeps_the_settings_for_signals() {
    let p = world(&crate::program::plain_start());
    p.handle(10, RESTART, || {});
    p.action(12, 1, 0, 0).unwrap();
    p.action(17, 1, 0, 0).unwrap();
    p.mask(0, &[10, 15]);
    let times = [0_i64, 500_000, 2, 0];
    p.ask(request::SETITIMER, [0, address(&times), 0]).unwrap();
    p.kill(i64::try_from(PROGRAM).unwrap(), 15).unwrap();
    let now = p.now();
    let bytes = exec(p, "/usr/bin/env", &["env"], &[]).unwrap();
    let start = UnixPage::read(&bytes).unwrap().start();
    assert_eq!(start.ignored.0, set(&[12, 17]));
    assert_eq!(start.blocked.0, set(&[10, 15]));
    assert_eq!(start.interval, 500 * MS);
    let alarm = format!("{:?}", start.alarm.unwrap());
    assert!(alarm.contains(&format!("{}", START + 2)), "{alarm}");
    assert!(p.now() - now < 2 * MS);
    // What waits goes on waiting.
    let waits = p.root.server().waiting_signals(number(PROGRAM));
    assert_eq!(waits.0, set(&[15]));
}

/// If `exec` fails, the program has everything as before.
#[test]
fn a_failed_exec_changes_nothing() {
    let p = world(&crate::program::plain_start());
    p.make_folder("folder").unwrap();
    p.make_file("text", b"hello");
    p.make_file("empty", b"");
    p.make_file("elf", &program(true)[..100]);
    p.make_file("a", b"abc");
    let a = p.open("a", READ | file::CLOSE_AT_EXEC).unwrap();
    for (path, expected) in [
        ("missing", Errno::ENOENT),
        ("a/b", Errno::ENOTDIR),
        ("folder", Errno::EACCES),
        ("text", Errno::ENOEXEC),
        ("empty", Errno::ENOEXEC),
        ("elf", Errno::ENOEXEC),
        ("/dev/null", Errno::EACCES),
    ] {
        assert_eq!(exec(p, path, &["x"], &[]), Err(expected), "{path}");
    }
    let long = "x".repeat(300_000);
    assert_eq!(
        exec(p, "/usr/bin/env", &["env", &long], &[]),
        Err(Errno::E2BIG)
    );
    assert_eq!(
        exec(p, "/usr/bin/env", &["env"], &[&long]),
        Err(Errno::E2BIG)
    );
    assert_eq!(p.read(a, 9), Ok(b"abc".to_vec()));
    assert!(p.fork().is_ok());
    // About 256 KiB fit.
    let long = "x".repeat(250_000);
    assert!(exec(p, "/usr/bin/env", &["env", &long], &[]).is_ok());
}

/// "A script begins with `#!` and the path of a program. With `#!`, it can have 255 bytes, and it
/// can name one argument."
#[test]
fn scripts_name_their_program() {
    let tail = "x".repeat(300);
    let exact = format!("#!/usr/bin/env {}\n", "y".repeat(240));
    assert_eq!(exact.len(), 256);
    let too_long = format!("#!/usr/bin/env {}\n", "y".repeat(241));
    for (line, expected) in [
        (
            "#!/usr/bin/env\n",
            Some(vec!["/usr/bin/env", "script", "one"]),
        ),
        (
            "#!/usr/bin/env",
            Some(vec!["/usr/bin/env", "script", "one"]),
        ),
        (
            "#! \t/usr/bin/env  -x  y \t\nrest",
            Some(vec!["/usr/bin/env", "-x  y", "script", "one"]),
        ),
        (
            &exact,
            Some(vec!["/usr/bin/env", &exact[15..255], "script", "one"]),
        ),
        (&too_long, None),
        ("#!\n", None),
        ("#!   \n", None),
        ("#!script\n", None),
        (&("#!/usr/bin/env ".to_owned() + &tail), None),
    ] {
        let p = world(&crate::program::plain_start());
        p.make_file("script", line.as_bytes());
        match (exec(p, "script", &["name", "one"], &[]), expected) {
            (Ok(bytes), Some(expected)) => {
                assert_eq!(
                    words(&UnixPage::read(&bytes).unwrap()),
                    expected,
                    "{line:?}"
                );
            }
            (answer, expected) => {
                assert_eq!(expected, None, "{line:?}");
                assert_eq!(answer, Err(Errno::ENOEXEC), "{line:?}");
            }
        }
        p.finish();
    }
}

/// "A file that is not in `/bin` or `/usr` makes the program untrusted for good." For a script, the
/// file of its program counts.
#[test]
fn files_of_the_user_are_untrusted() {
    for (path, expected) in [
        ("/usr/bin/env", false),
        ("own", true),
        ("script", false),
        ("link", false),
    ] {
        let p = world(&crate::program::plain_start());
        p.make_file("own", &program(true));
        p.make_file("script", b"#!/usr/bin/env\n");
        p.link("/usr/bin/env", "link").unwrap();
        exec(p, path, &["x"], &[]).unwrap();
        assert_eq!(
            p.root.server().is_untrusted(number(PROGRAM)),
            expected,
            "{path}"
        );
        p.finish();
    }
}

/// A program for Hyle "gets its words, and what descriptors 0 to 2 lead to".
#[test]
fn exec_of_a_program_for_hyle() {
    let p = world(&crate::program::plain_start());
    assert_eq!(p.open("/dev/null", READ), Ok(0));
    let [_, to] = p.pipe(0).unwrap();
    assert_eq!(to, 2);
    let stream = p.stream(to);
    let bytes = exec(p, "/bin/ls", &["ls", "-l"], &["A=1"]).unwrap();
    let page = StartPage::read(&bytes).unwrap();
    assert!(page.words().eq(["ls", "-l"]));
    assert!(page.nowhere().stdin);
    assert_eq!(page.streams().stderr.unwrap().number.get(), stream);
}

/// One action for `posix_spawn`, in the order of `musl`.
#[repr(C)]
struct Act {
    /// The one before.
    next: u64,
    /// The one that comes next in time.
    after: u64,
    /// What to do: 1 closes, 2 is `dup2`, 3 opens, 4 is `chdir`.
    command: u32,
    /// The descriptor.
    number: u32,
    /// The one to copy.
    source: u32,
    /// The flags for `open`.
    flags: u32,
    /// The rights for `open`.
    mode: u32,
    /// The path.
    path: [u8; 32],
}

/// What a test wants of `posix_spawn`.
#[derive(Default)]
struct Wish<'a> {
    /// Commands, with the descriptor, the source, the flags and the path.
    acts: &'a [(u32, u32, u32, u64, &'a str)],
    /// The flags.
    flags: u64,
    /// The group.
    group: u64,
    /// Signals with their usual effect.
    usual: u64,
    /// Blocked signals.
    blocked: u64,
}

/// `posix_spawn`.
fn spawn(p: &Program, path: &str, wish: &Wish<'_>) -> Answer {
    let mut acts: Vec<Act> = wish
        .acts
        .iter()
        .map(|(command, number, source, flags, path)| {
            let mut bytes = [0; 32];
            bytes[..path.len()].copy_from_slice(path.as_bytes());
            Act {
                next: 0,
                after: 0,
                command: *command,
                number: *number,
                source: *source,
                flags: u32::try_from(*flags).unwrap(),
                mode: 0o666,
                path: bytes,
            }
        })
        .collect();
    // From the last one to the first, so that each has its final place.
    let mut after = 0;
    let base = address(&acts[..]);
    for place in (0..acts.len()).rev() {
        acts[place].after = after;
        after = base + (place * size_of::<Act>()) as u64;
    }
    let (path, words, environment) = (text(path), List::new(&["x"]), List::new(&["A=1"]));
    let mut all = [0_u64; 39];
    all[..7].copy_from_slice(&[
        start(&path),
        0,
        words.at(),
        environment.at(),
        after,
        wish.flags,
        wish.group,
    ]);
    all[7] = wish.usual;
    all[23] = wish.blocked;
    // The list must stay until here.
    let answer = p.ask(request::HYLE_SPAWN, [address(&all)]);
    drop(acts);
    answer
}

/// The actions happen in their order, in the new program only.
#[test]
fn spawn_carries_out_its_actions() {
    let p = world(&crate::program::plain_start());
    p.make_folder("folder").unwrap();
    p.make_file("folder/in", b"in");
    let [from, to] = p.pipe(0).unwrap();
    assert_eq!([from, to], [0, 1]);
    let secret = p.open("folder/in", READ | file::CLOSE_AT_EXEC).unwrap();
    let acts = [
        (2, 5, 1, 0, ""),
        (1, 0, 0, 0, ""),
        (4, 0, 0, 0, "folder"),
        (3, 0, 0, READ, "in"),
        (3, 1, 0, MAKE, "out"),
        (2, 2, 1, 0, ""),
    ];
    let wish = Wish {
        acts: &acts,
        ..Wish::default()
    };
    let child = spawn(p, "/usr/bin/env", &wish).unwrap();
    let bytes = start_page(p, child).unwrap();
    let page = UnixPage::read(&bytes).unwrap();
    assert_eq!(
        (page.start().program.get(), page.start().creator.get()),
        (child, PROGRAM)
    );
    let found: Vec<_> = page
        .descriptors()
        .map(|one| (one.number, one.same_as))
        .collect();
    assert_eq!(found, [(0, 0), (1, 1), (2, 1), (5, 5)]);
    assert!(p.stat("folder/out").is_ok());
    // Nothing has changed here.
    assert_eq!(p.folder().unwrap(), "/home");
    assert_eq!(p.read(secret, 9), Ok(b"in".to_vec()));
    p.write(to, b"x").unwrap();
    assert_eq!(p.read(from, 1), Ok(b"x".to_vec()));
    assert_eq!(p.open("/dev/null", READ), Ok(3));
    p.world.other(child).exit(4);
    assert_eq!(p.wait(-1, 0).unwrap().unwrap().status, 4 << 8);
}

/// An action or a program that does not work gives an error, and there is no child.
#[test]
fn a_failed_spawn_leaves_nothing() {
    let p = world(&crate::program::plain_start());
    let missing = [(3, 0, 0, READ, "missing")];
    let closed = [(2, 5, 9, 0, "")];
    for (path, acts, expected) in [
        ("/usr/bin/env", &missing[..], Errno::ENOENT),
        ("/usr/bin/env", &closed, Errno::EBADF),
        ("missing", &[], Errno::ENOENT),
    ] {
        let wish = Wish {
            acts,
            ..Wish::default()
        };
        assert_eq!(spawn(p, path, &wish), Err(expected), "{path}");
        assert_eq!(p.wait(-1, 0), Err(Errno::ECHILD));
    }
    let session = Wish {
        flags: SET_SESSION,
        ..Wish::default()
    };
    assert_eq!(spawn(p, "/usr/bin/env", &session), Err(Errno::EPERM));
    // `POSIX_SPAWN_SETSCHEDPARAM`.
    let schedule = Wish {
        flags: 16,
        ..Wish::default()
    };
    assert_eq!(spawn(p, "/usr/bin/env", &schedule), Err(Errno::ENOSYS));
}

/// The attributes: group, blocked signals, and signals with their usual effect.
#[test]
fn spawn_follows_its_attributes() {
    let p = world(&crate::program::plain_start());
    p.action(12, 1, 0, 0).unwrap();
    p.action(15, 1, 0, 0).unwrap();
    p.handle(10, 0, || {});
    p.mask(0, &[10]);
    let plain = spawn(p, "/usr/bin/env", &Wish::default()).unwrap();
    let start = UnixPage::read(&start_page(p, plain).unwrap())
        .unwrap()
        .start();
    assert_eq!(
        (start.ignored.0, start.blocked.0),
        (set(&[12, 15]), set(&[10]))
    );
    assert_eq!(
        p.ask(request::GETPGID, [plain]),
        p.ask(request::GETPGID, [0])
    );
    let wish = Wish {
        flags: SET_GROUP | SET_USUAL | SET_BLOCKED,
        usual: set(&[12]),
        blocked: set(&[2]),
        ..Wish::default()
    };
    let other = spawn(p, "/usr/bin/env", &wish).unwrap();
    let start = UnixPage::read(&start_page(p, other).unwrap())
        .unwrap()
        .start();
    assert_eq!((start.ignored.0, start.blocked.0), (set(&[15]), set(&[2])));
    assert_eq!(p.ask(request::GETPGID, [other]), Ok(other));
    // An alarm is not inherited.
    assert_eq!(start.alarm, None);
}
