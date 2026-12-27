//! What the shell talks to: small stand-ins for the file server and a terminal, the real server
//! for pipes, and the [tools](crate::tools) that it starts.
//!
//! The rules about who uses which stream are the real ones, from the runtime.
//!
//! **Everything stays until all tests are over,** because a [`Door`] knows the world that knows
//! it. This costs little: the memory of the programs stays anyway.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::NonZeroU64;

use abi::SlotName;
use pipes::{PipeServer, REPLIES};
use protocol::files::{
    self, Details, EntryKind, How, IS_A_FOLDER, LongEntry, MAX_LINKS, Moment, NOT_A_FOLDER, Place,
    Rights, TOO_MANY_LINKS, Thing, What, check_name, check_path,
};
use protocol::keyboard::{Key, KeyCode};
use protocol::memory::{PROGRAM_PAGES, Pages};
use protocol::programs::{self, Permission};
use protocol::start_page::{self, StartPage, Streams, UnixPage};
use protocol::terminal::{self, Mode, Stop, Way};
use protocol::{
    Argument, Error, Failure, Message, Name, ProgramNumber, TypedRequest, pipes as pipe_protocol,
    streams,
};
use runtime::clients::Clients;
use runtime::command::Command;
use runtime::either::Either;
use runtime::files::Files;
use runtime::kernel::Received;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, Reachable, StandIn};
use runtime::users::Users;
use shell::{Shell, Signals};

use crate::tools::{Step, Tool};
use crate::view::Screen;

/// The numbers of the programs that nobody has to start.
const FILES: u64 = 7;
const TERMINAL: u64 = 8;
const PIPES: u64 = 9;
/// The server for pipes that starts when the first one has ended.
const NEW_PIPES: u64 = 10;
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
    /// Its path, or the one that it had.
    path: String,
    /// Its contents, if something else has its path now.
    removed: Option<Vec<u8>>,
    number: u64,
    position: usize,
    how: How,
}

/// What can take the place of something in the tree.
#[derive(Clone, Debug)]
pub enum Content {
    File(Vec<u8>),
    Link(&'static str),
}

/// Something that another program does while the shell runs a line.
#[derive(Clone, Debug)]
pub struct Exchange {
    /// Before which request of the shell to the file server, from 0 on.
    pub after: usize,
    pub path: &'static str,
    pub content: Content,
}

/// A file server with one tree. Paths are written from the top, without `/` at both ends.
pub struct FileServer<C: RootCalls> {
    clients: Clients<(), 16, C>,
    pub users: Users<String>,
    /// The current folder of each program that sees something.
    folders: BTreeMap<ProgramNumber, String>,
    /// The contents of each file, and `None` for a folder.
    pub tree: BTreeMap<String, Option<Vec<u8>>>,
    /// Where each link leads. No path is also in `tree`.
    pub links: BTreeMap<String, String>,
    /// The numbers of everything that somebody has asked about.
    numbers: BTreeMap<String, u64>,
    last_number: u64,
    pub exchange: Option<Exchange>,
    open: BTreeMap<u64, OpenFile>,
    last_stream: u64,
    pub refusal: Refusal,
    /// The request that was refused last.
    pub refused: Option<FilesRequest>,
    /// What was opened, in order.
    pub opened: Vec<(String, How)>,
    /// The bytes from place 120 on of each of these files, as they were at that moment. In a
    /// program, that is its code.
    pub codes: Vec<Vec<u8>>,
    /// How many bytes the shell has read.
    pub bytes_read: usize,
    /// The paths of these requests, as the client has written them.
    pub written: Vec<String>,
    /// The same for all other requests of the shell with a path.
    pub asked: Vec<String>,
}

type FilesRequest = Either<files::Request, streams::Request>;

impl<C: RootCalls> FileServer<C> {
    /// Follows a path from name to name, and through links. `follow` says whether a link at its end
    /// is meant itself.
    fn full(&self, folder: &str, path: &str, follow: bool) -> Result<String, Error> {
        check_path(path.as_bytes()).ok_or(Error::InvalidArgument(Argument::Word1))?;
        let start = if path.starts_with('/') { "" } else { folder };
        let mut names: Vec<&str> = start.split('/').filter(|name| !name.is_empty()).collect();
        let mut rest: VecDeque<&str> = path.split('/').collect();
        let mut links = 0;
        while let Some(name) = rest.pop_front() {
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
            // A `/` at the end leaves an empty name in `rest`. So the target is meant then.
            let is_meant = rest.is_empty() && !follow;
            let Some(target) = self.links.get(&names.join("/")).filter(|_| !is_meant) else {
                continue;
            };
            links += 1;
            if links > MAX_LINKS {
                return Err(TOO_MANY_LINKS);
            }
            check_path(target.as_bytes()).ok_or(Error::NotFound)?;
            names.pop();
            if target.starts_with('/') {
                names.clear();
            }
            for name in target.split('/').rev() {
                rest.push_front(name);
            }
        }
        Ok(names.join("/"))
    }

    /// Returns what is at a path that has been followed.
    fn thing(&self, full: &str) -> Option<Thing> {
        if self.links.contains_key(full) {
            return Some(Thing::Link);
        }
        match self.tree.get(full) {
            _ if full.is_empty() => Some(Thing::Folder),
            Some(Some(_)) => Some(Thing::File),
            Some(None) => Some(Thing::Folder),
            None => None,
        }
    }

    /// Returns whether a path leads to a file or a folder.
    fn kind(&self, full: &str) -> Option<EntryKind> {
        match self.thing(full)? {
            Thing::File => Some(EntryKind::File),
            Thing::Folder => Some(EntryKind::Folder),
            Thing::Link => None,
        }
    }

    /// Returns the number of what is at a path. Those of files in RAM have bit 63 set, and the
    /// others can be the same but for this bit.
    fn number(&mut self, full: &str) -> u64 {
        let Self {
            numbers,
            last_number,
            ..
        } = self;
        let number = *numbers.entry(full.to_owned()).or_insert_with(|| {
            *last_number += 1;
            *last_number
        });
        match place(full) {
            Place::Main | Place::Stick => number,
            Place::Bin | Place::Usr | Place::Tmp => number | 1 << 63,
        }
    }

    /// Puts something else at a path. What was there stays for those who have opened it.
    pub fn put(&mut self, path: &str, content: Content) {
        let old = self.tree.remove(path).flatten();
        self.links.remove(path);
        self.numbers.remove(path);
        for file in self.open.values_mut() {
            if file.path == path && file.removed.is_none() {
                file.removed.clone_from(&old);
            }
        }
        match content {
            Content::File(contents) => drop(self.tree.insert(path.into(), Some(contents))),
            Content::Link(target) => drop(self.links.insert(path.into(), target.into())),
        }
    }

    /// Returns all about something in the tree.
    fn details(&mut self, full: &str) -> Result<Details, Error> {
        let thing = self.thing(full).ok_or(Error::NotFound)?;
        let size = match thing {
            Thing::Link => self.links[full].len(),
            _ => self
                .tree
                .get(full)
                .and_then(Option::as_ref)
                .map_or(0, Vec::len),
        };
        Ok(details(thing, size, self.number(full), full))
    }

    /// Reads a path out of the buffer, and follows it.
    fn path(&mut self, client: ProgramNumber, at: u64, length: u64) -> Result<String, Error> {
        self.path_or_link(client, at, length, true)
    }

    /// Does the same, but a link at the end can be meant itself.
    fn path_or_link(
        &mut self,
        client: ProgramNumber,
        at: u64,
        length: u64,
        follow: bool,
    ) -> Result<String, Error> {
        let path = self.text(client, at, length)?;
        let folder = self.folders.get(&client).ok_or(Error::NotAllowed)?.clone();
        self.full(&folder, &path, follow)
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
        if let Request::LookUp { path }
        | Request::List { path, .. }
        | Request::Entries { path, .. }
        | Request::SetFolder { path } = request
            && client.get() == SHELL
        {
            let path = self.text(client, 0, path)?;
            self.asked.push(path);
        }
        Ok(match request {
            Request::Open { path, how, follow } => {
                let written = self.text(client, 0, path)?;
                if client.get() == SHELL {
                    self.written.push(written.clone());
                }
                let ends_with_slash = written.ends_with('/');
                let full = self.path_or_link(client, 0, path, follow)?;
                match self.thing(&full) {
                    Some(Thing::Folder) => return Err(IS_A_FOLDER),
                    _ if ends_with_slash => return Err(NOT_A_FOLDER),
                    Some(Thing::Link) => return Err(TOO_MANY_LINKS),
                    None if how == How::Read => return Err(Error::NotFound),
                    _ => {}
                }
                let is_fixed = matches!(place(&full), Place::Bin | Place::Usr);
                if how != How::Read && is_fixed {
                    return Err(Error::NotAllowed);
                }
                self.users.check_room(client)?;
                let file = self.tree.entry(full.clone()).or_default();
                let file = file.get_or_insert_default();
                if matches!(how, How::Write { empty: true, .. }) {
                    file.clear();
                }
                let size = file.len() as u64;
                let code = file.iter().skip(120).take(8).copied().collect();
                self.codes.push(code);
                self.last_stream += 1;
                let stream = self.last_stream;
                self.users.add(client, stream)?;
                self.opened.push((full.clone(), how));
                let open = OpenFile {
                    number: self.number(&full),
                    path: full,
                    removed: None,
                    position: 0,
                    how,
                };
                self.open.insert(stream, open);
                Answer::Open { stream, size }
            }
            Request::Entries { path, after } => {
                let folder = self.folder_at(client, 0, path)?;
                let after = self.text(client, path, after)?;
                let start = if folder.is_empty() {
                    folder
                } else {
                    folder + "/"
                };
                let (mut bytes, mut more) = (Vec::new(), false);
                let paths: BTreeSet<String> =
                    self.tree.keys().chain(self.links.keys()).cloned().collect();
                for path in paths {
                    let name = path.strip_prefix(&start);
                    let name = name.and_then(|name| check_name(name.as_bytes()));
                    let Some(name) = name.filter(|name| *name > after.as_str()) else {
                        continue;
                    };
                    let details = self.details(&path)?;
                    let entry = LongEntry {
                        name,
                        thing: details.thing,
                        size: details.size,
                        time: details.time,
                        number: details.number,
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
                Answer::Entries {
                    bytes: bytes.len() as u64,
                    more,
                }
            }
            Request::LookAt { what } => {
                let details = match what {
                    What::Stream(stream) => {
                        self.clients.buffer(client)?;
                        let stream = stream.get();
                        let file = self.open.get(&stream);
                        let file = file.filter(|_| self.users.uses(client, stream));
                        let file = file.ok_or(Error::NotFound)?;
                        let contents = file.removed.as_ref();
                        let contents = contents.or_else(|| self.tree[&file.path].as_ref());
                        let size = contents.map_or(0, Vec::len);
                        details(Thing::File, size, file.number, &file.path)
                    }
                    What::Path { length, follow } => {
                        let length = length.get();
                        let written = self.text(client, 0, length)?;
                        let full = self.path_or_link(client, 0, length, follow)?;
                        if client.get() == SHELL {
                            self.asked.push(written.clone());
                        }
                        let details = self.details(&full)?;
                        if written.ends_with('/') && details.thing == Thing::File {
                            return Err(NOT_A_FOLDER);
                        }
                        details
                    }
                };
                self.clients
                    .buffer(client)?
                    .write(0, &details.to_bytes())
                    .unwrap();
                Answer::LookAt
            }
            Request::LookUp { path } => {
                let ends_with_slash = self.text(client, 0, path)?.ends_with('/');
                let full = self.path(client, 0, path)?;
                let kind = self.kind(&full).ok_or(Error::NotFound)?;
                if ends_with_slash && kind == EntryKind::File {
                    return Err(NOT_A_FOLDER);
                }
                let size = self
                    .tree
                    .get(&full)
                    .and_then(Option::as_ref)
                    .map_or(0, Vec::len);
                Answer::LookUp {
                    kind,
                    size: size as u64,
                    time: 0,
                    number: NonZeroU64::new(self.number(&full)).unwrap(),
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
                self.users.let_into(client, program, folder, |_| Ok(true))?;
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
        let Self {
            users, open, tree, ..
        } = self;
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
                let contents = file.removed.as_ref();
                let contents = contents.unwrap_or_else(|| tree[&file.path].as_ref().unwrap());
                let rest = &contents[file.position.min(contents.len())..];
                let count = rest.len().min(usize::try_from(most).unwrap());
                buffer.write(0, &rest[..count]).unwrap();
                file.position += count;
                if client.get() == SHELL {
                    self.bytes_read += count;
                }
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
                let contents = match &mut file.removed {
                    Some(contents) => contents,
                    None => tree.get_mut(&file.path).unwrap().as_mut().unwrap(),
                };
                if matches!(file.how, How::Write { append: true, .. }) {
                    file.position = contents.len();
                }
                let end = file.position + bytes.len();
                contents.resize(contents.len().max(end), 0);
                contents[file.position..end].copy_from_slice(&bytes);
                file.position = end;
                Answer::Write { count }
            }
            Request::Close { stream } => {
                users.close(client, stream, |ended| drop(open.remove(&ended)))?;
                Answer::Close
            }
            Request::Admit { stream, program } => {
                users.let_in(client, program, stream, |_| Ok(true))?;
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
        if let Err(error) = self.refusal.check(&request) {
            self.refused = Some(request);
            return Err(error);
        }
        let client = call.client();
        if client.get() == SHELL
            && let Some(mut exchange) = self.exchange.take()
        {
            if let Some(after) = exchange.after.checked_sub(1) {
                exchange.after = after;
                self.exchange = Some(exchange);
            } else {
                self.put(exchange.path, exchange.content);
            }
        }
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

/// Returns the place of a path that has been followed.
fn place(full: &str) -> Place {
    match full.split('/').next() {
        Some("bin") => Place::Bin,
        Some("usr") => Place::Usr,
        Some("tmp") => Place::Tmp,
        Some("usb") => Place::Stick,
        _ => Place::Main,
    }
}

/// Returns all about something at this path.
fn details(thing: Thing, size: usize, number: u64, full: &str) -> Details {
    let place = place(full);
    Details {
        thing,
        size: size as u64,
        time: Moment::default(),
        number,
        place,
        may_change: !matches!(place, Place::Bin | Place::Usr),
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
    /// What the shell has heard of that, in order.
    pub stops: Vec<Stop>,
    /// The mode, and the number that belongs to it.
    pub mode: (Mode, u64),
    /// The group in front.
    pub front: Option<ProgramNumber>,
    /// Lines that somebody has typed for a program.
    pub lines: VecDeque<String>,
    pub refusal: Refusal,
    /// The request that was refused last.
    pub refused: Option<TerminalRequest>,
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
                self.users.let_in(client, program, stream, |_| Ok(true))?;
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
        if let Err(error) = self.refusal.check(&request) {
            self.refused = Some(request);
            return Err(error);
        }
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
                let stop = self.stop.take();
                self.stops.extend(stop);
                Answer::NextStop { stop }
            }
            Either::First(
                Request::SetMode { .. }
                | Request::Mode
                | Request::SetFront { .. }
                | Request::Front
                | Request::Forget,
            ) if !(self.users.uses(client, terminal::INPUT)
                || self.users.uses(client, terminal::OUTPUT)) =>
            {
                return Err(Error::NotAllowed);
            }
            Either::First(Request::SetMode { mode, number }) => {
                self.mode = (mode, number);
                Answer::SetMode
            }
            Either::First(Request::Mode) => {
                let (mode, number) = self.mode;
                Answer::Mode { mode, number }
            }
            Either::First(Request::SetFront { group }) => {
                self.front = group;
                Answer::SetFront
            }
            Either::First(Request::Front) => Answer::Front { group: self.front },
            Either::First(Request::Size) => Answer::Size(self.screen.size()),
            Either::First(request) => panic!("the shell does not need {request:?}"),
        };
        Ok(Outcome::Answer(Either::First(answer)))
    }

    fn signal(&mut self, _: u64, _: &mut runtime::server::Context<'_, TerminalRequest>) {
        let Self { clients, users, .. } = self;
        clients.forget_ended(|client, ()| {
            users.forget(client, |_| {});
        });
    }
}

/// The servers use the root program without any detour.
type Direct<'a> = Client<'a, RootStandIn>;

/// The server for pipes.
pub type Pipes<'a> = PipeServer<Direct<'a>>;

/// The way to a server. Whenever the shell goes through it, the tools can run for a moment, as
/// they do in Hyle while the shell waits for an answer.
struct Door {
    server: &'static dyn Reachable,
    world: OnceCell<&'static World<'static, 'static>>,
    /// What the server for pipes refuses to the shell. The other two do that themselves.
    refusal: RefCell<Refusal>,
    /// After how many requests of the shell the server ends. With `true`, a new one takes its
    /// place at once, as `init` does it.
    end: Cell<Option<(usize, bool)>>,
}

impl Door {
    fn new(server: &'static dyn Reachable) -> &'static Self {
        Box::leak(Box::new(Self {
            server,
            world: OnceCell::new(),
            refusal: RefCell::default(),
            end: Cell::new(None),
        }))
    }
}

impl Reachable for Door {
    fn call(
        &self,
        client: ProgramNumber,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        if client.get() == SHELL {
            if let Some(world) = self.world.get() {
                world.run_meanwhile();
                if let Some((count, has_new)) = self.end.get() {
                    self.end
                        .set(count.checked_sub(1).map(|count| (count, has_new)));
                    if count == 0 {
                        world.end_pipes(has_new);
                        // As the kernel answers when the Endpoint is gone.
                        return Err(abi::Error::EmptySlot);
                    }
                }
            }
            type PipesRequest = Either<pipe_protocol::Request, streams::Request>;
            let decoded = PipesRequest::decode(&request);
            if let Err(error) = decoded.map_or(Ok(()), |one| self.refusal.borrow_mut().check(&one))
            {
                let Message { label, words, .. } = error.encode();
                return Ok(Received {
                    badge: 0,
                    label,
                    words,
                    has_capability: false,
                    is_signal: false,
                });
            }
        }
        let received = self.server.call(client, request, target);
        if let (SHELL, Some(world), Ok(terminal::Request::SetFront { group })) = (
            client.get(),
            self.world.get(),
            terminal::Request::decode(&request),
        ) {
            let count = world.root.server().requests().len();
            world.fronts.borrow_mut().push((count, group));
        }
        received
    }

    fn tell_of_ends(&self) {
        self.server.tell_of_ends();
    }
}

/// Which tool goes on when several can.
#[derive(Clone, Debug)]
pub enum Schedule {
    /// The first one in this list that can. A number is the place in the pipeline, from 0 on.
    /// Those that are not in it come last. The shell hears at once if one has ended.
    Order(Vec<usize>),
    /// Any, by a row of random numbers. The tools also run while the shell starts others, and
    /// several can end before the shell hears of it.
    Random(u64),
}

/// Everything around the shell.
pub struct World<'w, 'a> {
    pub root: &'a StandIn<RootStandIn>,
    pub files: &'a StandIn<FileServer<Direct<'a>>>,
    pub terminal: &'a StandIn<TerminalServer<Direct<'a>>>,
    /// The server for pipes, and how many there have been before it.
    pub pipes: Cell<(usize, &'a StandIn<Pipes<'a>, REPLIES>)>,
    network: &'w Network<'a>,
    pipes_door: &'a Door,
    /// What somebody types, in pieces. Each piece comes when the shell waits for keys.
    typed: RefCell<VecDeque<Vec<Key>>>,
    /// All programs that have run, with their words.
    pub ran: RefCell<Vec<Ran>>,
    /// The tools that run.
    tools: RefCell<Vec<Tool<'w, 'a>>>,
    pub schedule: RefCell<Schedule>,
    /// The keys that somebody presses, each after so many more steps of tools. If all tools wait,
    /// the next one comes at once.
    pub presses: RefCell<VecDeque<(usize, Stop)>>,
    /// Whether a program has ended since the shell has waited for the last time. Then its
    /// Notification has a signal, and the next `wait` returns at once.
    has_ended: Cell<bool>,
    /// Which groups the shell has put in front, and how many requests the root program had got
    /// before.
    pub fronts: RefCell<Vec<(usize, Option<ProgramNumber>)>>,
    /// How many requests to the root program have been looked at.
    seen: Cell<usize>,
}

/// A program that has run.
#[derive(Clone, Debug)]
pub struct Ran {
    pub words: Vec<String>,
    pub streams: Streams,
    pub services: Vec<(Name, Permission)>,
    /// Its current folder, as the file server tells it.
    pub folder: String,
    /// Whether it had its mark when it began.
    pub is_untrusted: bool,
    pub number: u64,
    /// The first bytes of its code. See [`program_with`].
    pub code: [u8; 8],
    /// Whether it could look at others.
    pub inspects: bool,
    /// Whether it had the permission `copies`.
    pub has_copies: bool,
    /// Whether it was a user of the two streams of the terminal.
    pub at_terminal: [bool; 2],
    /// Its start page, if that has version 2.
    pub unix: Option<UnixPage<'static>>,
}

/// The shell in a test.
pub type TestShell<'w, 'a> = Shell<'w, Node<'w, 'a>, Waiter<'w, 'a>>;

/// Lets something happen while the shell waits.
pub struct Waiter<'w, 'a>(&'w World<'w, 'a>);

impl Signals for Waiter<'_, '_> {
    fn wait(&mut self) -> Result<(), Failure> {
        let world = self.0;
        let has_tools = world.has_tools();
        if world.has_ended.take() {
            return Ok(());
        }
        if has_tools {
            world.run_until_a_signal();
            return Ok(());
        }
        // Nobody runs, so the shell waits for keys. If nobody types any more, the test is over.
        let keys = world.typed.borrow_mut().pop_front().ok_or(Error::Gone)?;
        world.terminal.server().keys.extend(keys);
        Ok(())
    }
}

impl World<'static, 'static> {
    /// Ends the server for pipes.
    fn end_pipes(&'static self, has_new: bool) {
        self.network.end(PIPES);
        let (count, _) = self.pipes.get();
        let server = start_pipes(self.root, NEW_PIPES);
        self.pipes.set((count + 1, server));
        if has_new {
            let door = Door::new(server);
            assert!(door.world.set(self).is_ok());
            self.network.add(NEW_PIPES, name("pipes"), door).unwrap();
        }
    }
}

/// Starts a server for pipes. Nobody can find it yet.
fn start_pipes(
    root: &'static StandIn<RootStandIn>,
    number: u64,
) -> &'static StandIn<Pipes<'static>, REPLIES> {
    let calls = Root::with_calls(root.client(number));
    let server = PipeServer::new(calls, root.notification()).unwrap();
    keep(StandIn::with_replies(server))
}

impl<'w, 'a> World<'w, 'a> {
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

    /// Lets somebody press these keys, each one when all programs wait.
    pub fn press(&self, stops: &[Stop]) {
        let mut presses = self.presses.borrow_mut();
        presses.extend(stops.iter().map(|stop| (usize::MAX, *stop)));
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

    /// Refuses a request of the shell to the server for pipes.
    pub fn refuse_pipes(&self, refusal: Refusal) {
        *self.pipes_door.refusal.borrow_mut() = refusal;
    }

    /// Returns whether [`refuse_pipes`](Self::refuse_pipes) has happened.
    pub fn has_refused_pipes(&self) -> bool {
        self.pipes_door.refusal.borrow().is_over()
    }

    /// Lets the server for pipes end after so many requests of the shell, and perhaps a new one
    /// start.
    pub fn end_pipes_after(&self, count: usize, has_new: bool) {
        self.pipes_door.end.set(Some((count, has_new)));
    }

    /// Returns whether [`end_pipes_after`](Self::end_pipes_after) has happened.
    pub fn have_pipes_ended(&self) -> bool {
        self.pipes_door.end.get().is_none()
    }

    /// Looks at what the shell has asked the root program since the last time: lets new programs
    /// begin, and forgets those that were stopped. Returns whether a tool runs.
    fn has_tools(&self) -> bool {
        let requests = self.root.server().requests()[self.seen.get()..].to_vec();
        self.seen.set(self.seen.get() + requests.len());
        let stopped: Vec<u64> = requests
            .iter()
            .filter_map(|(client, request)| match request {
                Either::Second(programs::Request::Stop { program }) if client.get() == SHELL => {
                    Some(*program)
                }
                _ => None,
            })
            .collect();
        for (client, request) in requests {
            if let Either::Second(programs::Request::Begin {
                program, argument, ..
            }) = request
                // A tool can begin others itself. They do nothing.
                && client.get() == SHELL
                // Otherwise it has not even begun, or was stopped before its first step.
                && !stopped.contains(&program)
            {
                if self.runs(number(program)) {
                    self.begin(number(program), argument);
                } else {
                    // See `RootStandIn::end_at_begin`.
                    self.tell_of_end(program);
                }
            }
        }
        for program in stopped {
            let mut tools = self.tools.borrow_mut();
            tools.retain(|tool| tool.number() != program);
            drop(tools);
            self.tell_of_end(program);
        }
        self.forget_signalled();
        !self.tools.borrow().is_empty()
    }

    /// Forgets the tools that a signal has ended.
    fn forget_signalled(&self) {
        let mut ended = Vec::new();
        self.tools.borrow_mut().retain(|tool| {
            let runs = self.runs(number(tool.number()));
            if !runs {
                ended.push(tool.number());
            }
            runs
        });
        for program in ended {
            self.has_ended.set(true);
            self.tell_of_end(program);
        }
    }

    /// Returns whether a program that the shell has started has not ended yet. The root program
    /// frees the memory of those that have.
    fn runs(&self, program: ProgramNumber) -> bool {
        self.root.server().page(program, CODE).is_some()
    }

    /// Reads the start page of a program, and lets it run.
    fn begin(&self, number: ProgramNumber, address: u64) {
        let mut bytes = Vec::new();
        let mut at = address;
        while let Some((page, _)) = self.root.server().page(number, at) {
            bytes.extend(page);
            at += 4096;
        }
        let used = StartPage::used_size(bytes.first_chunk().unwrap()).unwrap();
        // The rest of the last Page has to be full of zeros.
        assert!(bytes[used..].iter().all(|byte| *byte == 0));
        bytes.truncate(used);
        let bytes: &'static [u8] = Vec::leak(bytes);
        let page = StartPage::read(bytes).unwrap();
        let words: Vec<String> = page.words().map(String::from).collect();
        let root = self.root.server();
        let inspects = root.requests().iter().any(|(_, request)| {
            matches!(request, Either::Second(programs::Request::AllowInspect { program })
                if *program == number.get())
        });
        let mut ran = Ran {
            words: words.clone(),
            streams: page.streams(),
            services: root.names(number).to_vec(),
            folder: String::new(),
            is_untrusted: root.is_untrusted(number),
            number: number.get(),
            code: *root.page(number, CODE).unwrap().0.first_chunk().unwrap(),
            inspects,
            has_copies: root.has_copies(number),
            at_terminal: [false; 2],
            unix: UnixPage::read(bytes),
        };
        drop(root);
        let command = Command::new(self.network.root(number.get()), page.streams());
        // `quiet` asks nobody for anything.
        if !words[0].ends_with("quiet") {
            let files = Files::new(command.link(name("files")).unwrap());
            // One of the requests can be refused in a test. A real program would complain.
            ran.folder = files.folder().unwrap_or_default();
            // Any request lets it use what it was admitted to.
            let _ = self
                .terminal
                .client(number.get())
                .ask(terminal::Request::Size);
            let terminal = self.terminal.server();
            ran.at_terminal =
                [terminal::INPUT, terminal::OUTPUT].map(|one| terminal.users.uses(number, one));
        }
        self.ran.borrow_mut().push(ran);
        let mut tools = self.tools.borrow_mut();
        let place = tools.last().map_or(0, |last| last.place + 1);
        tools.push(Tool::new(number.get(), place, command, words));
    }

    /// Lets one tool do one step. Returns whether one has ended, or `None` if all of them wait.
    fn step(&self) -> Option<bool> {
        let mut tools = std::mem::take(&mut *self.tools.borrow_mut());
        let mut order: Vec<usize> = (0..tools.len()).collect();
        match &mut *self.schedule.borrow_mut() {
            Schedule::Order(places) => order.sort_by_key(|index| {
                let place = tools[*index].place;
                places
                    .iter()
                    .position(|one| *one == place)
                    .unwrap_or(place + 100)
            }),
            Schedule::Random(state) => {
                for index in (1..order.len()).rev() {
                    order.swap(index, random(state, index + 1));
                }
            }
        }
        // Those that sleep end only when all others wait.
        order.sort_by_key(|index| tools[*index].sleeps());
        let mut result = None;
        for index in order {
            match tools[index].step(self) {
                Step::Waits => continue,
                Step::Moved => result = Some(false),
                Step::Ended(code) => {
                    self.end(number(tools.remove(index).number()), code);
                    result = Some(true);
                }
            }
            break;
        }
        *self.tools.borrow_mut() = tools;
        let mut presses = self.presses.borrow_mut();
        if let Some((steps, stop)) = presses.pop_front() {
            if steps == 0 || result.is_none() {
                self.terminal.server().stop = Some(stop);
            } else {
                presses.push_front((steps - 1, stop));
            }
        }
        result
    }

    /// Lets the tools run until the shell gets a signal: one has ended, or somebody has pressed
    /// Ctrl+C or Ctrl+\.
    fn run_until_a_signal(&self) {
        loop {
            let result = self.step();
            if self.terminal.server().stop.is_some() {
                return;
            }
            match result {
                Some(true) => {
                    self.run_meanwhile();
                    self.has_ended.set(false);
                    return;
                }
                Some(false) => {}
                None => {
                    let waiting = self.tools.borrow();
                    let waiting: Vec<_> = waiting.iter().map(Tool::name).collect();
                    panic!("these wait for ever: {waiting:?}");
                }
            }
        }
    }

    /// Lets the tools do some steps, or none.
    fn run_meanwhile(&self) {
        let steps = match &mut *self.schedule.borrow_mut() {
            Schedule::Order(_) => return,
            Schedule::Random(state) => random(state, 4),
        };
        for _ in 0..steps {
            if self.has_tools() {
                self.step();
            }
        }
    }

    /// Ends a program, and lets everybody hear of it.
    fn end(&self, program: ProgramNumber, code: u64) {
        let client = self.root.client(program.get());
        client.begin(programs::Request::Exit { code });
        // Once more, because a test can have let this request fail. Otherwise nothing happens.
        client.begin(programs::Request::Exit { code });
        self.has_ended.set(true);
        self.tell_of_end(program.get());
    }

    /// Lets the servers hear that a program has ended.
    fn tell_of_end(&self, program: u64) {
        let (_, pipes) = self.pipes.get();
        pipes.client(program).end();
        self.network.end(program);
    }

    /// Checks that nothing is left of the programs that the shell has started, apart from what
    /// they have done to files. To be called while the shell runs no program.
    pub fn check_nothing_is_left(&self) {
        // The servers hear of a program that was stopped, too.
        assert!(!self.has_tools(), "a tool is left");
        assert_eq!(self.root.server().created(), 0, "a program is left");
        let watched = self.root.server().watched(number(SHELL));
        assert_eq!(watched, [], "the shell still watches a program");
        for program in 1_000..1_400 {
            let program = number(program);
            let files = self.files.server().users.has_waiting(program);
            let terminal = self.terminal.server().users.has_waiting(program);
            assert_eq!((files, terminal), (false, false), "admissions are left");
        }
        let server = self.files.server();
        assert_eq!(server.open_files(), [""; 0], "a stream is left");
        drop(server);
        self.check_no_pipe_is_left();
        self.check_terminal();
    }

    /// "After each line, the shell sets the usual mode of the terminal again, and puts no group in
    /// front."
    fn check_terminal(&self) {
        use terminal::Request::{SetFront, SetMode};
        let server = self.terminal.server();
        // Then it cannot do that.
        if let Some(Either::First(SetMode { .. } | SetFront { .. })) = server.refused {
            return;
        }
        assert_eq!(server.mode, (Mode::default(), 0), "the mode is unusual");
        assert_eq!(server.front, None, "a group is in front");
    }

    /// Checks that the server for pipes has no pipe. An admission counts as a user, so there is
    /// none of those either.
    fn check_no_pipe_is_left(&self) {
        for server in [PIPES, NEW_PIPES] {
            let server = Root::with_calls(self.root.client(server));
            // The memory of a pipe counts, and so does a buffer.
            let used = server.usage().map(|usage| usage.used);
            assert!(
                matches!(used, Ok(PROGRAM_PAGES) | Err(Failure::Error(Error::Gone))),
                "a pipe is left: {used:?}"
            );
        }
    }
}

/// Returns a random number below `end`.
fn random(state: &mut u64, end: usize) -> usize {
    // A random number generator of the kind xorshift.
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 32) as usize % end
}

/// Where the code of all programs is.
const CODE: u64 = 0x40_0000;

/// Makes a program whose code begins with this byte, to tell it from others.
pub fn program_with(code: u8) -> Vec<u8> {
    let mut file = program();
    file[120] = code;
    file
}

/// Makes the same as a Unix program, which has the number 72 in byte 7.
pub fn unix_with(code: u8) -> Vec<u8> {
    let mut file = program_with(code);
    file[7] = 72;
    file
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
    let root = keep(StandIn::root());
    let notifications = [root.notification(), root.notification()];
    let clients = |number, notification| {
        Clients::new(Root::with_calls(root.client(number)), notification).unwrap()
    };

    let mut tree = BTreeMap::new();
    for folder in ["bin", "bin/folder", "home", "home/work"] {
        tree.insert(folder.into(), None);
    }
    for name in [
        "cat", "print", "code", "hang", "race", "quiet", "ps", "free", "reboot", "shutdown", "log",
        "test", "echo", "lines", "take", "many", "flood", "sleep", "stay",
    ] {
        tree.insert(format!("bin/{name}"), Some(program()));
    }
    for folder in ["tmp", "usr", "usr/bin"] {
        tree.insert(folder.into(), None);
    }
    for name in [
        "u-cat", "u-code", "u-flood", "u-lines", "u-sleep", "u-take", "u-print", "u-quiet",
        "u-wait", "u-catch", "u-family", "u-job", "u-gone", "u-front", "u-raw",
    ] {
        tree.insert(format!("usr/bin/{name}"), Some(unix_with(0)));
    }
    for (path, text) in [
        ("home/a.txt", "one\n"),
        ("home/b c.txt", "two\n"),
        ("home/work/x", ""),
    ] {
        tree.insert(path.into(), Some(text.into()));
    }
    let files = keep(StandIn::new(FileServer {
        clients: clients(FILES, notifications[0]),
        users: Users::new(),
        folders: BTreeMap::from([(number(SHELL), "home".into())]),
        tree,
        links: BTreeMap::new(),
        numbers: BTreeMap::new(),
        last_number: 0,
        exchange: None,
        open: BTreeMap::new(),
        last_stream: 0,
        refusal: Refusal::default(),
        refused: None,
        opened: Vec::new(),
        codes: Vec::new(),
        bytes_read: 0,
        written: Vec::new(),
        asked: Vec::new(),
    }));
    let mut users = Users::new();
    users.add(number(SHELL), terminal::INPUT).unwrap();
    users.add(number(SHELL), terminal::OUTPUT).unwrap();
    let terminal = keep(StandIn::new(TerminalServer {
        clients: clients(TERMINAL, notifications[1]),
        users,
        screen: Screen::new(40, 10),
        printed: String::new(),
        keys: VecDeque::new(),
        way: Way::Lines,
        stop: None,
        stops: Vec::new(),
        mode: (Mode::default(), 0),
        front: None,
        lines: VecDeque::new(),
        refusal: Refusal::default(),
        refused: None,
    }));
    let pipes = start_pipes(root, PIPES);

    let network = keep(Network::new(root));
    let doors = [Door::new(files), Door::new(terminal), Door::new(pipes)];
    let services = [
        (FILES, "files"),
        (TERMINAL, TERMINAL_NAME),
        (PIPES, "pipes"),
    ];
    for (door, (number, service)) in doors.into_iter().zip(services) {
        network.add(number, name(service), door).unwrap();
    }
    let world = keep(World {
        root,
        files,
        terminal,
        pipes: Cell::new((0, pipes)),
        network,
        pipes_door: doors[2],
        typed: RefCell::default(),
        ran: RefCell::default(),
        tools: RefCell::default(),
        schedule: RefCell::new(Schedule::Order(Vec::new())),
        presses: RefCell::default(),
        has_ended: Cell::new(false),
        fronts: RefCell::default(),
        seen: Cell::new(0),
    });
    for door in doors {
        assert!(door.world.set(world).is_ok());
    }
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
    let command = keep(Command::new(network.root(SHELL), streams));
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
    let mut shell = Shell::new(command, notification, Waiter(world)).unwrap();
    test(world, &mut shell);
}

/// Keeps something until all tests are over.
fn keep<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}
