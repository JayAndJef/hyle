//! The file server, as `docs/spec/files.md` specifies it: one tree of files and folders, which
//! programs read and write through streams.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call. It carries out each request |
//! | `src/place.rs` | What a program sees, and where its paths lead |
//! | `src/opened.rs` | The streams, with their positions |
//! | `src/store.rs` | The trait `Store`: what the server needs from the part that keeps the files |
//! | `src/joined.rs` | The `Store` that the server uses: `/bin` in RAM, and all others on the disk if there is one |
//! | `src/ram.rs` | A `Store` in RAM |
//! | `src/bytes.rs` | The bytes of one file in RAM |
//! | `src/redox.rs` | A `Store` on a disk with RedoxFS |
//! | `src/cached.rs` | The disk as RedoxFS sees it: with a cache, and with a flush at the right moments |
//! | `src/requests.rs` | Which requests to the disk are in progress |
//! | `src/ahead.rs` | Who reads a file from front to back, and what comes next |
//! | `src/cache.rs` | Copies of blocks |
//! | `src/bin/redox_disk.rs` | The trait `Disk` of RedoxFS, which passes each call to `src/cached.rs` |
//! | `src/blocks.rs` | The trait `Blocks`: what the server needs from a disk |
//! | `src/service.rs` | The disk behind the server `disk` |
//! | `src/memory.rs` | Making sure that memory is left before the server keeps something |
//! | `src/settings.rs` | What `init` can choose |
//! | `src/bin/server.rs` | The program around the server, with the real clock |
//! | `src/tests.rs` | Tests of whole requests, from the inside |
//! | `tests/` | Tests that know only the spec |
//!
//! # Two halves
//!
//! ```text
//! request ── lib.rs ── place.rs ── Store ── joined.rs ─┬─ ram.rs ── bytes.rs
//!              │                     │                   └─ redox.rs ── cached.rs ── Blocks
//!              └────── opened.rs ────┘
//! ```
//!
//! **Left of `Store`** are programs, rights and paths. **Right of it** are only numbers and
//! names, as in "find `a.txt` in folder 7" or "read file 9 from byte 100 on". So the server
//! treats files in RAM and on a disk alike. Each request calls at most one function of `Store`
//! that changes the tree, and that is one transaction on the disk. When a stream ends, its file
//! is released too, and then a file without a name goes.
//!
//! `docs/design/disk-files.md` explains how a change gets to the disk.
//!
//! # Following a path
//!
//! The server remembers the two folders of a program as text. For every request it starts at the
//! top of the tree, walks to the current folder, and from there along the path. So a request
//! takes time by the length of the path, and never by the number of files. If somebody has
//! renamed a folder on the way, the walk ends there, as the spec demands.
//!
//! **Example:** program 31 has the top folder `/home/work`, which is folder 5, and the current
//! folder `/home/work/a`, which is folder 8. It asks for `../x`.
//!
//! | Step | Path so far | Where |
//! |---|---|---|
//! | The current folder | `/home/work/a` | Folder 8 |
//! | `..` | `/home/work` | Folder 5. Another `..` would stay here |
//! | `x` | `/home/work/x` | A file, a folder, or nothing yet |
//!
//! There are no links, so two paths are the same place exactly if their texts from the top of
//! the tree are equal. All comparisons use that, such as whether something lies in `/bin`.
//!
//! # Memory
//!
//! - **`limit` counts Pages for files,** by the rule of the section `space`. The names, streams
//!   and admissions come on top, and so do the buffers of the clients, with 16 Pages each.
//! - **Only the bytes of a file can be large.** They are asked for with `try_reserve`, 4,096 at a
//!   time.
//! - **Everything else is small.** Before the server adds to it, it checks that 256 KiB are free.
//!   Otherwise the request fails with `Full`. So the server does not end because its memory is
//!   used up, also if `limit` promises more than there is. This was tried by hand with a full
//!   heap. No test here does it, because that needs unsafe code.
//! - **The memory of a file that is gone goes to the next file,** and never back to the heap. So
//!   removing takes the same time for each size. The heap would need a step for each free block.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod ahead;
mod blocks;
mod bytes;
mod cache;
mod cached;
mod joined;
mod memory;
mod opened;
mod place;
mod ram;
mod redox;
mod requests;
mod service;
mod settings;
mod store;
#[cfg(test)]
mod tests;

pub use blocks::{BLOCK, Blocks, Broken, DiskSize, MOST, PLACES};
pub use cached::{CachedDisk, RedoxDisk};
pub use redox::{CACHE, DiskFiles, WhyNot};
pub use service::DiskService;
pub use settings::{Mistake, Settings};
pub use store::NoDisk;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use abi::SlotName;
use protocol::files::{
    self, BUFFER_PAGES, Create, Entry, EntryKind, How, IS_A_FOLDER, MAX_CLIENTS, MAX_NAME,
    MAX_PATH, NOT_A_FOLDER, NOT_EMPTY, Rights, check_name, check_path,
};
use protocol::memory::Pages;
use protocol::streams::{self, Kind};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::root::{Root, RootCalls};
use runtime::server::{AnswerTo, Call, Context, Outcome, Server};
use runtime::users::Users;

use joined::Joined;
use opened::Opened;
use place::{HOME, PROGRAMS, Place, View, follow, is_in};
use ram::Ram;
use store::Store;

/// The size of each buffer.
const PAGES: Pages = Pages::new(BUFFER_PAGES).unwrap();

/// The size of a Page in bytes.
const PAGE: usize = 4096;

/// Knows the time.
pub trait Clock {
    /// Returns how many whole seconds have passed since the start of 1970, or 0 if nobody knows.
    fn seconds(&mut self) -> u64;
}

/// What the server keeps for a program, apart from its buffer.
#[derive(Debug, Default)]
struct Client {
    /// What it sees. `None` if its creator has not said anything.
    view: Option<View>,
}

/// The server. `K` is the clock, `C` the kernel, and `S` the files on the
/// disk, or their stand-ins in a test.
#[derive(Debug)]
pub struct FileServer<K, C = SystemCalls, S: Store = NoDisk> {
    /// The programs that have a buffer or a stream.
    clients: Clients<Client, MAX_CLIENTS, C>,
    /// Who uses which stream, and which admissions wait.
    users: Users<View>,
    /// The files, and the streams that lead to them.
    opened: Opened<Joined<S>>,
    /// Says when something changes.
    clock: K,
    /// A copy of a part of a buffer, as large as a whole one.
    copy: Vec<u8>,
}

impl<K: Clock, C: RootCalls> FileServer<K, C> {
    /// Starts with `/bin` and `/home` in RAM. `limit` is how many Pages there are for files. The
    /// root program signals `notification` when a client ends.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn new(
        root: Root<C>,
        notification: SlotName,
        clock: K,
        limit: u64,
    ) -> Result<Self, Failure> {
        Self::with_disk(root, notification, clock, limit, None)
    }
}

impl<K: Clock, C: RootCalls, S: Store> FileServer<K, C, S> {
    /// Does the same, but keeps everything outside of `/bin` on this disk, if there is one. If
    /// the disk has no `/home`, it makes that folder. Then `limit` counts only for `/bin`.
    ///
    /// Without room for `/home`, or on a disk that can only be read, the server starts without
    /// this folder.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn with_disk(
        root: Root<C>,
        notification: SlotName,
        mut clock: K,
        limit: u64,
        disk: Option<S>,
    ) -> Result<Self, Failure> {
        let clients = Clients::new(root, notification)?;
        let time = clock.seconds();
        let has_disk = disk.is_some();
        // The top folder counts where it is. With a disk, that in RAM is only for `/bin`.
        let hidden = u64::from(has_disk);
        let mut ram = Ram::new(limit.saturating_add(hidden), time);
        // Both count, but exist also if `limit` leaves no room for them.
        ram.add(ram::TOP, name_at_top(PROGRAMS), EntryKind::Folder, time)?;
        if !has_disk {
            ram.add(ram::TOP, name_at_top(HOME), EntryKind::Folder, time)?;
        }
        let mut store = Joined::new(ram, disk);
        if has_disk && store.is_writable() {
            let top = store.top()?.number;
            if store.find(top, name_at_top(HOME)) == Ok(None) {
                let _ = store.make(top, name_at_top(HOME), EntryKind::Folder, time);
            }
        }
        let size = usize::try_from(PAGES.get()).unwrap_or(0);
        Ok(Self {
            clients,
            users: Users::new(),
            opened: Opened::new(store),
            clock,
            copy: vec![0; size.saturating_mul(PAGE)],
        })
    }
}

/// Returns the name of a folder at the top of the tree.
fn name_at_top(path: &str) -> &str {
    path.trim_start_matches('/')
}

/// Returns what a program sees.
///
/// # Errors
/// [`Error::NotAllowed`] if that is nothing.
fn view_of<C: RootCalls>(
    clients: &mut Clients<Client, MAX_CLIENTS, C>,
    program: ProgramNumber,
) -> Result<&mut View, Error> {
    let client = clients.find(program).ok_or(Error::NotAllowed)?;
    if program == ProgramNumber::INIT {
        return Ok(client.view.get_or_insert_with(View::everything));
    }
    client.view.as_mut().ok_or(Error::NotAllowed)
}

impl<K: Clock, C: RootCalls, S: Store> FileServer<K, C, S> {
    /// Carries out the admissions that wait for a client.
    fn arrive(&mut self, client: ProgramNumber) -> Result<(), Error> {
        let Self {
            clients,
            users,
            opened,
            ..
        } = self;
        let view = users.arrive(client, clients, |stream| opened.end(stream))?;
        if view.is_some() {
            clients.find_or_add(client)?.view = view;
        }
        Ok(())
    }

    /// Copies a text of `length` bytes out of the buffer of a client. Returns `None` if there
    /// are more than `most`.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] without a buffer.
    fn text(
        &mut self,
        client: ProgramNumber,
        start: u64,
        length: u64,
        most: usize,
    ) -> Result<Option<&[u8]>, Error> {
        let buffer = self.clients.buffer(client)?;
        let length = usize::try_from(length)
            .ok()
            .filter(|length| *length <= most);
        let text = length.and_then(|length| self.copy.get_mut(..length));
        Ok(text.and_then(|text| {
            buffer.read(start, text).ok()?;
            Some(&*text)
        }))
    }

    /// Follows a path that is in the buffer, from the byte `start` on. `word` is where the
    /// request has its length.
    ///
    /// # Errors
    /// Those that every request with a path has, in their order.
    fn place(
        &mut self,
        client: ProgramNumber,
        start: u64,
        length: u64,
        word: Argument,
    ) -> Result<Place, Error> {
        let path = self.path(client, start, length, word)?;
        self.follow(client, &path)
    }

    /// Reads a path, and checks only whether it is valid.
    fn path(
        &mut self,
        client: ProgramNumber,
        start: u64,
        length: u64,
        word: Argument,
    ) -> Result<String, Error> {
        let text = self.text(client, start, length, MAX_PATH)?;
        let path = text.and_then(check_path);
        path.map(String::from).ok_or(Error::InvalidArgument(word))
    }

    /// Follows a valid path.
    fn follow(&mut self, client: ProgramNumber, path: &str) -> Result<Place, Error> {
        let view = view_of(&mut self.clients, client)?;
        follow(&mut self.opened.store, view, path)
    }

    /// Carries out a request for files and folders.
    fn files(
        &mut self,
        client: ProgramNumber,
        request: files::Request,
    ) -> Result<files::Answer, Error> {
        use files::{Answer, Request};
        match request {
            Request::Describe => Ok(Answer::Describe {
                version: files::VERSION,
            }),
            Request::Buffer => {
                let buffer = self.clients.open_buffer(client, PAGES)?;
                Ok(Answer::Buffer(buffer))
            }
            Request::Open { path, how } => {
                let (stream, size) = self.open(client, path, how)?;
                Ok(Answer::Open { stream, size })
            }
            Request::List { path, after } => {
                let (bytes, more) = self.list(client, path, after)?;
                Ok(Answer::List { bytes, more })
            }
            Request::MakeFolder { path } => {
                self.make_folder(client, path)?;
                Ok(Answer::MakeFolder)
            }
            Request::Remove { path, kind } => {
                self.remove(client, path, kind)?;
                Ok(Answer::Remove)
            }
            Request::Rename { old, new } => {
                self.rename(client, old, new)?;
                Ok(Answer::Rename)
            }
            Request::LookUp { path } => {
                let place = self.place(client, 0, path, Argument::Word1)?;
                let node = place.existing()?;
                if place.is_file_with_slash() {
                    return Err(NOT_A_FOLDER);
                }
                Ok(Answer::LookUp {
                    kind: node.kind,
                    size: node.size,
                    time: node.time,
                    number: node.number,
                })
            }
            Request::MoveTo { stream, position } => {
                self.check_use(client, stream)?;
                let size = self.opened.move_to(stream, position.get())?;
                Ok(Answer::MoveTo { size })
            }
            Request::AdmitTo {
                program,
                top,
                current,
                rights,
            } => {
                self.let_into(client, program, (top, current), rights)?;
                Ok(Answer::AdmitTo)
            }
            Request::SetFolder { path } => {
                let place = self.place(client, 0, path, Argument::Word1)?;
                place.existing_folder()?;
                memory::check()?;
                view_of(&mut self.clients, client)?.set_folder(place);
                Ok(Answer::SetFolder)
            }
            Request::Folder => {
                self.clients.buffer(client)?;
                let folder = view_of(&mut self.clients, client)?.folder();
                let folder = String::from(folder);
                let path = self.answer_with(client, folder.as_bytes())?;
                Ok(Answer::Folder { path })
            }
            Request::Space => {
                let space = self.opened.store.space()?;
                Ok(Answer::Space {
                    pages: space.pages,
                    free: space.free,
                })
            }
        }
    }

    /// Puts bytes at the start of the buffer of a client. Returns how many.
    fn answer_with(&mut self, client: ProgramNumber, bytes: &[u8]) -> Result<u64, Error> {
        let buffer = self.clients.buffer(client)?;
        // Every answer is shorter than the buffer.
        buffer
            .write(0, bytes)
            .map_err(|_| Error::InvalidArgument(Argument::Word1))?;
        Ok(in_64_bits(bytes.len()))
    }

    /// Opens a file. Returns the number of the stream, and the size of the file.
    fn open(&mut self, client: ProgramNumber, path: u64, how: How) -> Result<(u64, u64), Error> {
        let place = self.place(client, 0, path, Argument::Word1)?;
        if place
            .node
            .is_some_and(|node| node.kind == EntryKind::Folder)
        {
            return Err(IS_A_FOLDER);
        }
        if place.ends_with_slash {
            return Err(NOT_A_FOLDER);
        }
        let (create, empty) = match how {
            How::Read => (Create::Never, false),
            How::Write { create, empty, .. } => (create, empty),
        };
        match (place.node, create) {
            (None, Create::Never) => return Err(Error::NotFound),
            (Some(_), Create::MustBeNew) => return Err(Error::AlreadyExists),
            _ => {}
        }
        if how.can_write() {
            self.check_change(client, &place)?;
        }
        self.users.check_room(client)?;
        memory::check()?;
        let store = &mut self.opened.store;
        let file = match place.node {
            Some(file) if empty => store.clear(file.number, self.clock.seconds())?,
            Some(file) => file,
            None => {
                let (folder, name) = place.entry()?;
                store.make(folder, name, EntryKind::File, self.clock.seconds())?
            }
        };
        let stream = self.opened.open(file, how)?;
        // There is room, as checked above.
        self.users.add(client, stream)?;
        Ok((stream, file.size))
    }

    /// Makes sure that a client may change something at this place.
    fn check_change(&mut self, client: ProgramNumber, place: &Place) -> Result<(), Error> {
        let may_change = view_of(&mut self.clients, client)?.may_change(client, place);
        let is_writable = place.is_programs() || self.opened.store.is_writable();
        let can_change = may_change && is_writable;
        can_change.then_some(()).ok_or(Error::NotAllowed)
    }

    /// Makes sure that a client may remove or rename what is at this place.
    fn check_removal(&mut self, client: ProgramNumber, place: &Place) -> Result<(), Error> {
        if view_of(&mut self.clients, client)?.is_fixed(place) {
            return Err(Error::NotAllowed);
        }
        self.check_change(client, place)
    }

    /// Puts the entries of a folder into the buffer, as many as fit. Returns how many bytes they
    /// have, and whether more follow.
    fn list(&mut self, client: ProgramNumber, path: u64, after: u64) -> Result<(u64, bool), Error> {
        let folder = self.path(client, 0, path, Argument::Word1)?;
        // A wrong name counts before everything that depends on the path.
        let name = if after == 0 {
            String::new()
        } else {
            let text = self.text(client, path, after, MAX_NAME)?;
            let name = text.and_then(check_name).map(String::from);
            name.ok_or(Error::InvalidArgument(Argument::Word2))?
        };
        let folder = self.follow(client, &folder)?.existing_folder()?;

        let mut rest = &mut *self.copy;
        let mut bytes = 0_usize;
        let mut more = false;
        let list = |name: &str, node: store::Node| {
            let entry = Entry {
                name,
                kind: node.kind,
                size: node.size,
                time: node.time,
            };
            match entry.write_to(rest) {
                Some(length) => {
                    bytes = bytes.saturating_add(length);
                    let whole = core::mem::take(&mut rest);
                    rest = whole.get_mut(length..).unwrap_or_default();
                }
                None => more = true,
            }
            !more
        };
        self.opened.store.list(folder.number, &name, list)?;
        let entries = self.copy.get(..bytes).unwrap_or_default();
        let buffer = self.clients.buffer(client)?;
        // The copy is as large as the buffer.
        let _ = buffer.write(0, entries);
        Ok((in_64_bits(bytes), more))
    }

    /// Makes a folder.
    fn make_folder(&mut self, client: ProgramNumber, path: u64) -> Result<(), Error> {
        let place = self.place(client, 0, path, Argument::Word1)?;
        if place.node.is_some() {
            return Err(Error::AlreadyExists);
        }
        self.check_change(client, &place)?;
        let (folder, name) = place.entry()?;
        let time = self.clock.seconds();
        let store = &mut self.opened.store;
        store.make(folder, name, EntryKind::Folder, time).map(drop)
    }

    /// Removes a file or an empty folder.
    fn remove(&mut self, client: ProgramNumber, path: u64, kind: EntryKind) -> Result<(), Error> {
        let place = self.place(client, 0, path, Argument::Word1)?;
        let node = place.existing()?;
        match (kind, node.kind) {
            (EntryKind::File, EntryKind::Folder) => return Err(IS_A_FOLDER),
            (EntryKind::Folder, EntryKind::File) => return Err(NOT_A_FOLDER),
            _ if place.is_file_with_slash() => return Err(NOT_A_FOLDER),
            _ => {}
        }
        self.check_removal(client, &place)?;
        let store = &mut self.opened.store;
        if kind == EntryKind::Folder && !store.is_empty(node.number)? {
            return Err(NOT_EMPTY);
        }
        let (folder, name) = place.entry()?;
        store.remove(folder, name, self.clock.seconds())
    }

    /// Gives a file or folder another path.
    fn rename(&mut self, client: ProgramNumber, old: u64, new: u64) -> Result<(), Error> {
        let from = self.place(client, 0, old, Argument::Word1)?;
        let to = self.place(client, old, new, Argument::Word2)?;
        let moved = from.existing()?;
        if from.is_file_with_slash() {
            return Err(NOT_A_FOLDER);
        }
        self.check_removal(client, &from)?;
        self.check_change(client, &to)?;
        // Without links, only the same path leads to the same file.
        if from.path == to.path {
            return Ok(());
        }
        // These can be two different places, and then nothing can go there in one step.
        if from.is_programs() != to.is_programs() {
            return Err(Error::NotAllowed);
        }
        if is_in(&to.path, &from.path) {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        let store = &mut self.opened.store;
        match (moved.kind, to.node.map(|node| node.kind)) {
            (EntryKind::File, Some(EntryKind::Folder)) => return Err(IS_A_FOLDER),
            (EntryKind::Folder, Some(EntryKind::File)) => return Err(NOT_A_FOLDER),
            (EntryKind::File, _) if to.ends_with_slash => return Err(NOT_A_FOLDER),
            _ => {}
        }
        if let Some(replaced) = to.node
            && replaced.kind == EntryKind::Folder
            && !store.is_empty(replaced.number)?
        {
            return Err(NOT_EMPTY);
        }
        if moved.kind == EntryKind::Folder && to.path.len() > from.path.len() {
            place::check_inside(store, moved.number, &to.path)?;
        }
        store.rename(from.entry()?, to.entry()?, self.clock.seconds())
    }

    /// Notes what another program sees. `lengths` are those of the paths of its two folders.
    fn let_into(
        &mut self,
        client: ProgramNumber,
        program: ProgramNumber,
        lengths: (u64, u64),
        rights: Rights,
    ) -> Result<(), Error> {
        if program == client {
            return Err(Error::InvalidArgument(Argument::Word1));
        }
        let (top, current) = lengths;
        let place = self.place(client, 0, top, Argument::Word2)?;
        let current = self.place(client, top, current, Argument::Word3)?;
        let top = place;
        // If the second one is missing, that counts before a file at the first one.
        current.existing()?;
        top.existing_folder()?;
        current.existing_folder()?;
        let view = View::new(&top.path, current.path, rights);
        let view = view.ok_or(Error::InvalidArgument(Argument::Word3))?;
        if !view_of(&mut self.clients, client)?.has(rights) {
            return Err(Error::NotAllowed);
        }
        memory::check()?;
        self.users.let_into(client, program, view)
    }

    /// Makes sure that a client uses a stream.
    fn check_use(&self, client: ProgramNumber, stream: u64) -> Result<(), Error> {
        let uses = self.users.uses(client, stream);
        uses.then_some(()).ok_or(Error::NotFound)
    }

    /// Returns how many bytes a client wants to read or write, and checks everything that is the
    /// same for both.
    fn check_count(
        &mut self,
        client: ProgramNumber,
        stream: u64,
        count: u64,
    ) -> Result<usize, Error> {
        let size = self.clients.buffer(client)?.size();
        let count = usize::try_from(count).ok();
        let count = count.filter(|count| (1..=size).contains(count));
        let count = count.ok_or(Error::InvalidArgument(Argument::Word2))?;
        self.check_use(client, stream)?;
        Ok(count)
    }

    /// Carries out a request for streams.
    fn streams(
        &mut self,
        client: ProgramNumber,
        request: streams::Request,
    ) -> Result<streams::Answer, Error> {
        use streams::{Answer, Request};
        let outside = |_| Error::InvalidArgument(Argument::Word2);
        match request {
            Request::Describe => Ok(Answer::Describe {
                version: streams::VERSION,
            }),
            // It is the same one for both protocols.
            Request::Buffer => {
                let buffer = self.clients.open_buffer(client, PAGES)?;
                Ok(Answer::Buffer(buffer))
            }
            Request::Read { stream, most } => {
                let most = self.check_count(client, stream, most)?;
                let bytes = self.copy.get_mut(..most).unwrap_or_default();
                let count = self.opened.read(stream, bytes)?;
                let bytes = bytes.get(..count).unwrap_or_default();
                let buffer = self.clients.buffer(client)?;
                buffer.write(0, bytes).map_err(outside)?;
                Ok(Answer::Read {
                    count: in_64_bits(count),
                })
            }
            Request::Write { stream, count } => {
                let count = self.check_count(client, stream, count)?;
                let bytes = self.copy.get_mut(..count).unwrap_or_default();
                let buffer = self.clients.buffer(client)?;
                buffer.read(0, bytes).map_err(outside)?;
                let clock = &mut self.clock;
                let count = self.opened.write(stream, bytes, || clock.seconds())?;
                Ok(Answer::Write {
                    count: in_64_bits(count),
                })
            }
            Request::Close { stream } => {
                let opened = &mut self.opened;
                self.users
                    .close(client, stream, |stream| opened.end(stream))?;
                Ok(Answer::Close)
            }
            Request::Admit { stream, program } => {
                memory::check()?;
                self.users.let_in(client, program, stream)?;
                Ok(Answer::Admit)
            }
            Request::TakeBack { program } => {
                let opened = &mut self.opened;
                self.users
                    .take_back(client, program, |stream| opened.end(stream));
                Ok(Answer::TakeBack)
            }
            Request::Kind { stream } => {
                self.check_use(client, stream)?;
                let stream = self.opened.stream(stream)?;
                Ok(Answer::Kind {
                    kind: Kind::File(stream.file()),
                    direction: stream.direction(),
                })
            }
        }
    }
}

/// Converts a size. It has 64 bits already.
fn in_64_bits(size: usize) -> u64 {
    u64::try_from(size).unwrap_or(u64::MAX)
}

impl<K: Clock, C: RootCalls, S: Store> Server for FileServer<K, C, S> {
    type Request = Either<files::Request, streams::Request>;

    fn request(
        &mut self,
        request: Self::Request,
        call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<AnswerTo<Self::Request>>, Error> {
        let client = call.client();
        self.arrive(client)?;
        let answer = match request {
            Either::First(request) => Either::First(self.files(client, request)?),
            Either::Second(request) => Either::Second(self.streams(client, request)?),
        };
        Ok(Outcome::Answer(answer))
    }

    /// The root program signals when a client has ended.
    fn signal(&mut self, _bits: u64, _context: &mut Context<'_, Self::Request>) {
        let Self {
            clients,
            users,
            opened,
            ..
        } = self;
        clients.forget_ended(|client, _| users.forget(client, |stream| opened.end(stream)));
    }
}
