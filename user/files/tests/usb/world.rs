//! The file server with an imitation of `stick`, and programs that send it requests.

use std::cell::{OnceCell, RefCell};

use ::files::{Clock, FileServer, REPLIES};
use abi::SlotName;
use protocol::files::{self, EntryKind, How, Position, Rights};
use protocol::{Error, Failure, Name, ProgramNumber, TypedRequest, stick, streams};
use runtime::client::Connection;
use runtime::clients::Clients;
use runtime::example::ExampleServer;
use runtime::root::{Mapping, Root};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, Pending, StandIn};

use crate::paper_stick::{Paper, StickServer};

/// The number of the file server as a program.
pub const SERVER: u64 = 7;

/// The number of the first server `stick`. Each new one has the next number.
pub const STICK: u64 = 30;

/// The slot of the file server for `stick`.
const SLOT: SlotName = SlotName::own(9);

/// The time of everything that is not on a stick.
pub const TIME: u64 = 500;

pub const FILE: EntryKind = EntryKind::File;
pub const FOLDER: EntryKind = EntryKind::Folder;

/// Returns how a file is opened, by the number on the page.
pub fn how(number: u64) -> How {
    How::from_number(number).unwrap()
}

/// A clock that stands still.
pub struct FixedTime;

impl Clock for FixedTime {
    fn seconds(&mut self) -> u64 {
        TIME
    }
}

type Calls = Node<'static, 'static>;
type Server = StandIn<FileServer<FixedTime, Calls>, REPLIES>;
type StickStandIn = StandIn<StickServer<Client<'static, RootStandIn>>>;

/// Everything stays until the test ends, so that the parts can point to each other.
fn keep<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

/// Returns the slot in which each stand-in gives a client its first Notification. So the file
/// server can know that of `stick` before there is one.
fn first_notification() -> SlotName {
    StandIn::new(ExampleServer::<1>::new()).notification()
}

/// The server, the root program, and `stick` if it runs.
pub struct World {
    pub root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    pub server: &'static Server,
    stick: RefCell<Option<(u64, &'static StickStandIn)>>,
    next: RefCell<u64>,
    init: OnceCell<&'static Program>,
}

impl World {
    /// Has no `stick` yet.
    pub fn without_server() -> Self {
        let root = keep(StandIn::root());
        let network = keep(Network::new(root));
        let calls = network.root(SERVER);
        let server = FileServer::new(calls, root.notification(), FixedTime, 1_000).unwrap();
        let server = server.with_stick(SLOT, first_notification());
        Self {
            root,
            network,
            server: keep(StandIn::with_replies(server)),
            stick: RefCell::new(None),
            next: RefCell::new(STICK),
            init: OnceCell::new(),
        }
    }

    /// Has `stick`, but no stick.
    pub fn empty() -> Self {
        let world = Self::without_server();
        world.start_stick();
        world
    }

    /// Has a stick with these files.
    pub fn with(paths: &[&str]) -> Self {
        let world = Self::empty();
        world.plug_in(Paper::with(paths));
        world
    }

    /// Starts a server `stick`.
    pub fn start_stick(&self) {
        let number = self.next.replace_with(|next| *next + 1);
        let calls = Root::with_calls(self.root.client(number));
        let clients = Clients::new(calls, self.root.notification()).unwrap();
        let stick = keep(StandIn::new(StickServer::new(clients)));
        assert_eq!(stick.notification(), first_notification());
        let name = Name::new(stick::SERVICE).unwrap();
        self.network.add(number, name, stick).unwrap();
        self.stick.replace(Some((number, stick)));
    }

    /// Ends `stick`. The file server hears of it with [`tell`](Self::tell).
    pub fn end_stick(&self) {
        let (number, _) = self.stick.take().unwrap();
        self.network.end(number);
    }

    /// Returns `stick`, to look at it or to change it.
    pub fn stick(&self) -> std::cell::RefMut<'static, StickServer<Client<'static, RootStandIn>>> {
        self.stick.borrow().unwrap().1.server()
    }

    pub fn plug_in(&self, paper: Paper) {
        self.stick().plug_in(paper);
    }

    /// Returns the paths of everything on the stick.
    pub fn paths(&self) -> String {
        self.stick().paper().paths()
    }

    /// Returns all jobs since the last call, separated by `, `.
    pub fn jobs(&self) -> String {
        std::mem::take(&mut self.stick().jobs).join(", ")
    }

    /// Finishes the job without a word to the file server.
    pub fn finish(&self) {
        self.stick.borrow().unwrap().1.signal(2);
    }

    /// Signals the file server.
    pub fn tell(&self) {
        self.server.signal(1);
    }

    /// Finishes one job, and lets the file server hear of it.
    pub fn step(&self) {
        self.finish();
        self.tell();
    }

    /// Does this until nothing is in progress.
    pub fn settle(&self) {
        for _ in 0..1_000 {
            if !self.stick().is_busy() {
                return;
            }
            self.step();
        }
        panic!("the server never stops giving jobs");
    }

    /// Returns a program that has its buffer. Nobody has admitted it.
    pub fn program(&'static self, number: u64, creator: u64) -> Program {
        let [this, by] = [number, creator].map(|one| ProgramNumber::new(one).unwrap());
        if number != 1 {
            self.root.server().set_creator(this, by);
        }
        let connection = Connection::with_calls(self.server.client(number), SLOT, None);
        let root = Root::with_calls(self.root.client(number));
        let buffer = connection.open_buffer(&root, files::NUMBER).unwrap();
        let sizes = [files::BUFFER_PAGES, files::LARGE_BUFFER_PAGES].map(|pages| pages * 4_096);
        assert!(sizes.contains(&(buffer.size() as u64)));
        Program {
            world: self,
            number,
            buffer,
        }
    }

    /// Returns `init`.
    pub fn init(&'static self) -> &'static Program {
        self.init.get_or_init(|| keep(self.program(1, 1)))
    }

    /// Returns a program that `init` has admitted, with this top folder and this current one.
    pub fn child(
        &'static self,
        number: u64,
        (top, current): (&str, &str),
        rights: Rights,
    ) -> Program {
        let program = self.program(number, 1);
        self.init()
            .let_into(number, (top, current), rights)
            .unwrap();
        program
    }

    /// Ends a program. The server hears of it at once.
    pub fn end(&self, program: &Program) {
        self.server.client(program.number).end();
        self.root.end(program.number);
        self.tell();
    }

    /// Stays for ever, because the programs point to it.
    pub fn stay(self) -> &'static Self {
        keep(self)
    }
}

/// An entry of a folder: name, kind and size.
pub type Listed = (String, EntryKind, u64);

/// A request in progress.
pub type Asked<R> = Pending<'static, FileServer<FixedTime, Calls>, R, REPLIES>;

/// A program that uses the server.
pub struct Program {
    world: &'static World,
    pub number: u64,
    buffer: Mapping,
}

/// Returns the error in a failure.
fn error(failure: Failure) -> Error {
    match failure {
        Failure::Error(error) => error,
        Failure::Malformed => panic!("the answer breaks the protocol"),
    }
}

impl Program {
    /// Sends a request.
    pub fn begin<R: TypedRequest>(&self, request: R) -> Asked<R> {
        self.world.server.client(self.number).begin(request)
    }

    /// Sends a request, and finishes jobs until there is an answer.
    pub fn ask<R: TypedRequest>(&self, request: R) -> Result<R::Answer, Error> {
        let asked = self.begin(request);
        for _ in 0..100 {
            if let Some(result) = asked.result() {
                return result.map_err(error);
            }
            self.world.step();
        }
        panic!("the request gets no answer");
    }

    /// Writes texts to the buffer, one behind the other. Returns their lengths.
    pub fn put<const COUNT: usize>(&self, texts: [&str; COUNT]) -> [u64; COUNT] {
        self.buffer.write(0, texts.concat().as_bytes()).unwrap();
        texts.map(|text| text.len() as u64)
    }

    /// Writes bytes to the start of the buffer.
    pub fn put_bytes(&self, bytes: &[u8]) -> u64 {
        self.buffer.write(0, bytes).unwrap();
        bytes.len() as u64
    }

    /// Copies the first bytes out of the buffer.
    pub fn get(&self, count: u64) -> Vec<u8> {
        let mut bytes = vec![0; usize::try_from(count).unwrap()];
        self.buffer.read(0, &mut bytes).unwrap();
        bytes
    }

    /// Returns the stream and the size of the file.
    pub fn open(&self, path: &str, number: u64) -> Result<(u64, u64), Error> {
        let [path] = self.put([path]);
        let how = how(number);
        match self.ask(files::Request::Open {
            path,
            how,
            follow: true,
        })? {
            files::Answer::Open { stream, size } => Ok((stream, size)),
            _ => panic!("this is the answer to another request"),
        }
    }

    /// Returns the entries from one request, and whether more follow.
    pub fn list_once(&self, path: &str, after: &str) -> Result<(Vec<Listed>, bool), Error> {
        let [path, after] = self.put([path, after]);
        let answer = self.ask(files::Request::List { path, after })?;
        let files::Answer::List { bytes, more } = answer else {
            panic!("this is the answer to another request");
        };
        let bytes = self.get(bytes);
        let entries = files::Entries::new(&bytes).map(|entry| {
            let entry = entry.unwrap();
            (entry.name.to_string(), entry.kind, entry.size)
        });
        Ok((entries.collect(), more))
    }

    /// Returns the names in a folder, with one space between two.
    pub fn names(&self, path: &str) -> Result<String, Error> {
        let (entries, more) = self.list_once(path, "")?;
        assert!(!more);
        let names: Vec<_> = entries.into_iter().map(|(name, ..)| name).collect();
        Ok(names.join(" "))
    }

    pub fn make_folder(&self, path: &str) -> Result<(), Error> {
        let [path] = self.put([path]);
        self.ask(files::Request::MakeFolder { path }).map(drop)
    }

    pub fn remove(&self, path: &str, kind: EntryKind) -> Result<(), Error> {
        let [path] = self.put([path]);
        self.ask(files::Request::Remove { path, kind }).map(drop)
    }

    pub fn rename(&self, old: &str, new: &str) -> Result<(), Error> {
        let [old, new] = self.put([old, new]);
        self.ask(files::Request::Rename { old, new }).map(drop)
    }

    /// Returns kind, size, time and number.
    pub fn look_up(&self, path: &str) -> Result<(EntryKind, u64, u64, u64), Error> {
        let [path] = self.put([path]);
        match self.ask(files::Request::LookUp { path })? {
            files::Answer::LookUp {
                kind,
                size,
                time,
                number,
            } => Ok((kind, size, time, number.get())),
            _ => panic!("this is the answer to another request"),
        }
    }

    pub fn number_of(&self, path: &str) -> u64 {
        self.look_up(path).unwrap().3
    }

    pub fn move_to(&self, stream: u64, position: u64) -> Result<u64, Error> {
        let position = Position::new(position).unwrap();
        match self.ask(files::Request::MoveTo { stream, position })? {
            files::Answer::MoveTo { size } => Ok(size),
            _ => panic!("this is the answer to another request"),
        }
    }

    pub fn let_into(
        &self,
        program: u64,
        (top, current): (&str, &str),
        rights: Rights,
    ) -> Result<(), Error> {
        let [top, current] = self.put([top, current]);
        let program = ProgramNumber::new(program).unwrap();
        let request = files::Request::AdmitTo {
            program,
            top,
            current,
            rights,
        };
        self.ask(request).map(drop)
    }

    pub fn set_folder(&self, path: &str) -> Result<(), Error> {
        let [path] = self.put([path]);
        self.ask(files::Request::SetFolder { path }).map(drop)
    }

    pub fn folder(&self) -> Result<String, Error> {
        match self.ask(files::Request::Folder)? {
            files::Answer::Folder { path } => Ok(String::from_utf8(self.get(path)).unwrap()),
            _ => panic!("this is the answer to another request"),
        }
    }

    pub fn read(&self, stream: u64, most: u64) -> Result<Vec<u8>, Error> {
        match self.ask(streams::Request::Read { stream, most })? {
            streams::Answer::Read { count } => Ok(self.get(count)),
            _ => panic!("this is the answer to another request"),
        }
    }

    pub fn write(&self, stream: u64, bytes: &[u8]) -> Result<u64, Error> {
        let count = self.put_bytes(bytes);
        match self.ask(streams::Request::Write { stream, count })? {
            streams::Answer::Write { count } => Ok(count),
            _ => panic!("this is the answer to another request"),
        }
    }

    pub fn close(&self, stream: u64) -> Result<(), Error> {
        self.ask(streams::Request::Close { stream }).map(drop)
    }

    /// Returns the number of the file behind a stream.
    pub fn kind(&self, stream: u64) -> Result<u64, Error> {
        match self.ask(streams::Request::Kind { stream })? {
            streams::Answer::Kind {
                kind: streams::Kind::File(number),
                ..
            } => Ok(number.get()),
            _ => panic!("this is the answer to another request"),
        }
    }

    /// Makes a file with these contents, or replaces those it has.
    pub fn fill(&self, path: &str, bytes: &[u8]) {
        let (stream, size) = self.open(path, 26).unwrap();
        assert_eq!(size, 0);
        if !bytes.is_empty() {
            assert_eq!(self.write(stream, bytes), Ok(bytes.len() as u64));
        }
        self.close(stream).unwrap();
    }

    /// Returns everything that is in a file.
    pub fn contents(&self, path: &str) -> Vec<u8> {
        let (stream, _) = self.open(path, 1).unwrap();
        let mut all = Vec::new();
        loop {
            let part = self.read(stream, 65_536).unwrap();
            if part.is_empty() {
                self.close(stream).unwrap();
                return all;
            }
            all.extend(part);
        }
    }
}
