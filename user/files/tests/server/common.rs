//! The server with its stand-ins, and programs that send it requests.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::Cell;
use std::rc::Rc;

use files::{Clock, FileServer};
use protocol::files::Moment;
use protocol::{Argument, Error, Message, ProgramNumber};
use runtime::root::{Mapping, Root};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};

use crate::place::{self, Files};

/// The number of the server as a program.
pub const SERVER: u64 = 7;

/// The time at the start of every test.
pub const START: u64 = 1_000;

/// The size of a Page in bytes.
pub const PAGE: u64 = 4_096;

/// The size of the buffer in bytes.
pub const BUFFER_SIZE: usize = 64 * 4_096;

// The labels of the requests, as the pages list them.
pub const OPEN: u64 = 0x6_0010;
pub const LIST: u64 = 0x6_0011;
pub const MAKE_FOLDER: u64 = 0x6_0012;
pub const REMOVE: u64 = 0x6_0013;
pub const RENAME: u64 = 0x6_0014;
pub const LOOK_UP: u64 = 0x6_0015;
pub const MOVE_TO: u64 = 0x6_0016;
pub const ADMIT_TO: u64 = 0x6_0017;
pub const SET_FOLDER: u64 = 0x6_0018;
pub const FOLDER: u64 = 0x6_0019;
pub const SPACE: u64 = 0x6_001a;
pub const SEEK: u64 = 0x6_001b;
pub const READ_AT: u64 = 0x6_001c;
pub const WRITE_AT: u64 = 0x6_001d;
pub const SET_SIZE: u64 = 0x6_001e;
pub const LOOK_AT: u64 = 0x6_001f;
pub const SET_TIME: u64 = 0x6_0020;
pub const MAKE_LINK: u64 = 0x6_0021;
pub const READ_LINK: u64 = 0x6_0022;
pub const ENTRIES: u64 = 0x6_0023;
pub const SPACE_AT: u64 = 0x6_0024;
pub const READ: u64 = 0x5_0010;
pub const WRITE: u64 = 0x5_0011;
pub const CLOSE: u64 = 0x5_0012;
pub const ADMIT: u64 = 0x5_0013;
pub const TAKE_BACK: u64 = 0x5_0014;
pub const KIND: u64 = 0x5_0015;
pub const READ_NOW: u64 = 0x5_0016;
pub const WRITE_NOW: u64 = 0x5_0017;
pub const READY: u64 = 0x5_0018;
pub const LISTEN: u64 = 0x5_0019;

// The bits of `how`.
pub const FOR_READING: u64 = 1;
pub const FOR_WRITING: u64 = 2;
pub const AT_THE_END: u64 = 4;
pub const MAKE: u64 = 8;
pub const EMPTY: u64 = 16;
pub const MUST_BE_NEW: u64 = 32;
pub const DO_NOT_FOLLOW: u64 = 64;

/// The number of a file, in `remove`, `look_up` and `list`.
pub const FILE: u64 = 1;
/// The number of a folder there.
pub const FOLDER_KIND: u64 = 2;
/// The number of a link in `look_at` and `entries`.
pub const LINK: u64 = 3;

// The places in `look_at` and `space_at`.
pub const MAIN: u64 = 1;
pub const BIN: u64 = 2;
pub const USR: u64 = 3;
pub const TMP: u64 = 4;

/// In word 4 of `set_time`: the link itself.
pub const THE_LINK_ITSELF: u64 = 1 << 32;

// Word 3 of `seek`.
pub const FROM_START: u64 = 0;
pub const FROM_POSITION: u64 = 1;
pub const FROM_END: u64 = 2;

/// Only reading, in `admit_to`.
pub const READ_ONLY: u64 = 1;
/// Reading and writing.
pub const READ_WRITE: u64 = 3;

/// Returns `InvalidArgument` with this number in word 1.
pub fn wrong(word: u64) -> Error {
    Error::InvalidArgument(Argument::from_number(word).unwrap())
}

/// A clock that shows what the test has set: seconds, and billionths of a second.
#[derive(Clone, Debug)]
pub struct TestClock(Rc<Cell<(u64, u32)>>);

impl TestClock {
    pub fn new(seconds: u64) -> Self {
        Self(Rc::new(Cell::new((seconds, 0))))
    }

    /// Sets the time.
    pub fn set(&self, seconds: u64) {
        self.0.set((seconds, 0));
    }

    /// Sets the time, with billionths of a second.
    pub fn set_exactly(&self, seconds: u64, billionths: u32) {
        self.0.set((seconds, billionths));
    }
}

impl Clock for TestClock {
    fn seconds(&mut self) -> u64 {
        self.0.get().0
    }

    fn now(&mut self) -> Moment {
        let (seconds, billionths) = self.0.get();
        Moment::new(seconds, billionths).unwrap()
    }
}

/// The server in its loop.
type Server<'a> = StandIn<FileServer<TestClock, Client<'a, RootStandIn>, Files>>;

/// The server, the root program and the clock.
pub struct World<'a> {
    pub root: &'a StandIn<RootStandIn>,
    pub server: Server<'a>,
    pub clock: TestClock,
}

impl<'a> World<'a> {
    /// Starts the server with so many Pages for files.
    pub fn new(root: &'a StandIn<RootStandIn>, limit: u64) -> Self {
        Self::with(root, limit, place::files(limit))
    }

    /// Starts the server with these files on a disk, if any.
    pub fn with(root: &'a StandIn<RootStandIn>, limit: u64, disk: Option<Files>) -> Self {
        Self::with_tmp(root, limit, None, disk)
    }

    /// Does the same, with so many Pages for `/tmp`, or with as many as are built in.
    pub fn with_tmp(
        root: &'a StandIn<RootStandIn>,
        limit: u64,
        tmp: Option<u64>,
        disk: Option<Files>,
    ) -> Self {
        let clock = TestClock::new(START);
        let calls = Root::with_calls(root.client(SERVER));
        let server = FileServer::with_disk(calls, root.notification(), clock.clone(), limit, disk);
        let mut server = server.unwrap();
        if let Some(tmp) = tmp {
            server = server.with_tmp(tmp);
        }
        Self {
            root,
            server: StandIn::new(server),
            clock,
        }
    }

    /// Returns a program that has no buffer yet. It must not have ended.
    pub fn new_program(&self, number: u64, creator: u64) -> Program<'_, 'a> {
        if number != 1 {
            let [program, creator] = [number, creator].map(|n| ProgramNumber::new(n).unwrap());
            self.root.server().set_creator(program, creator);
        }
        Program {
            world: self,
            number,
            buffer: None,
        }
    }

    /// Returns a program that has its buffer. Nobody has admitted it.
    pub fn program(&self, number: u64, creator: u64) -> Program<'_, 'a> {
        let mut program = self.new_program(number, creator);
        program.open_buffer();
        program
    }

    /// Returns `init`, with its buffer.
    pub fn init(&self) -> Program<'_, 'a> {
        self.program(1, 1)
    }

    /// Returns a program that `by` has created and admitted, with its buffer.
    pub fn child(
        &self,
        number: u64,
        by: &Program<'_, 'a>,
        (top, current): (&str, &str),
        rights: u64,
    ) -> Program<'_, 'a> {
        let mut program = self.new_program(number, by.number);
        assert_eq!(by.let_into(number, top, current, rights), Ok(()));
        program.open_buffer();
        program
    }

    /// Ends a program, and lets the server hear of it.
    pub fn end(&self, number: u64) {
        self.root.end(number);
        self.server.signal(1);
    }
}

/// An entry of a folder, as `list` returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub size: u64,
    pub time: u64,
    pub kind: u64,
    pub name: Vec<u8>,
}

/// Splits what `list` has put into the buffer, by the table on the page.
pub fn items(mut bytes: &[u8]) -> Vec<Item> {
    let mut items = Vec::new();
    while !bytes.is_empty() {
        let length = usize::from(bytes[17]);
        items.push(Item {
            size: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            time: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            kind: u64::from(bytes[16]),
            name: bytes[18..18 + length].to_vec(),
        });
        bytes = &bytes[18 + length..];
    }
    items
}

/// An entry of a folder, as `entries` returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub size: u64,
    /// Seconds, and billionths of a second.
    pub time: (u64, u32),
    pub number: u64,
    pub kind: u64,
    pub name: Vec<u8>,
}

/// Splits what `entries` has put into the buffer, by the table on the page.
pub fn members(mut bytes: &[u8]) -> Vec<Member> {
    let mut members = Vec::new();
    while !bytes.is_empty() {
        let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let length = usize::from(bytes[29]);
        assert_eq!(bytes[30..32], [0; 2]);
        let member = Member {
            size: word(0),
            time: (
                word(8),
                u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            ),
            number: word(16),
            kind: u64::from(bytes[28]),
            name: bytes[32..32 + length].to_vec(),
        };
        // "The number, never 0."
        assert_ne!(member.number, 0);
        assert!([FILE, FOLDER_KIND, LINK].contains(&member.kind));
        assert!(member.kind != FOLDER_KIND || member.size == 0);
        assert!(member.time.1 < 1_000_000_000);
        members.push(member);
        bytes = &bytes[32 + length..];
    }
    members
}

/// The 48 bytes of `look_at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub size: u64,
    /// Seconds, and billionths of a second.
    pub time: (u64, u32),
    pub number: u64,
    pub kind: u64,
    pub place: u64,
    pub may_change: bool,
}

impl Look {
    /// Reads them by the table on the page.
    pub fn new(bytes: &[u8]) -> Self {
        assert_eq!(bytes.len(), 48);
        let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let half = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!(word(40), 0);
        assert!(half(36) <= 1);
        assert!(half(24) < 1_000_000_000);
        let look = Self {
            size: word(0),
            time: (word(8), half(24)),
            number: word(16),
            kind: half(28).into(),
            place: half(32).into(),
            may_change: half(36) == 1,
        };
        assert_ne!(look.number, 0);
        assert!([FILE, FOLDER_KIND, LINK].contains(&look.kind));
        assert!(look.kind != FOLDER_KIND || look.size == 0);
        look
    }
}

/// A program that uses the server.
pub struct Program<'w, 'a> {
    world: &'w World<'a>,
    pub number: u64,
    /// What it has mapped.
    buffer: Option<Mapping>,
}

impl Program<'_, '_> {
    /// Asks for the buffer and maps it.
    pub fn open_buffer(&mut self) {
        let [share, pages, ..] = self.ask(0x6_0001, &[]).unwrap();
        assert!([4, 16, 64].contains(&pages), "{pages}");
        self.map(share);
    }

    /// Maps the buffer with this number.
    pub fn map(&mut self, share: u64) {
        let root = Root::with_calls(self.world.root.client(self.number));
        self.buffer = Some(root.map_shared(share, None).unwrap());
    }

    /// Sends a request with these words, and zeros behind them. Returns all four words of the
    /// answer.
    pub fn ask(&self, label: u64, words: &[u64]) -> Result<[u64; 4], Error> {
        let mut all = [0; 4];
        all[..words.len()].copy_from_slice(words);
        let message = Message {
            label,
            words: all,
            capability: None,
        };
        let answer = self.world.server.message(self.number, message);
        assert!(answer.is_some(), "no operation of the server waits");
        let answer = answer.unwrap();
        assert_eq!(answer.capability, None);
        if answer.label == 0 {
            Ok(answer.words)
        } else {
            // `None` if the words are not those of the error.
            Err(Error::decode(&answer).unwrap())
        }
    }

    /// Sends a request whose answer has no results.
    pub fn tell(&self, label: u64, words: &[u64]) -> Result<(), Error> {
        self.ask(label, words)
            .map(|words| assert_eq!(words, [0; 4]))
    }

    /// Writes to the start of the buffer. Returns how many bytes that are. Without a buffer, it
    /// only counts.
    pub fn put(&self, bytes: &[u8]) -> u64 {
        if let Some(buffer) = &self.buffer {
            buffer.write(0, bytes).unwrap();
        }
        bytes.len() as u64
    }

    /// Writes two paths, one behind the other, and returns their lengths.
    pub fn put_both(&self, first: &[u8], second: &[u8]) -> [u64; 2] {
        self.put(&[first, second].concat());
        [first, second].map(|path| path.len() as u64)
    }

    /// Copies the first bytes out of the buffer.
    pub fn get(&self, count: u64) -> Vec<u8> {
        let mut bytes = vec![0; usize::try_from(count).unwrap()];
        self.buffer.as_ref().unwrap().read(0, &mut bytes).unwrap();
        bytes
    }

    /// Returns the number of the stream and the size of the file.
    pub fn open(&self, path: &str, how: u64) -> Result<(u64, u64), Error> {
        let [stream, size, a, b] = self.ask(OPEN, &[self.put(path.as_bytes()), how])?;
        assert_eq!([a, b], [0; 2]);
        Ok((stream, size))
    }

    /// Makes a file with these contents, or replaces those it has.
    pub fn fill(&self, path: &str, bytes: &[u8]) {
        let (stream, size) = self.open(path, FOR_WRITING | MAKE | EMPTY).unwrap();
        assert_eq!(size, 0);
        self.write_all(stream, bytes).unwrap();
        self.close(stream).unwrap();
    }

    /// Returns everything that is in a file.
    pub fn contents(&self, path: &str) -> Vec<u8> {
        let (stream, size) = self.open(path, FOR_READING).unwrap();
        let bytes = self.read_all(stream);
        assert_eq!(bytes.len() as u64, size);
        self.close(stream).unwrap();
        bytes
    }

    /// Returns what one request returns: the entries, and whether more follow.
    pub fn list_once(&self, path: &str, after: &str) -> Result<(Vec<Item>, bool), Error> {
        let lengths = self.put_both(path.as_bytes(), after.as_bytes());
        let [bytes, more, a, b] = self.ask(LIST, &lengths)?;
        assert_eq!([a, b], [0; 2]);
        assert!(more <= 1);
        Ok((items(&self.get(bytes)), more == 1))
    }

    /// Returns the names in a folder.
    pub fn names(&self, path: &str) -> Result<Vec<String>, Error> {
        let mut names: Vec<String> = Vec::new();
        loop {
            let after = names.last().cloned().unwrap_or_default();
            let (items, more) = self.list_once(path, &after)?;
            assert!(!more || !items.is_empty());
            let new = items.into_iter().map(|item| String::from_utf8(item.name));
            names.extend(new.map(Result::unwrap));
            if !more {
                return Ok(names);
            }
        }
    }

    pub fn make_folder(&self, path: &str) -> Result<(), Error> {
        self.tell(MAKE_FOLDER, &[self.put(path.as_bytes())])
    }

    pub fn remove(&self, path: &str, kind: u64) -> Result<(), Error> {
        self.tell(REMOVE, &[self.put(path.as_bytes()), kind])
    }

    pub fn rename(&self, old: &str, new: &str) -> Result<(), Error> {
        self.tell(RENAME, &self.put_both(old.as_bytes(), new.as_bytes()))
    }

    /// Returns kind, size, time and number.
    pub fn look_up(&self, path: &str) -> Result<[u64; 4], Error> {
        let answer = self.ask(LOOK_UP, &[self.put(path.as_bytes())]);
        if let Ok([kind, size, _, number]) = answer {
            assert!(kind == FILE || (kind == FOLDER_KIND && size == 0));
            assert_ne!(number, 0);
        }
        answer
    }

    /// Returns the number of a file or folder that exists.
    pub fn number_of(&self, path: &str) -> u64 {
        self.look_up(path).unwrap()[3]
    }

    /// Returns the time of a file or folder that exists.
    pub fn time_of(&self, path: &str) -> u64 {
        self.look_up(path).unwrap()[2]
    }

    /// Returns the size of the file.
    pub fn move_to(&self, stream: u64, position: u64) -> Result<u64, Error> {
        let [size, rest @ ..] = self.ask(MOVE_TO, &[stream, position])?;
        assert_eq!(rest, [0; 3]);
        Ok(size)
    }

    pub fn let_into(
        &self,
        program: u64,
        top: &str,
        current: &str,
        rights: u64,
    ) -> Result<(), Error> {
        let [top, current] = self.put_both(top.as_bytes(), current.as_bytes());
        self.tell(ADMIT_TO, &[program, top, current, rights])
    }

    pub fn set_folder(&self, path: &str) -> Result<(), Error> {
        self.tell(SET_FOLDER, &[self.put(path.as_bytes())])
    }

    pub fn folder(&self) -> Result<String, Error> {
        let [length, rest @ ..] = self.ask(FOLDER, &[])?;
        assert_eq!(rest, [0; 3]);
        Ok(String::from_utf8(self.get(length)).unwrap())
    }

    /// Returns how many Pages are free, after a look at the first number.
    pub fn free(&self, limit: u64) -> u64 {
        let [pages, free, rest @ ..] = self.ask(SPACE, &[]).unwrap();
        assert_eq!((pages, rest), (place::pages(limit), [0; 2]));
        assert!(free <= pages);
        free
    }

    /// Checks how many Pages are free. On a disk, the page does not say how many blocks something
    /// needs, so this only checks the first number there.
    #[track_caller]
    pub fn expect_free(&self, limit: u64, expected: u64) {
        let free = self.free(limit);
        assert!(
            place::ON_DISK || free == expected,
            "{free}, and not {expected}"
        );
    }

    /// Returns the next bytes, at most `most`. There can be fewer.
    pub fn read(&self, stream: u64, most: u64) -> Result<Vec<u8>, Error> {
        let [count, rest @ ..] = self.ask(READ, &[stream, most])?;
        assert_eq!(rest, [0; 3]);
        assert!(count <= most);
        Ok(self.get(count))
    }

    /// Returns how many bytes fit into its buffer.
    pub fn room(&self) -> usize {
        self.buffer.as_ref().map_or(0, Mapping::size)
    }

    /// Reads to the end.
    pub fn read_all(&self, stream: u64) -> Vec<u8> {
        let mut all = Vec::new();
        loop {
            match self.read(stream, self.room() as u64).unwrap() {
                part if part.is_empty() => return all,
                part => all.extend(part),
            }
        }
    }

    /// Returns how many bytes the server has taken. There can be fewer than all.
    pub fn write(&self, stream: u64, bytes: &[u8]) -> Result<u64, Error> {
        let count = self.put(bytes);
        let [taken, rest @ ..] = self.ask(WRITE, &[stream, count])?;
        assert_eq!(rest, [0; 3]);
        assert!((1..=count).contains(&taken));
        Ok(taken)
    }

    /// Writes until everything is written or a request fails. Returns how many bytes the server
    /// has taken before that, and the error.
    pub fn write_all(&self, stream: u64, bytes: &[u8]) -> Result<(), (u64, Error)> {
        let mut done = 0;
        while done < bytes.len() {
            let end = bytes.len().min(done + self.room());
            match self.write(stream, &bytes[done..end]) {
                Ok(count) => done += usize::try_from(count).unwrap(),
                Err(error) => return Err((done as u64, error)),
            }
        }
        Ok(())
    }

    pub fn close(&self, stream: u64) -> Result<(), Error> {
        self.tell(CLOSE, &[stream])
    }

    /// Admits a program to a stream.
    pub fn let_in(&self, stream: u64, program: u64) -> Result<(), Error> {
        self.tell(ADMIT, &[stream, program])
    }

    pub fn take_back(&self, program: u64) -> Result<(), Error> {
        self.tell(TAKE_BACK, &[program])
    }

    /// Returns the direction and the number of the file.
    pub fn kind(&self, stream: u64) -> Result<(u64, u64), Error> {
        let [kind, direction, number, rest] = self.ask(KIND, &[stream])?;
        assert_eq!((kind, rest), (1, 0));
        Ok((direction, number))
    }

    /// Returns the new position and the size of the file.
    pub fn seek(&self, stream: u64, by: i64, from: u64) -> Result<(u64, u64), Error> {
        let words = [stream, by.cast_unsigned(), from];
        let [position, size, rest @ ..] = self.ask(SEEK, &words)?;
        assert_eq!(rest, [0; 2]);
        Ok((position, size))
    }

    /// Returns the position of a stream.
    pub fn position(&self, stream: u64) -> u64 {
        self.seek(stream, 0, FROM_POSITION).unwrap().0
    }

    /// Returns the bytes from this place on, at most `most`. There can be fewer.
    pub fn read_at(&self, stream: u64, most: u64, place: u64) -> Result<Vec<u8>, Error> {
        let [count, rest @ ..] = self.ask(READ_AT, &[stream, most, place])?;
        assert_eq!(rest, [0; 3]);
        assert!(count <= most);
        Ok(self.get(count))
    }

    /// Returns how many bytes the server has taken. There can be fewer than all.
    pub fn write_at(&self, stream: u64, bytes: &[u8], place: u64) -> Result<u64, Error> {
        let count = self.put(bytes);
        let [taken, rest @ ..] = self.ask(WRITE_AT, &[stream, count, place])?;
        assert_eq!(rest, [0; 3]);
        assert!((1..=count).contains(&taken));
        Ok(taken)
    }

    pub fn set_size(&self, stream: u64, size: u64) -> Result<(), Error> {
        self.tell(SET_SIZE, &[stream, size])
    }

    /// Asks with `look_at` for what is at a path, or for a link itself.
    pub fn look_at(&self, path: &str, itself: bool) -> Result<Look, Error> {
        let words = [self.put(path.as_bytes()), 0, u64::from(itself)];
        let [bytes, rest @ ..] = self.ask(LOOK_AT, &words)?;
        assert_eq!((bytes, rest), (48, [0; 3]));
        Ok(Look::new(&self.get(48)))
    }

    /// Asks with `look_at` for what is behind a stream.
    pub fn look_at_stream(&self, stream: u64) -> Result<Look, Error> {
        let [bytes, rest @ ..] = self.ask(LOOK_AT, &[0, stream])?;
        assert_eq!((bytes, rest), (48, [0; 3]));
        Ok(Look::new(&self.get(48)))
    }

    /// Sets the time of what is at a path, and follows a link at its end.
    pub fn set_time(&self, path: &str, seconds: u64, billionths: u32) -> Result<(), Error> {
        let words = [self.put(path.as_bytes()), 0, seconds, billionths.into()];
        self.tell(SET_TIME, &words)
    }

    /// Sets the time of a link itself, or of anything else.
    pub fn set_time_itself(&self, path: &str, seconds: u64, billionths: u32) -> Result<(), Error> {
        let billionths = u64::from(billionths) | THE_LINK_ITSELF;
        let words = [self.put(path.as_bytes()), 0, seconds, billionths];
        self.tell(SET_TIME, &words)
    }

    pub fn set_time_of_stream(&self, stream: u64, time: (u64, u32)) -> Result<(), Error> {
        self.tell(SET_TIME, &[0, stream, time.0, time.1.into()])
    }

    pub fn make_link(&self, target: &str, path: &str) -> Result<(), Error> {
        let words = self.put_both(target.as_bytes(), path.as_bytes());
        self.tell(MAKE_LINK, &words)
    }

    /// Returns the target of a link.
    pub fn read_link(&self, path: &str) -> Result<Vec<u8>, Error> {
        let [length, rest @ ..] = self.ask(READ_LINK, &[self.put(path.as_bytes())])?;
        assert_eq!(rest, [0; 3]);
        // "`read_link` returns the first 1,024 bytes."
        assert!((1..=1_024).contains(&length));
        Ok(self.get(length))
    }

    /// Returns what one request returns: the entries, and whether more follow.
    pub fn entries_once(&self, path: &str, after: &str) -> Result<(Vec<Member>, bool), Error> {
        let lengths = self.put_both(path.as_bytes(), after.as_bytes());
        let [bytes, more, a, b] = self.ask(ENTRIES, &lengths)?;
        assert_eq!([a, b], [0; 2]);
        assert!(more <= 1);
        Ok((members(&self.get(bytes)), more == 1))
    }

    /// Returns all entries of a folder, with as many requests as that needs.
    pub fn entries(&self, path: &str) -> Result<Vec<Member>, Error> {
        let mut all: Vec<Member> = Vec::new();
        loop {
            let after = all.last().map_or(&[][..], |last| &last.name);
            let after = String::from_utf8(after.to_vec()).unwrap();
            let (new, more) = self.entries_once(path, &after)?;
            // "Only whole ones are returned, and at least one if there is one."
            assert!(!more || !new.is_empty());
            all.extend(new);
            if !more {
                assert!(all.is_sorted_by(|a, b| a.name < b.name));
                return Ok(all);
            }
        }
    }

    /// Returns how many Pages a place has, how many of them are free, and the place.
    pub fn space_at(&self, path: &str) -> Result<[u64; 3], Error> {
        let [pages, free, place, rest] = self.ask(SPACE_AT, &[self.put(path.as_bytes())])?;
        assert_eq!(rest, 0);
        assert!(free <= pages);
        assert!((MAIN..=5).contains(&place));
        Ok([pages, free, place])
    }

    /// Returns whether the program uses the stream.
    pub fn uses(&self, stream: u64) -> bool {
        match self.kind(stream) {
            Ok(_) => true,
            Err(error) => {
                assert_eq!(error, Error::NotFound);
                false
            }
        }
    }
}
