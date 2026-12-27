//! Tests of whole requests that look at the inside too. The stand-ins take the place of the
//! kernel, of the root program and of the clock.

use std::cell::Cell;
use std::format;
use std::rc::Rc;
use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;

use proptest::prelude::*;
use protocol::files::{
    Answer, Entries, FULL, PATH_TOO_LONG, Place, Position, Request, TOO_FAR, Thing,
};
use protocol::programs::LAST_SLOT;
use protocol::{Message, TypedRequest};
use runtime::client::Connection;
use runtime::root::Mapping;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

use super::*;

/// The number of the server as a program.
const SERVER: u64 = 7;

/// A clock on paper. It counts how often somebody asks.
#[derive(Clone, Default)]
struct Paper(Rc<Cell<(u64, u64)>>);

impl Clock for Paper {
    fn seconds(&mut self) -> u64 {
        let (now, asked) = self.0.get();
        self.0.set((now, asked + 1));
        now
    }
}

impl Paper {
    /// Changes the time, and forgets who has asked.
    fn set(&self, now: u64) {
        self.0.set((now, 0));
    }

    /// Returns how often somebody has asked.
    fn asked(&self) -> u64 {
        self.0.get().1
    }
}

/// Starts the server as a client of the root program.
fn start<'a>(
    root: &'a StandIn<RootStandIn>,
    clock: &Paper,
    limit: u64,
) -> StandIn<FileServer<Paper, impl RootCalls + 'a>> {
    let calls = Root::with_calls(root.client(SERVER));
    let server = FileServer::new(calls, root.notification(), clock.clone(), limit);
    StandIn::new(server.unwrap())
}

/// A program with a buffer.
struct Program<'a, C: RootCalls> {
    /// The server.
    server: &'a StandIn<FileServer<Paper, C>>,
    /// The number of the program.
    number: u64,
    /// Its buffer.
    buffer: Mapping,
}

impl<'a, C: RootCalls> Program<'a, C> {
    /// Asks for the buffer.
    fn new(
        root: &StandIn<RootStandIn>,
        server: &'a StandIn<FileServer<Paper, C>>,
        number: u64,
    ) -> Self {
        let connection = Connection::with_calls(server.client(number), LAST_SLOT, None);
        let buffer = connection.open_buffer(&Root::with_calls(root.client(number)), files::NUMBER);
        Self {
            server,
            number,
            buffer: buffer.unwrap(),
        }
    }

    /// Sends a request.
    fn ask<R: TypedRequest>(&self, request: R) -> Result<R::Answer, Error> {
        let answer = self.server.client(self.number).ask(request);
        answer.map_err(|failure| match failure {
            Failure::Error(error) => error,
            Failure::Malformed => panic!("the answer is malformed"),
        })
    }

    /// Puts text into the buffer. Returns its length.
    fn put(&self, text: &str) -> u64 {
        self.buffer.write(0, text.as_bytes()).unwrap();
        text.len() as u64
    }

    /// Puts two paths into the buffer. Returns their lengths.
    fn put_both(&self, first: &str, second: &str) -> (u64, u64) {
        self.put(&[first, second].concat());
        (first.len() as u64, second.len() as u64)
    }

    /// Opens a file with this number for `how`.
    fn open(&self, path: &str, how: u64) -> Result<(u64, u64), Error> {
        let how = How::from_number(how).unwrap();
        let path = self.put(path);
        match self.ask(Request::Open {
            path,
            how,
            follow: true,
        })? {
            Answer::Open { stream, size } => Ok((stream, size)),
            answer => panic!("{answer:?}"),
        }
    }

    fn make_folder(&self, path: &str) -> Result<(), Error> {
        let path = self.put(path);
        self.ask(Request::MakeFolder { path }).map(drop)
    }

    fn remove(&self, path: &str, kind: EntryKind) -> Result<(), Error> {
        let path = self.put(path);
        self.ask(Request::Remove { path, kind }).map(drop)
    }

    fn rename(&self, old: &str, new: &str) -> Result<(), Error> {
        let (old, new) = self.put_both(old, new);
        self.ask(Request::Rename { old, new }).map(drop)
    }

    /// Returns kind, size, time and number.
    fn look_up(&self, path: &str) -> Result<(EntryKind, u64, u64, u64), Error> {
        let path = self.put(path);
        match self.ask(Request::LookUp { path })? {
            Answer::LookUp {
                kind,
                size,
                time,
                number,
            } => Ok((kind, size, time, number.get())),
            answer => panic!("{answer:?}"),
        }
    }

    fn write(&self, stream: u64, bytes: &[u8]) -> Result<u64, Error> {
        self.buffer.write(0, bytes).unwrap();
        let count = bytes.len() as u64;
        match self.ask(streams::Request::Write { stream, count })? {
            streams::Answer::Write { count } => Ok(count),
            answer => panic!("{answer:?}"),
        }
    }

    fn read(&self, stream: u64, most: u64) -> Result<Vec<u8>, Error> {
        match self.ask(streams::Request::Read { stream, most })? {
            streams::Answer::Read { count } => {
                let mut bytes = vec![0; count as usize];
                self.buffer.read(0, &mut bytes).unwrap();
                Ok(bytes)
            }
            answer => panic!("{answer:?}"),
        }
    }

    fn move_to(&self, stream: u64, position: u64) -> Result<u64, Error> {
        let position = Position::new(position).unwrap();
        match self.ask(Request::MoveTo { stream, position })? {
            Answer::MoveTo { size } => Ok(size),
            answer => panic!("{answer:?}"),
        }
    }

    fn close(&self, stream: u64) -> Result<(), Error> {
        self.ask(streams::Request::Close { stream }).map(drop)
    }

    fn let_into(
        &self,
        program: u64,
        top: &str,
        current: &str,
        rights: Rights,
    ) -> Result<(), Error> {
        let (top, current) = self.put_both(top, current);
        let program = ProgramNumber::new(program).unwrap();
        self.ask(Request::AdmitTo {
            program,
            top,
            current,
            rights,
        })
        .map(drop)
    }

    fn folder(&self) -> Result<String, Error> {
        match self.ask(Request::Folder)? {
            Answer::Folder { path } => {
                let mut bytes = vec![0; path as usize];
                self.buffer.read(0, &mut bytes).unwrap();
                Ok(String::from_utf8(bytes).unwrap())
            }
            answer => panic!("{answer:?}"),
        }
    }

    /// Returns the names, how many bytes there are, and whether more follow.
    fn list(&self, path: &str, after: &str) -> Result<(Vec<String>, u64, bool), Error> {
        let (path, after) = self.put_both(path, after);
        match self.ask(Request::List { path, after })? {
            Answer::List { bytes, more } => {
                let mut copy = vec![0; bytes as usize];
                self.buffer.read(0, &mut copy).unwrap();
                let names = Entries::new(&copy).map(|entry| entry.unwrap().name.to_string());
                Ok((names.collect(), bytes, more))
            }
            answer => panic!("{answer:?}"),
        }
    }

    fn free(&self) -> u64 {
        match self.ask(Request::Space) {
            Ok(Answer::Space { free, .. }) => free,
            answer => panic!("{answer:?}"),
        }
    }
}

/// The word of a wrong argument.
const fn wrong(word: Argument) -> Error {
    Error::InvalidArgument(word)
}

/// The example on the page.
#[test]
fn the_example_of_the_page_works() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 100);
    let init = Program::new(&root, &server, 1);
    init.let_into(20, "/", "/home", Rights::ReadWrite).unwrap();
    let program = Program::new(&root, &server, 20);
    assert_eq!(program.folder().as_deref(), Ok("/home"));

    assert_eq!(program.make_folder("work"), Ok(()));
    let (stream, size) = program.open("work/a.txt", 10).unwrap();
    assert_eq!(size, 0);
    assert_eq!(program.write(stream, b"hello"), Ok(5));
    assert_eq!(program.remove("work", EntryKind::Folder), Err(NOT_EMPTY));
    assert_eq!(program.rename("work/a.txt", "b.txt"), Ok(()));
    clock.set(1_800_000_000);
    assert_eq!(program.write(stream, b"!"), Ok(1));
    let (kind, size, time, number) = program.look_up("/home/b.txt").unwrap();
    assert_eq!((kind, size, time), (EntryKind::File, 6, 1_800_000_000));
    let kind = program.ask(streams::Request::Kind { stream });
    let expected = streams::Answer::Kind {
        kind: Kind::File(number.try_into().unwrap()),
        direction: streams::Direction::Write,
    };
    assert_eq!(kind, Ok(expected));
    let (names, bytes, more) = program.list("/", "").unwrap();
    assert_eq!(
        (names, bytes, more),
        (["bin", "home", "tmp"].map(String::from).into(), 64, false)
    );
}

#[test]
fn only_changes_need_the_time() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 100);
    let init = Program::new(&root, &server, 1);
    let (stream, _) = init.open("/a", 11).unwrap();
    init.write(stream, b"text").unwrap();
    init.make_folder("/f").unwrap();
    clock.set(5);
    init.look_up("/a").unwrap();
    init.list("/", "").unwrap();
    init.move_to(stream, 1).unwrap();
    assert_eq!(init.read(stream, 9).as_deref(), Ok(&b"ext"[..]));
    init.open("/a", 3).unwrap();
    init.rename("/a", "/a").unwrap();
    assert_eq!(init.make_folder("/a"), Err(Error::AlreadyExists));
    init.move_to(stream, (1 << 20) + 5).unwrap();
    assert_eq!(init.write(stream, b"x"), Err(TOO_FAR));
    init.close(stream).unwrap();
    assert_eq!(clock.asked(), 0);
    init.rename("/a", "/f/a").unwrap();
    assert_eq!(clock.asked(), 1);
    // The file itself has not changed.
    assert_eq!(init.look_up("/f/a").unwrap().2, 0);
    assert_eq!(init.look_up("/f").unwrap().2, 5);
    assert_eq!(init.look_up("/").unwrap().2, 5);
}

#[test]
fn a_gap_has_zeros_also_where_the_file_had_bytes() {
    let (root, clock) = (StandIn::root(), Paper::default());
    // Room for the first folders, one file, and 257 Pages of it.
    let server = start(&root, &clock, 2 + 1 + 257);
    let init = Program::new(&root, &server, 1);
    let (stream, _) = init.open("/a", 11).unwrap();
    assert_eq!(init.write(stream, &[9; 10_000]), Ok(10_000));
    // Another stream makes the file empty. The first one keeps its position.
    init.open("/a", 18).unwrap();
    assert_eq!(init.write(stream, b"x"), Ok(1));
    assert_eq!(init.move_to(stream, 0), Ok(10_001));
    let bytes = init.read(stream, 65_536).unwrap();
    assert!(bytes[..10_000].iter().all(|byte| *byte == 0));
    assert_eq!(bytes[10_000..], *b"x");

    // The largest gap, and one byte more.
    let (stream, size) = init.open("/a", 19).unwrap();
    assert_eq!(size, 0);
    init.move_to(stream, (1 << 20) + 1).unwrap();
    assert_eq!(init.write(stream, b"x"), Err(TOO_FAR));
    assert_eq!(init.move_to(stream, 1 << 20), Ok(0));
    // Only one more Page is free behind the gap.
    assert_eq!(init.write(stream, &[1; 5000]), Ok(4096));
    assert_eq!((init.free(), init.write(stream, b"x")), (0, Err(FULL)));
    assert_eq!(init.look_up("/a").unwrap().1, (1 << 20) + 4096);
}

#[test]
fn a_gap_that_does_not_fit_changes_nothing() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 2 + 1 + 2);
    let init = Program::new(&root, &server, 1);
    let (stream, _) = init.open("/a", 10).unwrap();
    init.move_to(stream, 8192).unwrap();
    assert_eq!(init.write(stream, b"x"), Err(FULL));
    assert_eq!(init.free(), 2);
    assert_eq!(init.move_to(stream, 8191), Ok(0));
    assert_eq!(init.write(stream, b"xy"), Ok(1));
    assert_eq!(init.make_folder("/b"), Err(FULL));
}

#[test]
fn a_file_counts_until_its_last_stream_ends() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 10);
    let init = Program::new(&root, &server, 1);
    // `/` and `/home` count. `/bin` and `/tmp` have room of their own.
    assert_eq!(init.free(), 8);
    let (stream, _) = init.open("/a", 11).unwrap();
    init.write(stream, &[1; 4097]).unwrap();
    init.remove("/a", EntryKind::File).unwrap();
    assert_eq!(init.free(), 5);
    // An admission that waits is a user too.
    let program = ProgramNumber::new(20).unwrap();
    init.ask(streams::Request::Admit { stream, program })
        .unwrap();
    init.close(stream).unwrap();
    assert_eq!(init.free(), 5);
    let other = Program::new(&root, &server, 20);
    assert_eq!(other.read(stream, 1), Ok(vec![]));
    root.end(20);
    server.signal(1);
    assert_eq!(init.free(), 8);
    assert!(server.server().opened.stream(stream).is_err());
}

#[test]
fn appending_ignores_the_position() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 100);
    let init = Program::new(&root, &server, 1);
    let (first, _) = init.open("/a", 15).unwrap();
    let (second, _) = init.open("/a", 14).unwrap();
    init.write(first, b"one").unwrap();
    init.write(second, b"two").unwrap();
    init.move_to(first, 1 << 40).unwrap();
    init.write(first, b"three").unwrap();
    assert_eq!(init.read(first, 9), Ok(vec![]));
    init.move_to(first, 0).unwrap();
    assert_eq!(init.read(first, 20).as_deref(), Ok(&b"onetwothree"[..]));
    assert_eq!(init.read(second, 20), Err(Error::NotAllowed));
}

#[test]
fn errors_count_in_the_order_of_the_page() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 100);
    let ask = |path| server.client(20).ask(Request::LookUp { path });
    assert_eq!(ask(0), Err(Error::NotAllowed.into()));
    // A buffer, but no admission.
    let program = Program::new(&root, &server, 20);
    assert_eq!(program.look_up(""), Err(wrong(Argument::Word1)));
    assert_eq!(program.look_up("a\0"), Err(wrong(Argument::Word1)));
    assert_eq!(
        program.look_up(&"a/".repeat(513)),
        Err(wrong(Argument::Word1))
    );
    assert_eq!(program.look_up("a"), Err(Error::NotAllowed));
    assert_eq!(program.list("a", ".."), Err(wrong(Argument::Word2)));
    assert_eq!(program.list("", ".."), Err(wrong(Argument::Word1)));
    assert_eq!(program.folder(), Err(Error::NotAllowed));

    let init = Program::new(&root, &server, 1);
    init.let_into(20, "/", "/", Rights::Read).unwrap();
    let (stream, _) = init.open("/home/file", 10).unwrap();
    for (path, how, error) in [
        ("x/", 10, NOT_A_FOLDER),
        ("home", 10, IS_A_FOLDER),
        ("home/file/", 1, NOT_A_FOLDER),
        ("x", 2, Error::NotFound),
        ("home/file", 42, Error::AlreadyExists),
        ("home/file", 2, Error::NotAllowed),
    ] {
        assert_eq!(program.open(path, how), Err(error), "{path} {how}");
    }
    // Reading needs no right to change anything.
    assert!(program.open("home/file", 1).is_ok());
    assert_eq!(program.write(stream, b"x"), Err(Error::NotFound));
    let read = |stream, most| program.ask(streams::Request::Read { stream, most });
    assert_eq!(read(stream, 0), Err(wrong(Argument::Word2)));
    assert_eq!(read(stream, 262_145), Err(wrong(Argument::Word2)));

    init.make_folder("/other").unwrap();
    for (old, new, error) in [
        ("/x", "/y/z", Error::NotFound),
        ("/home", "/x", Error::NotAllowed),
        ("/", "/x", Error::NotAllowed),
        ("/bin", "/bin/x/y", Error::NotFound),
        ("/bin", "/bin/x", wrong(Argument::Word2)),
        ("/home/file", "/bin", Error::NotAllowed),
        ("/bin", "/home/file", Error::NotAllowed),
        ("/bin", "/x/y", Error::NotFound),
        ("/home/file", "/other", IS_A_FOLDER),
        ("/other", "/home/file", NOT_A_FOLDER),
        ("/home/file", "/home/x/", NOT_A_FOLDER),
        ("/other", "/home", NOT_EMPTY),
        ("/bin", "/home", Error::NotAllowed),
    ] {
        assert_eq!(init.rename(old, new), Err(error), "{old} {new}");
    }
    assert_eq!(init.remove("/home", EntryKind::File), Err(IS_A_FOLDER));
    assert_eq!(
        init.remove("/home/file/", EntryKind::File),
        Err(NOT_A_FOLDER)
    );
    assert_eq!(init.remove("/x", EntryKind::File), Err(Error::NotFound));
    assert_eq!(
        init.remove("/home", EntryKind::Folder),
        Err(Error::NotAllowed)
    );
}

#[test]
fn nobody_passes_on_more_than_they_have() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 100);
    let init = Program::new(&root, &server, 1);
    init.make_folder("/home/work").unwrap();
    init.make_folder("/home/work/a").unwrap();
    init.let_into(20, "/home/work", "/home/work/a", Rights::Read)
        .unwrap();
    let program = Program::new(&root, &server, 20);
    assert_eq!(program.folder().as_deref(), Ok("/a"));
    assert_eq!(
        program.let_into(20, "x", "x", Rights::Read),
        Err(wrong(Argument::Word1))
    );
    assert_eq!(
        program.let_into(21, "/a", "/x", Rights::ReadWrite),
        Err(Error::NotFound)
    );
    assert_eq!(
        program.let_into(21, "/a", "/", Rights::ReadWrite),
        Err(wrong(Argument::Word3))
    );
    assert_eq!(
        program.let_into(21, "/a", "/a", Rights::ReadWrite),
        Err(Error::NotAllowed)
    );
    program.let_into(21, "..", "/a", Rights::Read).unwrap();

    // Only the creator counts, and that is `init` until the test says otherwise.
    let first = Program::new(&root, &server, 21);
    assert_eq!(first.look_up("/"), Err(Error::NotAllowed));
    program.let_into(22, "..", "/a", Rights::Read).unwrap();
    let [child, parent] = [22, 20].map(|number| ProgramNumber::new(number).unwrap());
    root.server().set_creator(child, parent);
    let second = Program::new(&root, &server, 22);
    assert_eq!(second.look_up("/"), init.look_up("/home/work"));
    assert_eq!(second.make_folder("x"), Err(Error::NotAllowed));

    // The folders are text.
    init.rename("/home/work", "/home/old").unwrap();
    assert_eq!(second.look_up("/"), Err(Error::NotFound));
    init.make_folder("/home/work").unwrap();
    assert_eq!(second.look_up("/"), init.look_up("/home/work"));
    assert_eq!(second.look_up("."), Err(Error::NotFound));
    let path = second.put("/");
    second.ask(Request::SetFolder { path }).unwrap();
    assert_eq!(second.folder().as_deref(), Ok("/"));
}

#[test]
fn nothing_gets_into_the_programs_by_renaming() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 100);
    let init = Program::new(&root, &server, 1);
    init.let_into(20, "/", "/home", Rights::ReadWrite).unwrap();
    let program = Program::new(&root, &server, 20);
    let (stream, _) = init.open("/bin/ls", 10).unwrap();
    init.close(stream).unwrap();
    program.open("a", 10).unwrap();
    for (old, new) in [
        ("a", "/bin/a"),
        ("a", "/bin/ls"),
        ("/bin/ls", "b"),
        ("/bin", "b"),
    ] {
        let result = program.rename(old, new);
        assert_eq!(result, Err(Error::NotAllowed), "{old} {new}");
    }
    assert_eq!(program.open("/bin/ls", 2), Err(Error::NotAllowed));
    assert_eq!(init.rename("/home/a", "/bin/ls"), Err(Error::NotAllowed));

    // A missing folder counts before a file.
    let file = init.let_into(21, "/bin/ls", "/x", Rights::Read);
    assert_eq!(file, Err(Error::NotFound));
    let file = init.let_into(21, "/bin/ls", "/bin", Rights::Read);
    assert_eq!(file, Err(NOT_A_FOLDER));
}

#[test]
fn a_long_folder_comes_in_pieces() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 4000);
    let init = Program::new(&root, &server, 1);
    let names: Vec<String> = (0..2_000).map(|number| format!("{number:0200}")).collect();
    for name in &names {
        let (stream, _) = init.open(&["/home/", name].concat(), 10).unwrap();
        init.close(stream).unwrap();
    }
    let (mut all, bytes, more) = init.list("/home", "").unwrap();
    // As many entries of 218 bytes as fit into 262,144.
    assert_eq!((all.len(), bytes, more), (1_202, 1_202 * 218, true));
    let (rest, _, more) = init.list("/home", &all[1_201]).unwrap();
    all.extend(rest);
    assert_eq!((all, more), (names, false));
    let last = init.list("/home", "1").unwrap();
    assert_eq!(last, (vec![], 0, false));
}

#[test]
fn a_program_can_open_64_files() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 100);
    let init = Program::new(&root, &server, 1);
    init.let_into(20, "/", "/", Rights::ReadWrite).unwrap();
    let program = Program::new(&root, &server, 20);
    let mut streams: Vec<u64> = (0..64).map(|_| program.open("/a", 10).unwrap().0).collect();
    // It counts before the room, and nothing has been made.
    assert_eq!(program.open("/b", 10), Err(Error::LimitReached));
    assert_eq!(program.look_up("/b"), Err(Error::NotFound));
    program.close(streams.pop().unwrap()).unwrap();
    assert!(program.open("/b", 10).is_ok());
    root.end(20);
    server.signal(1);
    assert!(server.server().opened.stream(streams[0]).is_err());
}

#[test]
fn a_path_that_is_too_long_counts_after_a_missing_folder() {
    let (root, clock) = (StandIn::root(), Paper::default());
    let server = start(&root, &clock, 100);
    let init = Program::new(&root, &server, 1);
    let name = "n".repeat(250);
    for _ in 0..16 {
        init.make_folder(&name).unwrap();
        let path = init.put(&name);
        init.ask(Request::SetFolder { path }).unwrap();
    }
    assert_eq!(init.folder().map(|path| path.len()), Ok(16 * 251));
    assert_eq!(init.make_folder(&name), Err(PATH_TOO_LONG));
    let missing = [&name, "/x"].concat();
    assert_eq!(init.make_folder(&missing), Err(Error::NotFound));
    assert_eq!(init.make_folder(&"x".repeat(79)), Ok(()));
}

/// Paths that lead to few places, so that requests often meet.
const PATHS: [&str; 16] = [
    "/", "a", "b/", "a/b", "../a", "/bin", "/home/a", "b/../b", "a//./b/", ".", "/a", "a/b/a",
    "/tmp", "/tmp/a", "/usr", "/usr/a",
];

proptest! {
    /// No message ends the server, whatever its words are, and the count of the Pages is right
    /// once everybody has ended.
    #[test]
    fn strange_messages_do_no_harm(
        steps in prop::collection::vec(
            (
                0..4_usize,
                prop_oneof![0x5_0010..0x5_001a_u64, 0x6_0010..0x6_0025_u64],
                (0..16_usize, 0..16_usize),
                (0..4_u64, prop_oneof![0..64_u64, any::<u64>()]),
            ),
            1..80,
        ),
    ) {
        let (root, clock) = (StandIn::root(), Paper::default());
        let server = start(&root, &clock, 30);
        let init = Program::new(&root, &server, 1);
        for number in [20, 21, 22] {
            init.let_into(number, "/", "/home", Rights::ReadWrite).unwrap();
        }
        let programs = [
            init,
            Program::new(&root, &server, 20),
            Program::new(&root, &server, 21),
            Program::new(&root, &server, 22),
        ];
        for (program, label, (first, second), (kind, number)) in steps {
            let program = &programs[program];
            let (old, new) = program.put_both(PATHS[first], PATHS[second]);
            let words = match label {
                0x6_0010 | 0x6_0013 => [old, number, 0, 0],
                0x6_0011 | 0x6_0014 | 0x6_0021 | 0x6_0023 => [old, new, 0, 0],
                0x6_0016 | 0x6_001e => [kind + 1, number, 0, 0],
                0x6_001b => [kind + 1, number, new % 3, 0],
                0x6_001c | 0x6_001d => [kind + 1, new, number, 0],
                0x6_001f => [old, 0, kind % 2, 0],
                0x6_0020 => [old, 0, number, (kind % 2) << 32],
                0x6_0017 => [20 + kind, old, new, 3],
                0x6_0019 | 0x6_001a => [0; 4],
                0x6_0010..0x7_0000 => [old, 0, 0, 0],
                0x5_0012 | 0x5_0015 => [kind + 1, 0, 0, 0],
                0x5_0019 => [0; 4],
                0x5_0013 => [kind + 1, 20 + number % 3, 0, 0],
                0x5_0014 => [20 + kind, 0, 0, 0],
                _ => [kind + 1, number, 0, 0],
            };
            let message = Message { label, words, capability: None };
            prop_assert!(server.message(program.number, message).is_some());
        }
        // The end of `init` would end the server too.
        for number in [20, 21, 22] {
            root.end(number);
        }
        server.signal(1);
        for stream in 1..100 {
            let _ = programs[0].close(stream);
        }
        let mut server = server.server();
        // Only what lies in the tree counts now, each thing at its own place.
        let store = &mut server.opened.store;
        let mut nodes = vec![store.top().unwrap()];
        let mut pages = [0; 4];
        while let Some(node) = nodes.pop() {
            let place = store.part_of(node.number);
            pages[place.number() as usize - 1] += match node.thing {
                Thing::Folder | Thing::Link => 1,
                Thing::File => 1 + node.size.div_ceil(4096),
            };
            if node.thing == Thing::Folder {
                store.list(node.number, "", |_, node| {
                    nodes.push(node);
                    true
                }).unwrap();
            }
        }
        let [main, bin, usr, tmp] = pages;
        prop_assert_eq!(store.space().unwrap().free, 30 - main);
        // `init` can have removed these two, and their top folders count all the same.
        prop_assert_eq!(store.space_of(Place::Bin).unwrap().pages, bin.max(1));
        prop_assert_eq!(store.space_of(Place::Usr).unwrap().pages, usr.max(1));
        let space = store.space_of(Place::Tmp).unwrap();
        prop_assert_eq!((space.pages, space.free), (4_096, 4_096 - tmp));
    }
}
