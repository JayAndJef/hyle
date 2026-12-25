//! A stand-in for the file server: a list of paths, with the requests of `docs/spec/files.md`.
//!
//! It is short and slow. `world.rs` is the only other file that knows it, so the real server
//! can take its place there.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::rc::Rc;

use abi::SlotName;
use protocol::files::{
    self, Answer, BUFFER_PAGES, Create, Entry, EntryKind, FULL, How, IS_A_FOLDER, MAX_FROM_TOP,
    NOT_A_FOLDER, NOT_EMPTY, PATH_TOO_LONG, Request, Rights, check_path,
};
use protocol::memory::Pages;
use protocol::streams::{self, Direction, Kind};
use protocol::{Argument, Error, ProgramNumber};
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};
use runtime::users::Users;

/// The bytes of a file. A stream keeps them, also if the file is removed.
type Bytes = Rc<RefCell<Vec<u8>>>;

/// A file, or a folder without bytes.
struct Node {
    number: NonZeroU64,
    time: u64,
    bytes: Option<Bytes>,
}

/// What a program sees.
#[derive(Clone)]
struct View {
    top: String,
    current: String,
    can_write: bool,
}

struct Open {
    number: NonZeroU64,
    bytes: Bytes,
    how: How,
    position: usize,
}

pub struct FilesOnPaper<C: RootCalls> {
    clients: Clients<Option<View>, 64, C>,
    users: Users<View>,
    /// Every file and folder, by its whole path. That of the top is empty.
    nodes: BTreeMap<String, Node>,
    streams: BTreeMap<u64, Open>,
    count: u64,
    /// How many Pages there are for files.
    limit: usize,
    /// The time of everything that is made.
    time: u64,
}

const fn wrong<T>(argument: Argument) -> Result<T, Error> {
    Err(Error::InvalidArgument(argument))
}

const fn kind(node: &Node) -> EntryKind {
    if node.bytes.is_some() {
        EntryKind::File
    } else {
        EntryKind::Folder
    }
}

fn size(node: &Node) -> u64 {
    let bytes = node.bytes.as_ref();
    bytes.map_or(0, |bytes| bytes.borrow().len() as u64)
}

/// Returns whether `path` is `folder`, or lies in it.
fn lies_in(path: &str, folder: &str) -> bool {
    let rest = path.strip_prefix(folder);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl<C: RootCalls> FilesOnPaper<C> {
    pub fn new(root: Root<C>, notification: SlotName, limit: usize, time: u64) -> Self {
        let mut server = Self {
            clients: Clients::new(root, notification).unwrap(),
            users: Users::new(),
            nodes: BTreeMap::new(),
            streams: BTreeMap::new(),
            count: 0,
            limit,
            time,
        };
        for folder in ["", "/bin", "/home"] {
            server.make(folder.into(), None);
        }
        server
    }

    fn make(&mut self, path: String, bytes: Option<Bytes>) {
        self.count += 1;
        let node = Node {
            number: NonZeroU64::new(self.count).unwrap(),
            time: self.time,
            bytes,
        };
        self.nodes.insert(path, node);
    }

    fn free(&self) -> usize {
        let mut used = 0;
        for node in self.nodes.values() {
            used += 1 + (size(node) as usize).div_ceil(4096);
        }
        self.limit.saturating_sub(used)
    }

    /// Reads a text from the buffer, and follows it as a path. Returns the whole path.
    fn follow(
        &mut self,
        client: ProgramNumber,
        (from, length): (u64, u64),
        argument: Argument,
    ) -> Result<(View, String, bool), Error> {
        let buffer = self.clients.buffer(client)?;
        if length > 1_024 {
            return wrong(argument);
        }
        let mut bytes = vec![0; length as usize];
        buffer.read(from, &mut bytes).unwrap();
        let Some(path) = check_path(&bytes) else {
            return wrong(argument);
        };
        let view = self.view(client)?;
        let start = if path.starts_with('/') {
            &view.top
        } else {
            &view.current
        };
        let mut whole = start.clone();
        for part in path.split('/').filter(|part| !part.is_empty()) {
            // Everything before this part must be a folder.
            match self.nodes.get(&whole) {
                None => return Err(Error::NotFound),
                Some(node) if node.bytes.is_some() => return Err(NOT_A_FOLDER),
                Some(_) => {}
            }
            match part {
                "." => {}
                ".." if whole == view.top => {}
                ".." => whole.truncate(whole.rfind('/').unwrap()),
                name => whole = format!("{whole}/{name}"),
            }
        }
        if whole.len() > MAX_FROM_TOP {
            return Err(PATH_TOO_LONG);
        }
        Ok((view, whole, path.ends_with('/')))
    }

    fn view(&mut self, client: ProgramNumber) -> Result<View, Error> {
        let whole = View {
            top: String::new(),
            current: String::new(),
            can_write: true,
        };
        let view = self.clients.find_or_add(client)?.clone();
        view.or_else(|| (client == ProgramNumber::INIT).then_some(whole))
            .ok_or(Error::NotAllowed)
    }

    /// Returns what a path leads to, if it exists.
    fn find(&self, path: &str, ends_with_slash: bool) -> Result<&Node, Error> {
        let node = self.nodes.get(path).ok_or(Error::NotFound)?;
        if ends_with_slash && node.bytes.is_some() {
            return Err(NOT_A_FOLDER);
        }
        Ok(node)
    }

    fn check_change(client: ProgramNumber, view: &View, path: &str) -> Result<(), Error> {
        let is_kept = lies_in(path, "/bin") && client != ProgramNumber::INIT;
        if view.can_write && !is_kept {
            Ok(())
        } else {
            Err(Error::NotAllowed)
        }
    }

    fn files(&mut self, client: ProgramNumber, request: Request) -> Result<Answer, Error> {
        Ok(match request {
            Request::Describe => Answer::Describe {
                version: files::VERSION,
            },
            Request::Buffer => {
                let pages = Pages::new(BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::Open { path, how } => {
                let (view, path, slash) = self.follow(client, (0, path), Argument::Word1)?;
                self.open(client, &view, path, slash, how)?
            }
            Request::List {
                path: path_length,
                after,
            } => {
                let (_, path, slash) = self.follow(client, (0, path_length), Argument::Word1)?;
                let buffer = self.clients.buffer(client)?;
                let mut last = vec![0; after as usize];
                buffer.read(path_length, &mut last).unwrap();
                let last = String::from_utf8(last).unwrap();
                if self.find(&path, slash)?.bytes.is_some() {
                    return Err(NOT_A_FOLDER);
                }
                self.list(client, &path, &last)?
            }
            Request::MakeFolder { path } => {
                let (view, path, _) = self.follow(client, (0, path), Argument::Word1)?;
                if self.nodes.contains_key(&path) {
                    return Err(Error::AlreadyExists);
                }
                Self::check_change(client, &view, &path)?;
                if self.free() == 0 {
                    return Err(FULL);
                }
                self.make(path, None);
                Answer::MakeFolder
            }
            Request::Remove { path, kind: wanted } => {
                let (view, path, slash) = self.follow(client, (0, path), Argument::Word1)?;
                let found = kind(self.find(&path, slash)?);
                match (wanted, found) {
                    (EntryKind::File, EntryKind::Folder) => return Err(IS_A_FOLDER),
                    (EntryKind::Folder, EntryKind::File) => return Err(NOT_A_FOLDER),
                    _ => {}
                }
                if path == view.top || path == "/home" {
                    return Err(Error::NotAllowed);
                }
                Self::check_change(client, &view, &path)?;
                if self
                    .nodes
                    .keys()
                    .any(|other| *other != path && lies_in(other, &path))
                {
                    return Err(NOT_EMPTY);
                }
                self.nodes.remove(&path);
                Answer::Remove
            }
            Request::Rename { old, new } => {
                let (view, from, from_slash) = self.follow(client, (0, old), Argument::Word1)?;
                let (_, to, to_slash) = self.follow(client, (old, new), Argument::Word2)?;
                self.rename(client, &view, (&from, from_slash), (&to, to_slash))?;
                Answer::Rename
            }
            Request::LookUp { path } => {
                let (_, path, slash) = self.follow(client, (0, path), Argument::Word1)?;
                let node = self.find(&path, slash)?;
                Answer::LookUp {
                    kind: kind(node),
                    size: size(node),
                    time: node.time,
                    number: node.number,
                }
            }
            Request::AdmitTo {
                program,
                top,
                current,
                rights,
            } => {
                let (_, first, _) = self.follow(client, (0, top), Argument::Word2)?;
                let (_, second, _) = self.follow(client, (top, current), Argument::Word3)?;
                let view = View {
                    top: first,
                    current: second,
                    can_write: rights == Rights::ReadWrite,
                };
                self.users.let_into(client, program, view)?;
                Answer::AdmitTo
            }
            Request::SetFolder { path } => {
                let (view, path, slash) = self.follow(client, (0, path), Argument::Word1)?;
                if self.find(&path, slash)?.bytes.is_some() {
                    return Err(NOT_A_FOLDER);
                }
                *self.clients.find_or_add(client)? = Some(View {
                    current: path,
                    ..view
                });
                Answer::SetFolder
            }
            Request::Folder => {
                let view = self.view(client)?;
                let path = view.current.strip_prefix(&view.top).unwrap();
                let path = if path.is_empty() { "/" } else { path };
                let buffer = self.clients.buffer(client)?;
                buffer.write(0, path.as_bytes()).unwrap();
                Answer::Folder {
                    path: path.len() as u64,
                }
            }
            Request::Space => Answer::Space {
                pages: self.limit as u64,
                free: self.free() as u64,
            },
            Request::MoveTo { .. } => return Err(Error::UnknownOperation),
        })
    }

    fn open(
        &mut self,
        client: ProgramNumber,
        view: &View,
        path: String,
        slash: bool,
        how: How,
    ) -> Result<Answer, Error> {
        let node = self.nodes.get(&path);
        if node.is_some_and(|node| node.bytes.is_none()) {
            return Err(IS_A_FOLDER);
        }
        if slash {
            return Err(NOT_A_FOLDER);
        }
        let exists = node.is_some();
        if let How::Write { create, .. } = how {
            match create {
                Create::Never if !exists => return Err(Error::NotFound),
                Create::MustBeNew if exists => return Err(Error::AlreadyExists),
                _ => Self::check_change(client, view, &path)?,
            }
        } else if !exists {
            return Err(Error::NotFound);
        }
        self.users.check_room(client)?;
        if !exists {
            if self.free() == 0 {
                return Err(FULL);
            }
            self.make(path.clone(), Some(Bytes::default()));
        }
        let node = self.nodes.get(&path).unwrap();
        let bytes = Rc::clone(node.bytes.as_ref().unwrap());
        if matches!(how, How::Write { empty: true, .. }) {
            bytes.borrow_mut().clear();
        }
        self.count += 1;
        let stream = self.count;
        self.users.add(client, stream)?;
        let size = bytes.borrow().len() as u64;
        let open = Open {
            number: node.number,
            bytes,
            how,
            position: 0,
        };
        self.streams.insert(stream, open);
        Ok(Answer::Open { stream, size })
    }

    fn list(&mut self, client: ProgramNumber, path: &str, last: &str) -> Result<Answer, Error> {
        let mut bytes = vec![0; 1 << 16];
        let mut used = 0;
        let mut more = false;
        for (other, node) in &self.nodes {
            let name = other
                .strip_prefix(path)
                .and_then(|rest| rest.strip_prefix('/'));
            let Some(name) = name.filter(|name| !name.contains('/') && *name > last) else {
                continue;
            };
            let entry = Entry {
                name,
                kind: kind(node),
                size: size(node),
                time: node.time,
            };
            match entry.write_to(&mut bytes[used..]) {
                Some(length) => used += length,
                None => {
                    more = true;
                    break;
                }
            }
        }
        let buffer = self.clients.buffer(client)?;
        buffer.write(0, &bytes[..used]).unwrap();
        Ok(Answer::List {
            bytes: used as u64,
            more,
        })
    }

    fn rename(
        &mut self,
        client: ProgramNumber,
        view: &View,
        (old, old_slash): (&str, bool),
        (new, new_slash): (&str, bool),
    ) -> Result<(), Error> {
        let from = self.find(old, old_slash)?;
        if old == view.top || old == "/home" {
            return Err(Error::NotAllowed);
        }
        Self::check_change(client, view, old)?;
        Self::check_change(client, view, new)?;
        if old == new {
            return Ok(());
        }
        if lies_in(new, old) {
            return wrong(Argument::Word2);
        }
        let from_kind = kind(from);
        let to_kind = self.nodes.get(new).map(kind);
        match (from_kind, to_kind) {
            (EntryKind::File, Some(EntryKind::Folder)) => return Err(IS_A_FOLDER),
            (EntryKind::Folder, Some(EntryKind::File)) => return Err(NOT_A_FOLDER),
            (EntryKind::File, _) if new_slash => return Err(NOT_A_FOLDER),
            _ => {}
        }
        if self
            .nodes
            .keys()
            .any(|other| other != new && lies_in(other, new))
        {
            return Err(NOT_EMPTY);
        }
        let paths: Vec<_> = self
            .nodes
            .keys()
            .filter(|path| lies_in(path, old))
            .cloned()
            .collect();
        for path in paths {
            let node = self.nodes.remove(&path).unwrap();
            self.nodes
                .insert(format!("{new}{}", &path[old.len()..]), node);
        }
        Ok(())
    }

    fn streams(
        &mut self,
        client: ProgramNumber,
        request: streams::Request,
    ) -> Result<streams::Answer, Error> {
        use streams::{Answer, Request};
        let free = self.free();
        let Self {
            clients,
            users,
            streams,
            ..
        } = self;
        Ok(match request {
            Request::Describe => Answer::Describe {
                version: streams::VERSION,
            },
            Request::Buffer => {
                let pages = Pages::new(BUFFER_PAGES).unwrap();
                Answer::Buffer(clients.open_buffer(client, pages)?)
            }
            Request::Read { stream, most } => {
                let buffer = clients.buffer(client)?;
                if most == 0 || most > 1 << 16 {
                    return wrong(Argument::Word2);
                }
                let open = used(users, streams, client, stream)?;
                if !open.how.can_read() {
                    return Err(Error::NotAllowed);
                }
                let bytes = open.bytes.borrow();
                let rest = bytes.get(open.position..).unwrap_or_default();
                let part = &rest[..rest.len().min(most as usize)];
                buffer.write(0, part).unwrap();
                open.position += part.len();
                Answer::Read {
                    count: part.len() as u64,
                }
            }
            Request::Write { stream, count } => {
                let buffer = clients.buffer(client)?;
                if count == 0 || count > 1 << 16 {
                    return wrong(Argument::Word2);
                }
                let open = used(users, streams, client, stream)?;
                if !open.how.can_write() {
                    return Err(Error::NotAllowed);
                }
                let mut bytes = open.bytes.borrow_mut();
                if matches!(open.how, How::Write { append: true, .. }) {
                    open.position = bytes.len();
                }
                let room = (bytes.len().div_ceil(4096) + free) * 4096;
                let count = (count as usize).min(room.saturating_sub(open.position));
                if count == 0 {
                    return Err(FULL);
                }
                let end = open.position + count;
                if bytes.len() < end {
                    bytes.resize(end, 0);
                }
                buffer.read(0, &mut bytes[open.position..end]).unwrap();
                open.position = end;
                Answer::Write {
                    count: count as u64,
                }
            }
            Request::Close { stream } => {
                users.close(client, stream, |ended| drop(streams.remove(&ended)))?;
                Answer::Close
            }
            Request::Admit { stream, program } => {
                users.let_in(client, program, stream)?;
                Answer::Admit
            }
            Request::TakeBack { program } => {
                users.take_back(client, program, |ended| drop(streams.remove(&ended)));
                Answer::TakeBack
            }
            Request::Kind { stream } => {
                let open = used(users, streams, client, stream)?;
                let direction = match (open.how.can_read(), open.how.can_write()) {
                    (true, true) => Direction::Both,
                    (true, false) => Direction::Read,
                    _ => Direction::Write,
                };
                Answer::Kind {
                    kind: Kind::File(open.number),
                    direction,
                }
            }
        })
    }
}

/// Returns a stream if the client uses it.
fn used<'a>(
    users: &Users<View>,
    streams: &'a mut BTreeMap<u64, Open>,
    client: ProgramNumber,
    stream: u64,
) -> Result<&'a mut Open, Error> {
    let open = streams
        .get_mut(&stream)
        .filter(|_| users.uses(client, stream));
    open.ok_or(Error::NotFound)
}

impl<C: RootCalls> Server for FilesOnPaper<C> {
    type Request = Either<Request, streams::Request>;

    fn request(
        &mut self,
        request: Self::Request,
        call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<Either<Answer, streams::Answer>>, Error> {
        let client = call.client();
        let streams = &mut self.streams;
        let ended = |ended| drop(streams.remove(&ended));
        let view = self.users.arrive(client, &mut self.clients, ended)?;
        if view.is_some() {
            *self.clients.find_or_add(client)? = view;
        }
        let answer = match request {
            Either::First(request) => Either::First(self.files(client, request)?),
            Either::Second(request) => Either::Second(self.streams(client, request)?),
        };
        Ok(Outcome::Answer(answer))
    }

    fn signal(&mut self, _: u64, _: &mut Context<'_, Self::Request>) {
        let (users, streams) = (&mut self.users, &mut self.streams);
        self.clients.forget_ended(|client, _| {
            users.forget(client, |ended| drop(streams.remove(&ended)));
        });
    }
}
