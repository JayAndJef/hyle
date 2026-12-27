//! The file server in its real loop, and programs that ask it with the numbers of the pages.

use std::cell::Cell;
use std::rc::Rc;

use abi::SlotName;
use files::{Clock, FileServer, REPLIES};
use protocol::{Argument, Error, Failure, Message, Name, ProgramNumber, TypedAnswer, TypedRequest};
use runtime::root::Mapping;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, Pending, StandIn};

use crate::paper::Paper;
use crate::tree::Tree;

/// The numbers of the servers as programs.
const SERVER: u64 = 7;
pub const STICK: u64 = 8;

/// The size of the buffer in bytes.
pub const BUFFER: usize = 262_144;

// The labels, as the pages list them.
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
pub const KIND: u64 = 0x5_0015;
pub const READ_NOW: u64 = 0x5_0016;
pub const WRITE_NOW: u64 = 0x5_0017;
pub const READY: u64 = 0x5_0018;

/// A request as numbers.
#[derive(Clone, Copy, Debug)]
pub struct Raw(u64, [u64; 4]);

/// The words of an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Words([u64; 4]);

impl TypedRequest for Raw {
    type Answer = Words;

    fn encode(&self) -> Message {
        Message {
            label: self.0,
            words: self.1,
            capability: None,
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        Ok(Self(message.label, message.words))
    }
}

impl TypedAnswer for Words {
    type Request = Raw;

    fn encode(&self) -> Message {
        Raw(0, self.0).encode()
    }

    fn decode(_: &Raw, message: &Message) -> Result<Self, Failure> {
        if message.label == 0 {
            Ok(Self(message.words))
        } else {
            Err(Error::decode(message).map_or(Failure::Malformed, Failure::Error))
        }
    }
}

/// Seconds since 1970 that the test sets.
#[derive(Clone, Debug)]
pub struct TestClock(Rc<Cell<u64>>);

impl Clock for TestClock {
    fn seconds(&mut self) -> u64 {
        self.0.get()
    }
}

type Files = FileServer<TestClock, Node<'static, 'static>>;
type Loop = StandIn<Files, REPLIES>;

/// Everything together. Nothing of it is freed after a test, which keeps the types simple.
pub struct World {
    pub root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    server: &'static Loop,
    pub stick: Cell<&'static Paper>,
    next_stick: Cell<u64>,
}

/// Returns `InvalidArgument` with this number in word 1.
pub fn wrong(word: u64) -> Error {
    Error::InvalidArgument(Argument::from_number(word).unwrap())
}

impl World {
    /// Starts the file server alone. Nobody offers `stick`.
    pub fn alone() -> Self {
        let root: &'static StandIn<RootStandIn> = Box::leak(Box::new(StandIn::root()));
        let network: &'static Network<'static> = Box::leak(Box::new(Network::new(root)));
        let notification = root.notification();
        let clock = TestClock(Rc::new(Cell::new(1_000)));
        let server = FileServer::new(network.root(SERVER), notification, clock, 4_096).unwrap();
        // Any slot that nothing else uses.
        let server = server.with_stick(SlotName::own(400), notification);
        let server = Box::leak(Box::new(StandIn::<_, REPLIES>::with_replies(server)));
        let stick = Box::leak(Box::new(Paper::new(root, STICK)));
        Self {
            root,
            network,
            server,
            stick: Cell::new(stick),
            next_stick: Cell::new(STICK + 1),
        }
    }

    /// Starts it with a `stick` that has no stick.
    pub fn new() -> Self {
        let world = Self::alone();
        world.offer();
        world
    }

    /// Starts it with these files on the stick number 1.
    pub fn with(tree: Tree) -> Self {
        let world = Self::new();
        world.stick.get().plug(1, tree);
        world
    }

    /// Lets the program `stick` offer its service.
    pub fn offer(&self) {
        let name = Name::new("stick").unwrap();
        self.network.add(STICK, name, self.stick.get()).unwrap();
    }

    /// Ends the program `stick`. The next one can be offered with [`offer_new`](Self::offer_new).
    pub fn end_stick(&self) {
        self.network.end(STICK);
        self.next_stick.set(self.next_stick.get().max(STICK + 1));
        self.server.signal(1);
    }

    /// Starts another program `stick`, which counts its sticks from 1 again.
    pub fn offer_new(&self) {
        // Programs from 100 on are no clients of the tests.
        let number = 100 + self.next_stick.get();
        self.next_stick.set(self.next_stick.get() + 1);
        let stick = Box::leak(Box::new(Paper::new(self.root, number)));
        self.stick.set(stick);
        let name = Name::new("stick").unwrap();
        self.network.add(number, name, stick).unwrap();
    }

    /// Signals the file server, as `stick` does.
    pub fn signal(&self) {
        self.server.signal(1);
    }

    /// Ends one job, and lets the file server hear of it. Returns whether there was one.
    pub fn step(&self) -> bool {
        let had_job = self.stick.get().finish();
        if had_job || self.stick.get().has_result() {
            self.signal();
            return true;
        }
        false
    }

    /// Ends all jobs, also those that begin meanwhile.
    pub fn work(&self) {
        let mut steps = 0;
        while self.step() {
            steps += 1;
            assert!(steps < 10_000, "jobs without an end");
        }
    }

    /// Returns a program that has a buffer.
    pub fn program(&self, number: u64, creator: u64) -> Program<'_> {
        let mut program = self.new_program(number, creator);
        let [share, pages, ..] = program.ask(0x6_0001, &[]).unwrap();
        assert!([4, 16, 64].contains(&pages), "{pages}");
        program.map(share);
        program
    }

    /// Returns a program that has none yet.
    pub fn new_program(&self, number: u64, creator: u64) -> Program<'_> {
        if number != 1 {
            let [program, creator] = [number, creator].map(|n| ProgramNumber::new(n).unwrap());
            self.root.server().set_creator(program, creator);
        }
        Program {
            world: self,
            number,
            buffer: None,
            client: self.server.client(number),
        }
    }

    pub fn init(&self) -> Program<'_> {
        self.program(1, 1)
    }

    /// Returns a program that `by` has created and admitted.
    pub fn child(
        &self,
        number: u64,
        by: &Program<'_>,
        top: &str,
        current: &str,
        rights: u64,
    ) -> Program<'_> {
        self.root.server().set_creator(
            ProgramNumber::new(number).unwrap(),
            ProgramNumber::new(by.number).unwrap(),
        );
        assert_eq!(by.let_into(number, top, current, rights), Ok(()));
        self.program(number, by.number)
    }

    /// Ends a program, and lets the server hear of it.
    pub fn end(&self, program: &Program<'_>) {
        program.client.end();
        self.root.end(program.number);
        self.signal();
    }
}

/// An entry of a folder, as `list` returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub size: u64,
    pub time: u64,
    pub kind: u64,
    pub name: String,
}

/// Splits what `list` has put into the buffer.
fn items(mut bytes: &[u8]) -> Vec<Item> {
    let mut items = Vec::new();
    while !bytes.is_empty() {
        let end = 18 + usize::from(bytes[17]);
        items.push(Item {
            size: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            time: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            kind: bytes[16].into(),
            name: String::from_utf8(bytes[18..end].to_vec()).unwrap(),
        });
        bytes = &bytes[end..];
    }
    items
}

/// A request that may still wait.
pub struct Waiting(Pending<'static, Files, Raw, REPLIES>);

impl Waiting {
    /// Returns the answer, or `None` as long as there is none.
    pub fn result(&self) -> Option<Result<[u64; 4], Error>> {
        self.0.result().map(|result| match result {
            Ok(Words(words)) => Ok(words),
            Err(Failure::Error(error)) => Err(error),
            Err(failure) => panic!("{failure:?}"),
        })
    }

    pub fn is_waiting(&self) -> bool {
        self.result().is_none()
    }
}

/// A program that uses the file server.
pub struct Program<'w> {
    world: &'w World,
    pub number: u64,
    buffer: Option<Mapping>,
    client: Client<'static, Files, REPLIES>,
}

impl Program<'_> {
    pub fn map(&mut self, share: u64) {
        let root = self.world.network.root(self.number);
        self.buffer = Some(root.map_shared(share, None).unwrap());
    }

    /// Sends a request, and does not wait for the answer.
    pub fn begin(&self, label: u64, words: &[u64]) -> Waiting {
        let mut all = [0; 4];
        all[..words.len()].copy_from_slice(words);
        Waiting(self.client.begin(Raw(label, all)))
    }

    /// Sends a request, and ends jobs until the answer comes.
    pub fn ask(&self, label: u64, words: &[u64]) -> Result<[u64; 4], Error> {
        let waiting = self.begin(label, words);
        loop {
            if let Some(result) = waiting.result() {
                return result;
            }
            assert!(self.world.step(), "{label:x} waits for nothing");
        }
    }

    /// Sends a request that must have its answer at once.
    pub fn ask_now(&self, label: u64, words: &[u64]) -> Result<[u64; 4], Error> {
        let result = self.begin(label, words).result();
        result.unwrap_or_else(|| panic!("{label:x} waits"))
    }

    /// Writes to the start of the buffer, and returns the length.
    pub fn put(&self, bytes: &[u8]) -> u64 {
        if let Some(buffer) = &self.buffer {
            buffer.write(0, bytes).unwrap();
        }
        bytes.len() as u64
    }

    pub fn put_both(&self, first: &str, second: &str) -> [u64; 2] {
        self.put(&[first, second].concat().into_bytes());
        [first, second].map(|path| path.len() as u64)
    }

    pub fn get(&self, count: u64) -> Vec<u8> {
        let mut bytes = vec![0; usize::try_from(count).unwrap()];
        self.buffer.as_ref().unwrap().read(0, &mut bytes).unwrap();
        bytes
    }

    /// Returns the number of the stream and the size.
    pub fn open(&self, path: &str, how: u64) -> Result<(u64, u64), Error> {
        let [stream, size, a, b] = self.ask(OPEN, &[self.put(path.as_bytes()), how])?;
        assert_eq!([a, b], [0; 2]);
        Ok((stream, size))
    }

    /// Returns kind, size, time and number.
    pub fn look_up(&self, path: &str) -> Result<[u64; 4], Error> {
        self.ask(LOOK_UP, &[self.put(path.as_bytes())])
    }

    pub fn list_once(&self, path: &str, after: &str) -> Result<(Vec<Item>, bool), Error> {
        let [bytes, more, a, b] = self.ask(LIST, &self.put_both(path, after))?;
        assert_eq!([a, b], [0; 2]);
        Ok((items(&self.get(bytes)), more == 1))
    }

    pub fn names(&self, path: &str) -> Result<Vec<String>, Error> {
        let mut names: Vec<String> = Vec::new();
        loop {
            let after = names.last().cloned().unwrap_or_default();
            let (items, more) = self.list_once(path, &after)?;
            assert!(!more || !items.is_empty());
            names.extend(items.into_iter().map(|item| item.name));
            if !more {
                return Ok(names);
            }
        }
    }

    /// Sends a request whose answer has no results.
    fn tell(&self, label: u64, words: &[u64]) -> Result<(), Error> {
        self.ask(label, words)
            .map(|words| assert_eq!(words, [0; 4]))
    }

    pub fn make_folder(&self, path: &str) -> Result<(), Error> {
        self.tell(MAKE_FOLDER, &[self.put(path.as_bytes())])
    }

    /// `kind` is 1 for a file and 2 for a folder.
    pub fn remove(&self, path: &str, kind: u64) -> Result<(), Error> {
        self.tell(REMOVE, &[self.put(path.as_bytes()), kind])
    }

    pub fn rename(&self, old: &str, new: &str) -> Result<(), Error> {
        self.tell(RENAME, &self.put_both(old, new))
    }

    /// Makes a link without a word to `stick`.
    pub fn make_link(&self, target: &str, path: &str) {
        let made = self.ask_now(MAKE_LINK, &self.put_both(target, path));
        assert_eq!(made, Ok([0; 4]), "{path}");
    }

    pub fn read_link(&self, path: &str) -> Result<String, Error> {
        let [length, ..] = self.ask(READ_LINK, &[self.put(path.as_bytes())])?;
        Ok(String::from_utf8(self.get(length)).unwrap())
    }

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
        let [top, current] = self.put_both(top, current);
        self.tell(ADMIT_TO, &[program, top, current, rights])
    }

    pub fn set_folder(&self, path: &str) -> Result<(), Error> {
        self.tell(SET_FOLDER, &[self.put(path.as_bytes())])
    }

    pub fn folder(&self) -> Result<String, Error> {
        let [length, ..] = self.ask(FOLDER, &[])?;
        Ok(String::from_utf8(self.get(length)).unwrap())
    }

    pub fn read(&self, stream: u64, most: u64) -> Result<Vec<u8>, Error> {
        let [count, rest @ ..] = self.ask(READ, &[stream, most])?;
        assert_eq!(rest, [0; 3]);
        assert!(count <= most);
        Ok(self.get(count))
    }

    /// Returns how many bytes the server has taken.
    pub fn write(&self, stream: u64, bytes: &[u8]) -> Result<u64, Error> {
        let [taken, rest @ ..] = self.ask(WRITE, &[stream, self.put(bytes)])?;
        assert_eq!(rest, [0; 3]);
        Ok(taken)
    }

    pub fn close(&self, stream: u64) -> Result<(), Error> {
        self.tell(CLOSE, &[stream])
    }

    /// Makes a file with these contents.
    pub fn fill(&self, path: &str, bytes: &[u8]) {
        let (stream, _) = self.open(path, 2 | 8 | 16).unwrap();
        // The stick takes no more of a request.
        for part in bytes.chunks(65_536) {
            assert_eq!(self.write(stream, part), Ok(part.len() as u64));
        }
        self.close(stream).unwrap();
    }

    /// Returns everything in a file.
    pub fn contents(&self, path: &str) -> Result<Vec<u8>, Error> {
        let (stream, size) = self.open(path, 1)?;
        let mut bytes = Vec::new();
        loop {
            let part = self.read(stream, self.buffer.as_ref().unwrap().size() as u64)?;
            if part.is_empty() {
                break;
            }
            bytes.extend(part);
        }
        self.close(stream).unwrap();
        assert_eq!(bytes.len() as u64, size);
        Ok(bytes)
    }
}
