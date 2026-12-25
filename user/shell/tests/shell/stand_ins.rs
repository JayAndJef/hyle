//! What the shell talks to: small stand-ins for the file server and a terminal, and programs
//! that somebody could have started.
//!
//! The rules about who uses which stream are the real ones, from the runtime.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::num::NonZeroU64;

use abi::SlotName;
use protocol::files::{
    self, Entry, EntryKind, How, IS_A_FOLDER, NOT_A_FOLDER, Rights, check_name, check_path,
};
use protocol::keyboard::{Key, KeyCode};
use protocol::memory::Pages;
use protocol::programs::{self, Permission};
use protocol::start_page::{self, StartPage, Streams};
use protocol::terminal::{self, Stop, Way};
use protocol::{Argument, Error, Failure, Name, ProgramNumber, streams};
use runtime::clients::Clients;
use runtime::command::Command;
use runtime::either::Either;
use runtime::files::Files;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, StandIn};
use runtime::users::Users;
use shell::{Shell, Signals};

use crate::view::Screen;

/// The numbers of the programs that nobody has to start.
const FILES: u64 = 7;
const TERMINAL: u64 = 8;
pub const SHELL: u64 = 12;

/// The name of the terminal.
pub const TERMINAL_NAME: &str = "terminal/1";

pub fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

pub fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

/// Refuses one request after some others. The requests that clean up, `close` and `take_back`,
/// are not counted: the real servers never refuse them to a client that they know.
#[derive(Default)]
pub struct Refusal(Option<(usize, Error)>);

impl Refusal {
    pub fn after(count: usize, error: Error) -> Self {
        Self(Some((count, error)))
    }

    /// Returns whether the request has been refused.
    pub fn is_over(&self) -> bool {
        self.0.is_none()
    }

    fn check<A>(&mut self, request: &Either<A, streams::Request>) -> Result<(), Error> {
        use streams::Request::{Close, TakeBack};
        if matches!(request, Either::Second(Close { .. } | TakeBack { .. })) {
            return Ok(());
        }
        match &mut self.0 {
            Some((0, error)) => {
                let error = *error;
                self.0 = None;
                Err(error)
            }
            Some((count, _)) => {
                *count -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }
}

/// An open file.
struct OpenFile {
    /// Its path. The stand-in cannot rename anything.
    path: String,
    position: usize,
    how: How,
}

/// A file server with one tree. Paths are written from the top, without `/` at both ends.
pub struct FileServer<C: RootCalls> {
    clients: Clients<(), 16, C>,
    pub users: Users<String>,
    /// The current folder of each program that sees something.
    folders: BTreeMap<ProgramNumber, String>,
    /// The contents of each file, and `None` for a folder.
    pub tree: BTreeMap<String, Option<Vec<u8>>>,
    open: BTreeMap<u64, OpenFile>,
    last_stream: u64,
    pub refusal: Refusal,
    /// What was opened, in order.
    pub opened: Vec<(String, How)>,
}

type FilesRequest = Either<files::Request, streams::Request>;

impl<C: RootCalls> FileServer<C> {
    /// Follows a path from name to name.
    fn full(&self, folder: &str, path: &str) -> Result<String, Error> {
        check_path(path.as_bytes()).ok_or(Error::InvalidArgument(Argument::Word1))?;
        let start = if path.starts_with('/') { "" } else { folder };
        let mut names: Vec<&str> = start.split('/').filter(|name| !name.is_empty()).collect();
        for name in path.split('/') {
            match self.tree.get(&names.join("/")) {
                _ if names.is_empty() => {}
                Some(None) => {}
                Some(Some(_)) => return Err(NOT_A_FOLDER),
                None => return Err(Error::NotFound),
            }
            match name {
                "" | "." => {}
                ".." => drop(names.pop()),
                name => names.push(name),
            }
        }
        Ok(names.join("/"))
    }

    /// Returns what a path leads to.
    fn kind(&self, full: &str) -> Option<EntryKind> {
        match self.tree.get(full) {
            _ if full.is_empty() => Some(EntryKind::Folder),
            Some(Some(_)) => Some(EntryKind::File),
            Some(None) => Some(EntryKind::Folder),
            None => None,
        }
    }

    /// Reads a path out of the buffer, and follows it.
    fn path(&mut self, client: ProgramNumber, at: u64, length: u64) -> Result<String, Error> {
        let path = self.text(client, at, length)?;
        let folder = self.folders.get(&client).ok_or(Error::NotAllowed)?.clone();
        self.full(&folder, &path)
    }

    fn text(&mut self, client: ProgramNumber, at: u64, length: u64) -> Result<String, Error> {
        let mut bytes = vec![0; usize::try_from(length).unwrap()];
        self.clients.buffer(client)?.read(at, &mut bytes).unwrap();
        String::from_utf8(bytes).map_err(|_| Error::InvalidArgument(Argument::Word1))
    }

    fn folder_at(&mut self, client: ProgramNumber, at: u64, length: u64) -> Result<String, Error> {
        let full = self.path(client, at, length)?;
        match self.kind(&full) {
            Some(EntryKind::Folder) => Ok(full),
            Some(EntryKind::File) => Err(NOT_A_FOLDER),
            None => Err(Error::NotFound),
        }
    }

    fn file_request(
        &mut self,
        client: ProgramNumber,
        request: files::Request,
    ) -> Result<files::Answer, Error> {
        use files::{Answer, Request};
        Ok(match request {
            Request::Open { path, how } => {
                let ends_with_slash = self.text(client, 0, path)?.ends_with('/');
                let full = self.path(client, 0, path)?;
                match self.kind(&full) {
                    Some(EntryKind::Folder) => return Err(IS_A_FOLDER),
                    _ if ends_with_slash => return Err(NOT_A_FOLDER),
                    None if how == How::Read => return Err(Error::NotFound),
                    _ => {}
                }
                if how != How::Read && full.starts_with("bin/") {
                    return Err(Error::NotAllowed);
                }
                self.users.check_room(client)?;
                let file = self.tree.entry(full.clone()).or_default();
                let file = file.get_or_insert_default();
                if matches!(how, How::Write { empty: true, .. }) {
                    file.clear();
                }
                let size = file.len() as u64;
                self.last_stream += 1;
                let stream = self.last_stream;
                self.users.add(client, stream)?;
                self.opened.push((full.clone(), how));
                let open = OpenFile {
                    path: full,
                    position: 0,
                    how,
                };
                self.open.insert(stream, open);
                Answer::Open { stream, size }
            }
            Request::List { path, after } => {
                let folder = self.folder_at(client, 0, path)?;
                let after = self.text(client, path, after)?;
                let start = if folder.is_empty() {
                    folder
                } else {
                    folder + "/"
                };
                let (mut bytes, mut more) = (Vec::new(), false);
                for (path, contents) in &self.tree {
                    let name = path.strip_prefix(&start);
                    let name = name.and_then(|name| check_name(name.as_bytes()));
                    let Some(name) = name.filter(|name| *name > after.as_str()) else {
                        continue;
                    };
                    let entry = Entry {
                        name,
                        kind: match contents {
                            Some(_) => EntryKind::File,
                            None => EntryKind::Folder,
                        },
                        size: contents.as_ref().map_or(0, Vec::len) as u64,
                        time: 0,
                    };
                    let mut part = [0; 300];
                    let length = entry.write_to(&mut part).unwrap();
                    if bytes.len() + length > 4096 * files::BUFFER_PAGES as usize {
                        more = true;
                        break;
                    }
                    bytes.extend(&part[..length]);
                }
                self.clients.buffer(client)?.write(0, &bytes).unwrap();
                Answer::List {
                    bytes: bytes.len() as u64,
                    more,
                }
            }
            Request::LookUp { path } => {
                let ends_with_slash = self.text(client, 0, path)?.ends_with('/');
                let full = self.path(client, 0, path)?;
                let kind = self.kind(&full).ok_or(Error::NotFound)?;
                if ends_with_slash && kind == EntryKind::File {
                    return Err(NOT_A_FOLDER);
                }
                let place = self.tree.keys().position(|path| *path == full);
                let size = self
                    .tree
                    .get(&full)
                    .and_then(Option::as_ref)
                    .map_or(0, Vec::len);
                Answer::LookUp {
                    kind,
                    size: size as u64,
                    time: 0,
                    number: NonZeroU64::new(place.map_or(1, |place| place as u64 + 2)).unwrap(),
                }
            }
            Request::AdmitTo {
                program,
                top,
                current,
                rights,
            } => {
                assert_eq!(self.path(client, 0, top)?, "", "the whole tree");
                assert_eq!(rights, Rights::ReadWrite);
                let folder = self.folder_at(client, top, current)?;
                self.users.let_into(client, program, folder)?;
                Answer::AdmitTo
            }
            Request::SetFolder { path } => {
                let folder = self.folder_at(client, 0, path)?;
                self.folders.insert(client, folder);
                Answer::SetFolder
            }
            Request::Folder => {
                let folder = self.folders.get(&client).ok_or(Error::NotAllowed)?;
                let path = format!("/{folder}");
                self.clients
                    .buffer(client)?
                    .write(0, path.as_bytes())
                    .unwrap();
                Answer::Folder {
                    path: path.len() as u64,
                }
            }
            request => panic!("the shell does not need {request:?}"),
        })
    }

    fn stream_request(
        &mut self,
        client: ProgramNumber,
        request: streams::Request,
    ) -> Result<streams::Answer, Error> {
        use streams::{Answer, Request};
        let Self { users, open, .. } = self;
        Ok(match request {
            Request::Buffer => {
                let pages = Pages::new(files::BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::Read { stream, most } => {
                let buffer = self.clients.buffer(client)?;
                let file = open.get_mut(&stream).filter(|_| users.uses(client, stream));
                let file = file.ok_or(Error::NotFound)?;
                if !file.how.can_read() {
                    return Err(Error::NotAllowed);
                }
                let contents = self.tree[&file.path].as_ref().unwrap();
                let rest = &contents[file.position.min(contents.len())..];
                let count = rest.len().min(usize::try_from(most).unwrap());
                buffer.write(0, &rest[..count]).unwrap();
                file.position += count;
                Answer::Read {
                    count: count as u64,
                }
            }
            Request::Write { stream, count } => {
                let buffer = self.clients.buffer(client)?;
                let file = open.get_mut(&stream).filter(|_| users.uses(client, stream));
                let file = file.ok_or(Error::NotFound)?;
                if !file.how.can_write() {
                    return Err(Error::NotAllowed);
                }
                let mut bytes = vec![0; usize::try_from(count).unwrap()];
                buffer.read(0, &mut bytes).unwrap();
                let contents = self.tree.get_mut(&file.path).unwrap().as_mut().unwrap();
                if matches!(file.how, How::Write { append: true, .. }) {
                    file.position = contents.len();
                }
                contents.truncate(file.position);
                contents.extend(&bytes);
                file.position = contents.len();
                Answer::Write { count }
            }
            Request::Close { stream } => {
                users.close(client, stream, |ended| drop(open.remove(&ended)))?;
                Answer::Close
            }
            Request::Admit { stream, program } => {
                users.let_in(client, program, stream)?;
                Answer::Admit
            }
            Request::TakeBack { program } => {
                users.take_back(client, program, |ended| drop(open.remove(&ended)));
                Answer::TakeBack
            }
            request => panic!("nobody needs {request:?}"),
        })
    }

    /// Returns the paths of all files that are open.
    pub fn open_files(&self) -> Vec<&str> {
        self.open.values().map(|file| file.path.as_str()).collect()
    }
}

impl<C: RootCalls> Server for FileServer<C> {
    type Request = FilesRequest;

    fn request(
        &mut self,
        request: FilesRequest,
        call: &mut Call<'_, FilesRequest>,
    ) -> Result<Outcome<<FilesRequest as protocol::TypedRequest>::Answer>, Error> {
        self.refusal.check(&request)?;
        let client = call.client();
        let open = &mut self.open;
        let ended = |ended| drop(open.remove(&ended));
        if let Some(folder) = self.users.arrive(client, &mut self.clients, ended)? {
            self.folders.insert(client, folder);
        }
        Ok(Outcome::Answer(match request {
            Either::First(files::Request::Buffer) => {
                let request = streams::Request::Buffer;
                Either::Second(self.stream_request(client, request)?)
            }
            Either::First(request) => Either::First(self.file_request(client, request)?),
            Either::Second(request) => Either::Second(self.stream_request(client, request)?),
        }))
    }

    fn signal(&mut self, _: u64, _: &mut runtime::server::Context<'_, FilesRequest>) {
        let Self {
            clients,
            users,
            open,
            folders,
            ..
        } = self;
        clients.forget_ended(|client, ()| {
            folders.remove(&client);
            users.forget(client, |ended| drop(open.remove(&ended)));
        });
    }
}

/// A terminal whose controller is the shell.
pub struct TerminalServer<C: RootCalls> {
    clients: Clients<(), 16, C>,
    pub users: Users,
    pub screen: Screen,
    /// Everything that was printed.
    pub printed: String,
    /// The keys that nobody has asked for.
    keys: VecDeque<Key>,
    pub way: Way,
    /// How somebody wants to stop the running program.
    pub stop: Option<Stop>,
    /// Lines that somebody has typed for a program.
    pub lines: VecDeque<String>,
    pub refusal: Refusal,
}

type TerminalRequest = Either<terminal::Request, streams::Request>;

impl<C: RootCalls> TerminalServer<C> {
    fn stream_request(
        &mut self,
        client: ProgramNumber,
        request: streams::Request,
    ) -> Result<streams::Answer, Error> {
        use streams::{Answer, Request};
        let check = |users: &Users, stream| {
            if users.uses(client, stream) {
                Ok(())
            } else {
                Err(Error::NotFound)
            }
        };
        Ok(match request {
            Request::Buffer => {
                let pages = Pages::new(terminal::BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::Read { stream, .. } => {
                let buffer = self.clients.buffer(client)?;
                check(&self.users, stream)?;
                assert_eq!((stream, self.way), (terminal::INPUT, Way::Lines));
                let line = self.lines.pop_front().unwrap_or_default();
                buffer.write(0, line.as_bytes()).unwrap();
                Answer::Read {
                    count: line.len() as u64,
                }
            }
            Request::Write { stream, count } => {
                let buffer = self.clients.buffer(client)?;
                check(&self.users, stream)?;
                assert_eq!(stream, terminal::OUTPUT);
                let mut bytes = vec![0; usize::try_from(count).unwrap()];
                buffer.read(0, &mut bytes).unwrap();
                let text = String::from_utf8(bytes).unwrap();
                self.screen.print(&text);
                self.printed += &text;
                Answer::Write { count }
            }
            Request::Admit { stream, program } => {
                self.users.let_in(client, program, stream)?;
                Answer::Admit
            }
            Request::TakeBack { program } => {
                self.users.take_back(client, program, |_| {});
                Answer::TakeBack
            }
            request => panic!("nobody needs {request:?}"),
        })
    }
}

impl<C: RootCalls> Server for TerminalServer<C> {
    type Request = TerminalRequest;

    fn request(
        &mut self,
        request: TerminalRequest,
        call: &mut Call<'_, TerminalRequest>,
    ) -> Result<Outcome<<TerminalRequest as protocol::TypedRequest>::Answer>, Error> {
        use terminal::{Answer, Request};
        self.refusal.check(&request)?;
        let client = call.client();
        self.users.arrive(client, &mut self.clients, |_| {})?;
        let is_controller = client.get() == SHELL;
        let answer = match request {
            Either::Second(request) => {
                let answer = self.stream_request(client, request)?;
                return Ok(Outcome::Answer(Either::Second(answer)));
            }
            Either::First(Request::Buffer) => {
                let answer = self.stream_request(client, streams::Request::Buffer)?;
                return Ok(Outcome::Answer(Either::Second(answer)));
            }
            Either::First(Request::Listen { .. }) => {
                call.take_notification(SlotName::own(200))?;
                Answer::Listen
            }
            Either::First(Request::SetKeys { way }) => {
                assert!(is_controller);
                self.way = way;
                self.stop = None;
                Answer::SetKeys
            }
            Either::First(Request::NextKey) => {
                if self.way != Way::Keys {
                    return Err(Error::NotAllowed);
                }
                Answer::NextKey {
                    key: self.keys.pop_front(),
                }
            }
            Either::First(Request::NextStop) => {
                assert!(is_controller);
                Answer::NextStop {
                    stop: self.stop.take(),
                }
            }
            Either::First(Request::Size) => Answer::Size(self.screen.size()),
            Either::First(request) => panic!("the shell does not need {request:?}"),
        };
        Ok(Outcome::Answer(Either::First(answer)))
    }

    fn signal(&mut self, _: u64, _: &mut runtime::server::Context<'_, TerminalRequest>) {
        let Self { clients, users, .. } = self;
        clients.forget_ended(|client, ()| users.forget(client, |_| {}));
    }
}

/// The servers use the root program without any detour.
type Direct<'a> = Client<'a, RootStandIn>;

/// Everything around the shell.
pub struct World<'w, 'a> {
    pub root: &'a StandIn<RootStandIn>,
    pub files: &'a StandIn<FileServer<Direct<'a>>>,
    pub terminal: &'a StandIn<TerminalServer<Direct<'a>>>,
    network: &'w Network<'a>,
    /// What somebody types, in pieces. Each piece comes when the shell waits for keys.
    typed: RefCell<VecDeque<Vec<Key>>>,
    /// All programs that have run, with their words.
    pub ran: RefCell<Vec<Ran>>,
    /// For how many requests to begin a program there is an entry in `ran`.
    begun: Cell<usize>,
}

/// A program that has run.
#[derive(Clone, Debug)]
pub struct Ran {
    pub words: Vec<String>,
    pub streams: Streams,
    pub services: Vec<(Name, Permission)>,
    /// Its current folder, as the file server tells it.
    pub folder: String,
}

/// The shell in a test.
pub type TestShell<'w, 'a> = Shell<'w, Node<'w, 'a>, Waiter<'w, 'a>>;

/// Lets something happen while the shell waits.
pub struct Waiter<'w, 'a>(&'w World<'w, 'a>);

impl Signals for Waiter<'_, '_> {
    fn wait(&mut self) -> Result<(), Failure> {
        let world = self.0;
        if let Some(program) = world.next_program() {
            world.run(program);
            return Ok(());
        }
        // Nobody runs, so the shell waits for keys. If nobody types any more, the test is over.
        let keys = world.typed.borrow_mut().pop_front().ok_or(Error::Gone)?;
        world.terminal.server().keys.extend(keys);
        Ok(())
    }
}

impl World<'_, '_> {
    /// Lets somebody type this when the shell waits for the next time.
    pub fn types(&self, keys: impl IntoIterator<Item = Key>) {
        self.typed
            .borrow_mut()
            .push_back(keys.into_iter().collect());
    }

    /// The same for characters.
    pub fn types_text(&self, text: &str) {
        self.types(text.chars().map(|one| Key::new(KeyCode::Character(one))));
    }

    /// Returns what was printed since the last call.
    pub fn printed(&self) -> String {
        std::mem::take(&mut self.terminal.server().printed)
    }

    /// Returns the contents of a file in the tree.
    pub fn file(&self, path: &str) -> Option<String> {
        let server = self.files.server();
        let bytes = server.tree.get(path)?.clone()?;
        Some(String::from_utf8(bytes).unwrap())
    }

    /// Returns the program that has begun and that nobody has run yet, with the address of its
    /// start page.
    fn next_program(&self) -> Option<(ProgramNumber, u64)> {
        let server = self.root.server();
        let begun: Vec<_> = server
            .requests()
            .iter()
            .filter_map(|(_, request)| match request {
                Either::Second(programs::Request::Begin {
                    program, argument, ..
                }) => Some((number(*program), *argument)),
                _ => None,
            })
            .collect();
        let next = *begun[self.begun.get()..].last()?;
        self.begun.set(begun.len());
        Some(next)
    }

    /// Reads the start page of a program, and does what its name says.
    fn run(&self, (number, address): (ProgramNumber, u64)) {
        let mut bytes = Vec::new();
        let mut at = address;
        while let Some((page, _)) = self.root.server().page(number, at) {
            bytes.extend(page);
            at += 4096;
        }
        let used = StartPage::used_size(bytes.first_chunk().unwrap()).unwrap();
        let page = StartPage::read(&bytes[..used]).unwrap();
        let words: Vec<String> = page.words().map(String::from).collect();
        let services = self.root.server().names(number).to_vec();
        let mut ran = Ran {
            words: words.clone(),
            streams: page.streams(),
            services,
            folder: String::new(),
        };
        let command = Command::new(self.network.root(number.get()), page.streams());
        let name = words[0].rsplit('/').next().unwrap();
        if name != "quiet" {
            let files = Files::new(command.link(self::name("files")).unwrap());
            // One of the requests can be refused in a test. A real program would complain.
            ran.folder = files.folder().unwrap_or_default();
        }
        self.ran.borrow_mut().push(ran);
        let code = match name {
            // Prints files.
            "cat" if words.len() > 1 => {
                let files = Files::new(command.link(self::name("files")).unwrap());
                let mut code = 0;
                for path in &words[1..] {
                    match files.read_all(path) {
                        Ok(contents) => command.stdout().add(&contents),
                        Err(_) => {
                            let _ = writeln!(command.stderr(), "cat: {path}: not found");
                            code = 1;
                        }
                    }
                }
                code
            }
            // Copies `stdin`.
            "cat" => {
                let mut out = command.stdout();
                let mut part = [0; 100];
                while let Some(Ok(count @ 1..)) = command.stdin().map(|one| one.read(&mut part)) {
                    out.add(&part[..count]);
                }
                drop(out);
                0
            }
            // Prints its arguments.
            "print" => {
                let _ = writeln!(command.stdout(), "{}", words[1..].join("|"));
                let _ = writeln!(command.stderr(), "to stderr");
                0
            }
            // Ends with this number.
            "code" => words[1].parse().unwrap(),
            // Hangs until somebody presses a key.
            "hang" => {
                self.terminal.server().stop = Some(if words.len() == 1 {
                    Stop::CtrlC
                } else {
                    Stop::CtrlBackslash
                });
                return;
            }
            // Somebody presses Ctrl+C, but the program is faster.
            "race" => {
                self.terminal.server().stop = Some(Stop::CtrlC);
                self.end(number, 7);
                return;
            }
            _ => 0,
        };
        self.end(number, code);
    }

    /// Ends a program, and lets everybody hear of it.
    fn end(&self, program: ProgramNumber, code: u64) {
        let client = self.root.client(program.get());
        let created = self.root.server().created();
        client.begin(programs::Request::Exit { code });
        // Once more if a test has let this request fail.
        if self.root.server().created() == created {
            client.begin(programs::Request::Exit { code });
        }
        self.network.end(program.get());
    }

    /// Checks that nothing is left of the programs that the shell has started, apart from what
    /// they have done to files. To be called while the shell runs no program.
    pub fn check_nothing_is_left(&self) {
        assert_eq!(self.root.server().created(), 0, "a program is left");
        let watched = self.root.server().watched(number(SHELL));
        assert_eq!(watched, [], "the shell still watches a program");
        for program in 1_000..1_020 {
            let program = number(program);
            let files = self.files.server().users.has_waiting(program);
            let terminal = self.terminal.server().users.has_waiting(program);
            assert_eq!((files, terminal), (false, false), "admissions are left");
        }
        // The servers hear of a program that was stopped, too.
        for program in 1_000..1_020 {
            self.network.end(program);
        }
        let server = self.files.server();
        assert_eq!(server.open_files(), [""; 0], "a stream is left");
    }
}

/// Makes the smallest file that can be a program: one Page of code.
pub fn program() -> Vec<u8> {
    let mut file = vec![0; 64 + 56 + 8];
    file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    file[16] = 2;
    file[18] = 62;
    file[20] = 1;
    file[24..32].copy_from_slice(&0x40_0000_u64.to_le_bytes());
    file[32] = 64;
    file[54] = 56;
    file[56] = 1;
    let entry = &mut file[64..120];
    // A segment that is loaded, with the rights Read and Execute.
    entry[0] = 1;
    entry[4] = 5;
    for (at, number) in [(8, 120), (16, 0x40_0000), (32, 8), (40, 8)] {
        entry[at..at + 8].copy_from_slice(&u64::to_le_bytes(number));
    }
    file
}

/// Runs a test with a shell that controls a terminal with 40 columns and 10 rows. The files are
/// those of the example on the page, and some programs in `/bin`.
pub fn with_shell(test: impl FnOnce(&World<'_, '_>, &mut TestShell<'_, '_>)) {
    let root = StandIn::root();
    let notifications = [root.notification(), root.notification()];
    let clients = |number, notification| {
        Clients::new(Root::with_calls(root.client(number)), notification).unwrap()
    };

    let mut tree = BTreeMap::new();
    for folder in ["bin", "bin/folder", "home", "home/work"] {
        tree.insert(folder.into(), None);
    }
    for name in [
        "cat", "print", "code", "hang", "race", "quiet", "ps", "free", "reboot", "test",
    ] {
        tree.insert(format!("bin/{name}"), Some(program()));
    }
    for (path, text) in [
        ("home/a.txt", "one\n"),
        ("home/b c.txt", "two\n"),
        ("home/work/x", ""),
    ] {
        tree.insert(path.into(), Some(text.into()));
    }
    let files = StandIn::new(FileServer {
        clients: clients(FILES, notifications[0]),
        users: Users::new(),
        folders: BTreeMap::from([(number(SHELL), "home".into())]),
        tree,
        open: BTreeMap::new(),
        last_stream: 0,
        refusal: Refusal::default(),
        opened: Vec::new(),
    });
    let mut users = Users::new();
    users.add(number(SHELL), terminal::INPUT).unwrap();
    users.add(number(SHELL), terminal::OUTPUT).unwrap();
    let terminal = StandIn::new(TerminalServer {
        clients: clients(TERMINAL, notifications[1]),
        users,
        screen: Screen::new(40, 10),
        printed: String::new(),
        keys: VecDeque::new(),
        way: Way::Lines,
        stop: None,
        lines: VecDeque::new(),
        refusal: Refusal::default(),
    });

    let network = Network::new(&root);
    network.add(FILES, name("files"), &files).unwrap();
    network
        .add(TERMINAL, name(TERMINAL_NAME), &terminal)
        .unwrap();
    let world = World {
        root: &root,
        files: &files,
        terminal: &terminal,
        network: &network,
        typed: RefCell::default(),
        ran: RefCell::default(),
        begun: Cell::new(0),
    };
    let stream = |number| {
        Some(start_page::Stream {
            service: name(TERMINAL_NAME),
            number: NonZeroU64::new(number).unwrap(),
        })
    };
    let streams = Streams {
        stdin: stream(terminal::INPUT),
        stdout: stream(terminal::OUTPUT),
        stderr: stream(terminal::OUTPUT),
    };
    let command = Command::new(network.root(SHELL), streams);
    // Each stand-in has its own Notifications, but the shell shows one to both.
    let mut notification = root.notification();
    let mut other = terminal.notification();
    while notification != other {
        if notification.raw() < other.raw() {
            notification = root.notification();
        } else {
            other = terminal.notification();
        }
    }
    let mut shell = Shell::new(&command, notification, Waiter(&world)).unwrap();
    test(&world, &mut shell);
}
