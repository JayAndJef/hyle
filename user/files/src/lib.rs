//! The file server, as `docs/spec/files.md` specifies it: one tree of files and folders, which
//! programs read and write through streams.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call. It carries out each request |
//! | `src/place.rs` | What a program sees, and where its paths lead |
//! | `src/opened.rs` | The streams, with their positions |
//! | `src/store.rs` | The trait `Store`: what the server needs from the part that keeps the files |
//! | `src/joined.rs` | The `Store` that the server uses: `/bin`, `/usr` and `/tmp` in RAM, and all others on the disk if there is one |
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
//! | `src/usb.rs` | Paths on a stick, as text |
//! | `src/queue.rs` | The requests that wait for the stick, and the results of their jobs |
//! | `src/stick.rs` | The way to the server `stick`, which has the files of the stick |
//! | `src/memory.rs` | Making sure that memory is left before the server keeps something |
//! | `src/settings.rs` | What `init` can choose |
//! | `src/bin/server.rs` | The program around the server, with the real clock |
//! | `src/tests.rs` | Tests of whole requests, from the inside |
//! | `tests/` | Tests that know only the spec. Those in `tests/usb` have an imitation of `stick` |
//!
//! # Two halves
//!
//! ```text
//! request ── lib.rs ── place.rs ── Store ── joined.rs ─┬─ ram.rs ── bytes.rs
//!              │                     │                   └─ redox.rs ── cached.rs ── Blocks
//!              └────── opened.rs ────┘
//! ```
//!
//! This is the way for everything outside of `/usb`.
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
//! **A link on the way is replaced by its target.** The parts of the target come next, and then what
//! is left of the path. For one that begins with `/`, the walk first goes back to the top folder of
//! the program. So the text from the top of the tree has no links in it, and two paths are the same
//! place exactly if these texts are equal. All comparisons use that, such as whether something lies
//! in `/bin`.
//!
//! The two folders of a program are such texts too. So a link on the way to them can only be a new
//! one, and the walk ends there.
//!
//! # `/usb`, and requests that wait
//!
//! The files on a stick are not behind `Store`, because each answer from there takes a while. The
//! server `stick` does one job after the other, and signals when one is finished. Meanwhile, this
//! server answers other requests.
//!
//! **A request starts from its beginning again after each job.** `turn` holds the results so far.
//! [`carry_out`](FileServer::carry_out) goes through the request, and each time that it needs
//! something from the stick, it takes the next result. If there is none yet, it stops, and that
//! job begins. So the code for `/usb` reads like the code for `/home`, the errors of both count
//! in the same order, and nothing has to remember how far a request was. This is right for three
//! reasons:
//!
//! - A request changes nothing in the server before it has its last result.
//! - The program waits, so its folders stay as they are. `turn` holds the texts from its buffer
//!   too, because another Thread of the program could change them. It also holds where each path has
//!   led, because somebody could change a link.
//! - No other request uses the stick before this one has its answer.
//!
//! **Example:** the stick has a folder `Work`, and a program asks for `rename` from `/usb/a` to
//! `/usb/work/b`.
//!
//! | Time | What happens | Results so far |
//! |---|---|---|
//! | 1 | The path leads through `/usb`, and there is a stick. The request goes into the queue | |
//! | 2 | Its turn comes. It needs `look_up a`, and that job begins | |
//! | 3 | `stick` signals. The request starts again, and needs `look_up work/b` | `a` is a file |
//! | 4 | It needs `look_up work`, because something new goes there | `work/b` does not exist |
//! | 5 | Nothing speaks against it. It needs `rename a Work/b` | The folder is written `Work` |
//! | 6 | It has everything, and the program gets its answer | It has worked |
//!
//! **Comparing paths needs them as they are written on the stick,** because upper and lower case
//! are the same there. So every [`Place`] and every open file has this path.
//!
//! **A stick is named by its number and by the connection** at which the server has seen it. A new
//! `stick` counts from 1 again, and an old stream must not lead to its files.
//!
//! # Memory
//!
//! - **`limit` counts Pages for files,** by the rule of the section `space`. The names, streams
//!   and admissions come on top. So do `/tmp`, which has a limit of its own, and `/bin` and `/usr`,
//!   which only `init` fills. The buffers of the clients come on top too: 64 Pages for each of 16, 16
//!   for the next 112, and 4 for all others.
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
mod queue;
mod ram;
mod redox;
mod requests;
mod service;
mod settings;
mod stick;
mod store;
#[cfg(test)]
mod tests;
mod usb;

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
use protocol::common::Buffer;
use protocol::files::{
    self, BUFFER_PAGES, Create, DISK_FAILED, Details, Entries, Entry, EntryKind, FULL_BUFFERS, How,
    IS_A_FOLDER, LARGE_BUFFER_PAGES, LARGE_BUFFERS, LongEntry, MAX_CLIENTS, MAX_FROM_TOP, MAX_NAME,
    MAX_PATH, Moment, NOT_A_FOLDER, NOT_A_LINK, NOT_EMPTY, OTHER_PLACE, Origin, PATH_TOO_LONG,
    Place as Part, Position, Rights, SMALL_BUFFER_PAGES, TOO_MANY_LINKS, Thing, What, check_name,
    check_path,
};
use protocol::memory::Pages;
use protocol::stick::{END, Outcome as Values};
use protocol::streams::{self, Kind};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::questions::split;
use runtime::root::{Root, RootCalls};
use runtime::server::{AnswerTo, Call, Context, Outcome, Server};
use runtime::users::Users;

use joined::Joined;
use opened::{OpenOnStick, Opened, behind};
use place::{AtEnd, HOME, Place, View, follow, follow_again, is_in};
use queue::{Led, MAX_WAITING, Queue, Stop, Turn, Waiting};
use stick::{Done, Found, Job, Stick, StickId, StickService, whole_seconds};
use store::{New, Node, Store};

/// The size of a buffer.
const PAGES: Pages = Pages::new(BUFFER_PAGES).unwrap();

/// The size of a large one.
const LARGE: Pages = Pages::new(LARGE_BUFFER_PAGES).unwrap();

/// The size of a small one, for late clients.
const SMALL: Pages = Pages::new(SMALL_BUFFER_PAGES).unwrap();

/// The size of a Page in bytes.
const PAGE: usize = 4096;

/// How many bytes one job on the stick reads or writes at most.
const MOST_ON_STICK: usize = 1 << 16;

/// How many Replies the server needs: one for each request that waits for the stick, and one for
/// the next message.
pub const REPLIES: usize = MAX_WAITING + 1;

/// Everything that a client can ask, in both protocols.
type Request = Either<files::Request, streams::Request>;

/// Knows the time.
pub trait Clock {
    /// Returns how many whole seconds have passed since the start of 1970, or 0 if nobody knows.
    fn seconds(&mut self) -> u64;

    /// Returns the same to a billionth of a second. A clock that has only whole seconds need not
    /// implement this.
    fn now(&mut self) -> Moment {
        Moment::new(self.seconds(), 0).unwrap_or_default()
    }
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
    /// Says who has ended.
    root: Root<C>,
    /// The programs that have a buffer or a stream.
    clients: Clients<Client, MAX_CLIENTS, C>,
    /// Who uses which stream, and which admissions wait.
    users: Users<View>,
    /// The files, and the streams that lead to them.
    opened: Opened<Joined<S>>,
    /// Says when something changes.
    clock: K,
    /// A copy of a part of a buffer, as large as a large one.
    copy: Vec<u8>,
    /// The way to the stick, if the server may use one.
    sticks: Option<StickService<C>>,
    /// The requests that wait for the stick.
    queue: Queue,
    /// What is known about the stick for the request that is being carried out.
    turn: Turn,
}

impl<K: Clock, C: RootCalls> FileServer<K, C> {
    /// Starts with everything in RAM. `limit` is how many Pages there are for files. The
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
    /// Does the same, but keeps everything on this disk, if there is one, apart from `/bin`,
    /// `/usr` and `/tmp`. If the disk has no `/home`, it makes that folder. Then `limit` does not
    /// count.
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
        let time = clock.now();
        let mut store = Joined::new(limit, disk, time);
        if store.is_writable() {
            let top = store.top()?.number;
            let name = HOME.trim_start_matches('/');
            if store.find(top, name) == Ok(None) {
                let _ = store.make(top, name, New::Folder, time);
            }
        }
        let size = usize::try_from(LARGE.get()).unwrap_or(0);
        Ok(Self {
            root,
            clients,
            users: Users::new(),
            opened: Opened::new(store),
            clock,
            copy: vec![0; size.saturating_mul(PAGE)],
            sticks: None,
            queue: Queue::new()?,
            turn: Turn::default(),
        })
    }

    /// Changes how many Pages `/tmp` has. Without this, there are
    /// [`DEFAULT_LIMIT`](protocol::files::DEFAULT_LIMIT).
    #[must_use]
    pub fn with_tmp(mut self, pages: u64) -> Self {
        self.opened.store.set_tmp(pages);
        self
    }

    /// Lets the server show a stick as `/usb`, which it gets from the service `stick`. `slot` is an
    /// empty slot for the capability. `stick` signals `notification`, which can be the same one
    /// as above. Nothing is asked before the first request that needs it.
    ///
    /// The loop of such a server needs [`REPLIES`] Replies.
    #[must_use]
    pub fn with_stick(mut self, slot: SlotName, notification: SlotName) -> Self {
        self.sticks = Some(StickService::new(self.root, slot, notification));
        self
    }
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
        at_end: AtEnd,
    ) -> Result<Place, Stop> {
        let path = self.path(client, start, length, word)?;
        self.follow(client, &path, at_end)
    }

    /// Reads a path, and checks only whether it is valid.
    fn path(
        &mut self,
        client: ProgramNumber,
        start: u64,
        length: u64,
        word: Argument,
    ) -> Result<String, Error> {
        if let Some(path) = self.turn.text() {
            return Ok(path);
        }
        let text = self.text(client, start, length, MAX_PATH)?;
        let path = text.and_then(check_path).map(String::from);
        let path = path.ok_or(Error::InvalidArgument(word))?;
        self.turn.add_text(&path);
        Ok(path)
    }

    /// Reads the target of a new link, which is at the start of the buffer.
    fn target(&mut self, client: ProgramNumber, length: u64) -> Result<String, Error> {
        if let Some(target) = self.turn.text() {
            return Ok(target);
        }
        let text = self.text(client, 0, length, MAX_PATH)?;
        let text = text.and_then(|text| str::from_utf8(text).ok());
        let target = text.filter(|text| !text.is_empty() && !text.contains('\0'));
        let target = target.map(String::from);
        let target = target.ok_or(Error::InvalidArgument(Argument::Word1))?;
        self.turn.add_text(&target);
        Ok(target)
    }

    /// Reads the name in a `list` in the same way.
    fn name(&mut self, client: ProgramNumber, start: u64, length: u64) -> Result<String, Error> {
        if let Some(name) = self.turn.text() {
            return Ok(name);
        }
        let text = self.text(client, start, length, MAX_NAME)?;
        let name = text.and_then(check_name).map(String::from);
        let name = name.ok_or(Error::InvalidArgument(Argument::Word2))?;
        self.turn.add_text(&name);
        Ok(name)
    }

    /// Follows a valid path.
    fn follow(&mut self, client: ProgramNumber, path: &str, at_end: AtEnd) -> Result<Place, Stop> {
        let view = view_of(&mut self.clients, client)?;
        let store = &mut self.opened.store;
        let mut place = if let Some(led) = self.turn.led(path) {
            let mut place = follow_again(store, &led.path)?;
            place.ends_with_slash = led.ends_with_slash;
            place
        } else {
            let place = follow(store, view, path, at_end)?;
            self.turn.add_led(Led {
                text: path.into(),
                path: place.path.clone(),
                ends_with_slash: place.ends_with_slash,
            });
            place
        };
        if !place.is_usb() {
            return Ok(place);
        }
        let is_top = place.path == view.top();
        match self.stick() {
            Some(stick) => {
                let ends_with_slash = place.ends_with_slash;
                place = self.place_on_stick(stick, &place.path)?;
                place.ends_with_slash = ends_with_slash;
            }
            // Without a stick, there is no `/usb`.
            None if place.path != usb::USB => return Err(Error::NotFound.into()),
            None => {}
        }
        if is_top && place.node.is_none() {
            // It is a folder on the way of every path, so nobody can make it from inside.
            return Err(Error::NotFound.into());
        }
        Ok(place)
    }

    /// Returns the stick that was there when the request began.
    fn stick(&mut self) -> Option<Stick> {
        let sticks = &mut self.sticks;
        let now = || sticks.as_mut().and_then(StickService::now);
        *self.turn.stick.get_or_insert_with(now)
    }

    /// Lets the stick look for something.
    fn find_on_stick(&mut self, job: Job) -> Result<Found, Stop> {
        match self.turn.ask(job)? {
            Done::Found(found) => Ok(found),
            Done::Values(_) => Err(DISK_FAILED.into()),
        }
    }

    /// Lets the stick do something else.
    fn do_on_stick(&mut self, job: Job) -> Result<Values, Stop> {
        match self.turn.ask(job)? {
            Done::Values(values) => Ok(values),
            Done::Found(_) => Err(DISK_FAILED.into()),
        }
    }

    /// Follows a path that is `/usb` or lies in it, and has no `.` and no `..`.
    ///
    /// # Errors
    /// As for every path.
    fn place_on_stick(&mut self, stick: Stick, whole: &str) -> Result<Place, Stop> {
        let asked = usb::inside(whole);
        if whole.len() > MAX_FROM_TOP {
            // The folders on the way count first. This is the last one whose path is not too long
            // itself, and nobody can reach those behind it.
            let bytes = whole.as_bytes().get(..=MAX_FROM_TOP).unwrap_or_default();
            let end = bytes.iter().rposition(|byte| *byte == b'/').unwrap_or(0);
            let above = usb::inside(whole.get(..end).unwrap_or_default());
            self.folder_on_stick(above)?;
            return Err(PATH_TOO_LONG.into());
        }
        let found = self.find_on_stick(Job::LookUp { path: asked.into() });
        match (found, usb::split(asked)) {
            (Ok(found), _) => {
                let node = found.node(stick.id);
                Ok(Place::on_stick(stick, asked, (&found.path, Some(node))))
            }
            (Err(Stop::Error(Error::NotFound)), Some((above, name))) => {
                let path = usb::join(&self.folder_on_stick(above)?, name);
                Ok(Place::on_stick(stick, asked, (&path, None)))
            }
            (Err(stop), _) => Err(stop),
        }
    }

    /// Makes sure that a folder exists on the stick. Returns its path as it is written there.
    fn folder_on_stick(&mut self, path: &str) -> Result<String, Stop> {
        if path.is_empty() {
            return Ok(String::new());
        }
        let found = self.find_on_stick(Job::LookUp { path: path.into() })?;
        match found.kind {
            EntryKind::Folder => Ok(found.path),
            EntryKind::File => Err(NOT_A_FOLDER.into()),
        }
    }

    /// Carries out a request for files and folders.
    fn files(
        &mut self,
        client: ProgramNumber,
        request: files::Request,
    ) -> Result<files::Answer, Stop> {
        use files::{Answer, Request};
        match request {
            Request::Describe => Ok(Answer::Describe {
                version: files::VERSION,
            }),
            Request::Buffer => {
                let buffer = self.open_buffer(client)?;
                Ok(Answer::Buffer(buffer))
            }
            Request::Open { path, how, follow } => {
                let (stream, size) = self.open(client, path, how, follow)?;
                Ok(Answer::Open { stream, size })
            }
            Request::List { path, after } => {
                let (bytes, more) = self.list(client, path, after, Form::Short)?;
                Ok(Answer::List { bytes, more })
            }
            Request::Entries { path, after } => {
                let (bytes, more) = self.list(client, path, after, Form::Long)?;
                Ok(Answer::Entries { bytes, more })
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
                let (_, node) = self.existing(client, path, AtEnd::Follow)?;
                Ok(Answer::LookUp {
                    kind: node.kind(),
                    size: node.size,
                    time: node.time.seconds(),
                    number: node.number,
                })
            }
            Request::MoveTo { stream, position } => {
                self.check_use(client, stream)?;
                let size = self.size(stream)?;
                self.opened.set_position(stream, position.get());
                Ok(Answer::MoveTo { size })
            }
            Request::Seek { stream, by, from } => {
                self.check_use(client, stream)?;
                let size = self.size(stream)?;
                let start = match from {
                    Origin::Start => 0,
                    Origin::Position => self.opened.stream(stream)?.position(),
                    Origin::End => size,
                };
                let position = start.checked_add_signed(by).and_then(Position::new);
                let position = position.ok_or(Error::InvalidArgument(Argument::Word2))?;
                self.opened.set_position(stream, position.get());
                Ok(Answer::Seek {
                    position: position.get(),
                    size,
                })
            }
            Request::ReadAt {
                stream,
                most,
                place,
            } => {
                let count = self.read(client, stream, most, Some(place))?;
                Ok(Answer::ReadAt { count })
            }
            Request::WriteAt {
                stream,
                count,
                place,
            } => {
                let count = self.write(client, stream, count, Some(place))?;
                Ok(Answer::WriteAt { count })
            }
            Request::SetSize { stream, size } => {
                self.check_use(client, stream)?;
                if self.opened.stream(stream)?.on_stick().is_some() {
                    return Err(Error::NotAllowed.into());
                }
                let clock = &mut self.clock;
                self.opened.set_size(stream, size.get(), || clock.now())?;
                Ok(Answer::SetSize)
            }
            Request::LookAt { what } => {
                let bytes = self.look_at(client, what)?.to_bytes();
                self.answer_with(client, &bytes)?;
                Ok(Answer::LookAt)
            }
            Request::SetTime { what, time } => {
                self.set_time(client, what, time)?;
                Ok(Answer::SetTime)
            }
            Request::MakeLink { target, path } => {
                self.make_link(client, target, path)?;
                Ok(Answer::MakeLink)
            }
            Request::ReadLink { path } => {
                let target = self.read_link(client, path)?;
                Ok(Answer::ReadLink { target })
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
                let place = self.place(client, 0, path, Argument::Word1, AtEnd::Follow)?;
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
            Request::SpaceAt { path } => {
                let (place, _) = self.existing(client, path, AtEnd::Follow)?;
                let space = self.opened.store.space_of(place.part())?;
                Ok(Answer::SpaceAt {
                    pages: space.pages,
                    free: space.free,
                    place: place.part(),
                })
            }
        }
    }

    /// Follows the only path of a request to something that must exist.
    ///
    /// # Errors
    /// Those of every path, and then those of `look_up`.
    fn existing(
        &mut self,
        client: ProgramNumber,
        path: u64,
        at_end: AtEnd,
    ) -> Result<(Place, Node), Stop> {
        let place = self.place(client, 0, path, Argument::Word1, at_end)?;
        let node = place.existing()?;
        if place.is_file_with_slash() {
            return Err(NOT_A_FOLDER.into());
        }
        Ok((place, node))
    }

    /// Returns all about a file, folder or link.
    fn look_at(&mut self, client: ProgramNumber, what: What) -> Result<Details, Stop> {
        let (node, part, is_writable) = match what {
            What::Path { length, follow } => {
                let at_end = at_end(follow);
                let (place, node) = self.existing(client, length.get(), at_end)?;
                (node, place.part(), self.is_writable(&place))
            }
            What::Stream(stream) => {
                self.clients.buffer(client)?;
                self.check_use(client, stream.get())?;
                let stream = self.opened.stream(stream.get())?;
                if let Some(file) = stream.on_stick() {
                    let node = self.look_on_stick(file)?;
                    let is_writable = self.stick().is_some_and(|stick| stick.is_writable);
                    (node, Part::Stick, is_writable)
                } else {
                    let store = &mut self.opened.store;
                    let part = store.part_of(stream.file());
                    let is_writable = part != Part::Main || store.is_writable();
                    (store.look(stream.file())?, part, is_writable)
                }
            }
        };
        // Without a view, a program can still use a stream.
        let view = view_of(&mut self.clients, client);
        let may_change = view.is_ok_and(|view| view.may_change_in(client, part));
        Ok(Details {
            thing: node.thing,
            size: node.size,
            time: node.time,
            number: node.number.get(),
            place: part,
            may_change: may_change && is_writable,
        })
    }

    /// Changes the time of a file, folder or link.
    fn set_time(&mut self, client: ProgramNumber, what: What, time: Moment) -> Result<(), Stop> {
        let number = match what {
            What::Path { length, follow } => {
                let at_end = at_end(follow);
                let (place, node) = self.existing(client, length.get(), at_end)?;
                self.check_change(client, &place)?;
                if place.on_stick.is_some() {
                    return Err(Error::NotAllowed.into());
                }
                node.number
            }
            What::Stream(stream) => {
                self.check_use(client, stream.get())?;
                let stream = self.opened.stream(stream.get())?;
                if !stream.direction().can_write() || stream.on_stick().is_some() {
                    return Err(Error::NotAllowed.into());
                }
                stream.file()
            }
        };
        self.opened.store.set_time(number, time)?;
        Ok(())
    }

    /// Makes a link.
    fn make_link(&mut self, client: ProgramNumber, target: u64, path: u64) -> Result<(), Stop> {
        let text = self.target(client, target)?;
        let place = self.place(client, target, path, Argument::Word2, AtEnd::Stay)?;
        place.check_link()?;
        if place.node.is_some() {
            return Err(Error::AlreadyExists.into());
        }
        if place.ends_with_slash {
            return Err(NOT_A_FOLDER.into());
        }
        self.check_change(client, &place)?;
        if place.on_stick.is_some() {
            return Err(Error::NotAllowed.into());
        }
        let (folder, name) = place.entry()?;
        let time = self.clock.now();
        let store = &mut self.opened.store;
        store.make(folder, name, New::Link(&text), time)?;
        Ok(())
    }

    /// Puts the target of a link into the buffer. Returns its length. Of one that is too long for
    /// programs, only the start is there.
    fn read_link(&mut self, client: ProgramNumber, path: u64) -> Result<u64, Stop> {
        let place = self.place(client, 0, path, Argument::Word1, AtEnd::Stay)?;
        let node = place.existing()?;
        place.check_link()?;
        if node.thing != Thing::Link {
            return Err(NOT_A_LINK.into());
        }
        let bytes = self.copy.get_mut(..MAX_PATH).unwrap_or_default();
        let count = self.opened.store.read(node.number, 0, bytes)?;
        let target = bytes.get(..count).unwrap_or_default();
        let written = self.clients.buffer(client)?.write(0, target);
        written.map_err(|_| Error::Gone)?;
        Ok(in_64_bits(count))
    }

    /// Returns how many bytes an open file has.
    fn size(&mut self, stream: u64) -> Result<u64, Stop> {
        let stream = self.opened.stream(stream)?;
        if let Some(file) = stream.on_stick() {
            return Ok(self.look_on_stick(file)?.size);
        }
        Ok(self.opened.store.look(stream.file())?.size)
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
    fn open(
        &mut self,
        client: ProgramNumber,
        path: u64,
        how: How,
        follow: bool,
    ) -> Result<(u64, u64), Stop> {
        let (create, empty) = (how.create(), how.empties());
        // A link counts as something that exists already.
        let at_end = at_end(follow && create != Create::MustBeNew);
        let place = self.place(client, 0, path, Argument::Word1, at_end)?;
        let thing = place.node.map(|node| node.thing);
        if thing == Some(Thing::Folder) {
            return Err(IS_A_FOLDER.into());
        }
        if place.ends_with_slash {
            return Err(NOT_A_FOLDER.into());
        }
        if thing == Some(Thing::Link) && create != Create::MustBeNew {
            return Err(TOO_MANY_LINKS.into());
        }
        match (place.node, create) {
            (None, Create::Never) => return Err(Error::NotFound.into()),
            (Some(_), Create::MustBeNew) => return Err(Error::AlreadyExists.into()),
            _ => {}
        }
        if how.can_write() || place.node.is_none() {
            self.check_change(client, &place)?;
        }
        self.users.check_room(client)?;
        memory::check()?;
        if let Some(on_stick) = &place.on_stick {
            let stick = on_stick.stick.id;
            let path = String::from(usb::inside(&place.path));
            let (file, path) = match place.node {
                Some(file) if !empty => (file, path),
                _ => {
                    let found = self.find_on_stick(Job::Open { path, how })?;
                    (found.node(stick), found.path)
                }
            };
            let place = OpenOnStick { stick, path };
            let stream = self.opened.open_on_stick(file.number, place, how)?;
            self.users.add(client, stream)?;
            return Ok((stream, file.size));
        }
        let store = &mut self.opened.store;
        let file = match place.node {
            Some(file) if empty => store.clear(file.number, self.clock.now())?,
            Some(file) => file,
            None => {
                let (folder, name) = place.entry()?;
                store.make(folder, name, New::File, self.clock.now())?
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
        let can_change = may_change && self.is_writable(place);
        can_change.then_some(()).ok_or(Error::NotAllowed)
    }

    /// Returns whether anybody can change something at this place.
    fn is_writable(&self, place: &Place) -> bool {
        match (&place.on_stick, place.part()) {
            (Some(on_stick), _) => on_stick.stick.is_writable,
            // Without a stick, nobody can make `/usb`.
            (None, Part::Stick) => false,
            (None, Part::Main) => self.opened.store.is_writable(),
            (None, Part::Bin | Part::Usr | Part::Tmp) => true,
        }
    }

    /// Makes sure that a client may remove or rename what is at this place.
    fn check_removal(&mut self, client: ProgramNumber, place: &Place) -> Result<(), Error> {
        if view_of(&mut self.clients, client)?.is_fixed(place) {
            return Err(Error::NotAllowed);
        }
        self.check_change(client, place)?;
        self.check_closed(place)
    }

    /// Makes sure that no stream leads to a file here or in this folder, if this is on the stick.
    /// Everywhere else, that does not matter.
    fn check_closed(&self, place: &Place) -> Result<(), Error> {
        let Some(on_stick) = &place.on_stick else {
            return Ok(());
        };
        let path = usb::inside(&place.path);
        let is_open = self.opened.is_open(on_stick.stick.id, path);
        (!is_open).then_some(()).ok_or(Error::NotAllowed)
    }

    /// Puts the entries of a folder into the buffer, as many as fit. Returns how many bytes they
    /// have, and whether more follow.
    fn list(
        &mut self,
        client: ProgramNumber,
        path: u64,
        after: u64,
        form: Form,
    ) -> Result<(u64, bool), Stop> {
        let folder = self.path(client, 0, path, Argument::Word1)?;
        // A wrong name counts before everything that depends on the path.
        let name = if after == 0 {
            String::new()
        } else {
            self.name(client, path, after)?
        };
        let place = self.follow(client, &folder, AtEnd::Follow)?;
        let folder = place.existing_folder()?;
        if let Some((on_stick, path)) = place.on_stick.as_ref().zip(place.inside()) {
            let job = Job::List {
                path: path.into(),
                after: name,
            };
            let list = self.do_on_stick(job)?;
            return self.list_from_stick(client, on_stick.stick.id, path, list, form);
        }
        // `/usb` comes at its place among the names in `/`.
        let has_place = place.path.is_empty() && name.as_str() < usb::NAME;
        let stick = if has_place { self.stick() } else { None };
        let mut stick = stick.map(|stick| Node {
            number: usb::number_of(stick.id.number, ""),
            thing: Thing::Folder,
            size: 0,
            time: Moment::default(),
        });

        let size = self.clients.buffer(client)?.size();
        let rest = self.copy.get_mut(..size).unwrap_or_default();
        let mut listing = Listing::new(rest, form);
        self.opened.store.list(folder.number, &name, |name, node| {
            if let Some(stick) = stick.take_if(|_| usb::NAME < name) {
                listing.add(usb::NAME, stick);
            }
            listing.add(name, node)
        })?;
        if let Some(stick) = stick {
            listing.add(usb::NAME, stick);
        }
        let (bytes, more) = listing.end();
        let entries = self.copy.get(..bytes).unwrap_or_default();
        let written = self.clients.buffer(client)?.write(0, entries);
        // It always fits. If it did not, the client must not hear that something is there.
        written.map_err(|_| Error::Gone)?;
        Ok((in_64_bits(bytes), more))
    }

    /// Does the same with what a job has listed in the folder `path` on the stick. They can need
    /// more room in the buffer of the client than in that of the stick.
    fn list_from_stick(
        &mut self,
        client: ProgramNumber,
        stick: StickId,
        path: &str,
        list: Values,
        form: Form,
    ) -> Result<(u64, bool), Stop> {
        let count = usize::try_from(list.first).ok();
        let count = count.filter(|count| *count <= MOST_ON_STICK);
        let count = count.ok_or(DISK_FAILED)?;
        let buffer = self.clients.buffer(client)?;
        let (entries, rest) = self
            .copy
            .split_at_mut_checked(MOST_ON_STICK)
            .ok_or(DISK_FAILED)?;
        let entries = entries.get_mut(..count).unwrap_or_default();
        self.sticks.as_ref().ok_or(DISK_FAILED)?.copy(entries)?;
        let size = buffer.size().min(rest.len());
        let mut listing = Listing::new(rest.get_mut(..size).unwrap_or_default(), form);
        for entry in Entries::new(entries) {
            let entry = entry.ok_or(DISK_FAILED)?;
            let node = Node {
                number: usb::number_of(stick.number, &usb::join(path, entry.name)),
                thing: match entry.kind {
                    EntryKind::File => Thing::File,
                    EntryKind::Folder => Thing::Folder,
                },
                size: entry.size,
                time: whole_seconds(entry.time),
            };
            if !listing.add(entry.name, node) {
                break;
            }
        }
        let (bytes, more) = listing.end();
        let written = buffer.write(0, rest.get(..bytes).unwrap_or_default());
        written.map_err(|_| Error::Gone)?;
        Ok((in_64_bits(bytes), more || list.second != 0))
    }

    /// Makes a folder.
    fn make_folder(&mut self, client: ProgramNumber, path: u64) -> Result<(), Stop> {
        let place = self.place(client, 0, path, Argument::Word1, AtEnd::Stay)?;
        place.check_link()?;
        if place.node.is_some() {
            return Err(Error::AlreadyExists.into());
        }
        self.check_change(client, &place)?;
        if let Some(path) = place.inside() {
            let path = path.into();
            return self.do_on_stick(Job::MakeFolder { path }).map(drop);
        }
        let (folder, name) = place.entry()?;
        let time = self.clock.now();
        let store = &mut self.opened.store;
        store.make(folder, name, New::Folder, time)?;
        Ok(())
    }

    /// Removes a file, a link or an empty folder.
    fn remove(&mut self, client: ProgramNumber, path: u64, kind: EntryKind) -> Result<(), Stop> {
        let place = self.place(client, 0, path, Argument::Word1, AtEnd::Stay)?;
        let node = place.existing()?;
        match (kind, node.kind()) {
            (EntryKind::File, EntryKind::Folder) => return Err(IS_A_FOLDER.into()),
            (EntryKind::Folder, EntryKind::File) => return Err(NOT_A_FOLDER.into()),
            _ if place.is_file_with_slash() => return Err(NOT_A_FOLDER.into()),
            _ => {}
        }
        self.check_removal(client, &place)?;
        if let Some(path) = place.inside() {
            let path = path.into();
            return self.do_on_stick(Job::Remove { path, kind }).map(drop);
        }
        let store = &mut self.opened.store;
        if kind == EntryKind::Folder && !store.is_empty(node.number)? {
            return Err(NOT_EMPTY.into());
        }
        let (folder, name) = place.entry()?;
        store.remove(folder, name, self.clock.now())?;
        Ok(())
    }

    /// Gives a file or folder another path.
    fn rename(&mut self, client: ProgramNumber, old: u64, new: u64) -> Result<(), Stop> {
        let from = self.place(client, 0, old, Argument::Word1, AtEnd::Stay)?;
        let to = self.place(client, old, new, Argument::Word2, AtEnd::Stay)?;
        let moved = from.existing()?;
        to.check_link()?;
        if from.is_file_with_slash() {
            return Err(NOT_A_FOLDER.into());
        }
        self.check_removal(client, &from)?;
        self.check_change(client, &to)?;
        self.check_closed(&to)?;
        // No link is left in these paths, so only the same one leads to the same file.
        if from.path == to.path {
            return self.change_case(&to);
        }
        // Nothing can go from one of these places to another in one step.
        if from.on_stick.is_some() != to.on_stick.is_some() {
            return Err(OTHER_PLACE.into());
        }
        let parts = [from.part(), to.part()];
        if from.part() != to.part() {
            let is_kept = parts.contains(&Part::Bin) || parts.contains(&Part::Usr);
            let error = if is_kept {
                Error::NotAllowed
            } else {
                OTHER_PLACE
            };
            return Err(error.into());
        }
        if is_in(&to.path, &from.path) {
            return Err(Error::InvalidArgument(Argument::Word2).into());
        }
        match (moved.kind(), to.node.map(|node| node.kind())) {
            (EntryKind::File, Some(EntryKind::Folder)) => return Err(IS_A_FOLDER.into()),
            (EntryKind::Folder, Some(EntryKind::File)) => return Err(NOT_A_FOLDER.into()),
            (EntryKind::File, _) if to.ends_with_slash => return Err(NOT_A_FOLDER.into()),
            _ => {}
        }
        if let Some(old) = from.inside() {
            // `/usb` has no name. It is not empty, because the old path leads to something in it.
            let new = new_path(&to).ok_or(NOT_EMPTY)?;
            let old = old.into();
            return self.do_on_stick(Job::Rename { old, new }).map(drop);
        }
        let store = &mut self.opened.store;
        if let Some(replaced) = to.node
            && replaced.thing == Thing::Folder
            && !store.is_empty(replaced.number)?
        {
            return Err(NOT_EMPTY.into());
        }
        if moved.thing == Thing::Folder && to.path.len() > from.path.len() {
            place::check_inside(store, moved.number, &to.path)?;
        }
        store.rename(from.entry()?, to.entry()?, self.clock.now())?;
        Ok(())
    }

    /// Carries out a `rename` whose two paths lead to the same place. Only on the stick, that can
    /// change something: the case of the letters in the name.
    fn change_case(&mut self, place: &Place) -> Result<(), Stop> {
        let (Some(old), Some(new)) = (place.inside(), new_path(place)) else {
            return Ok(());
        };
        if old == new {
            return Ok(());
        }
        let old = old.into();
        self.do_on_stick(Job::Rename { old, new }).map(drop)
    }

    /// Notes what another program sees. `lengths` are those of the paths of its two folders.
    fn let_into(
        &mut self,
        client: ProgramNumber,
        program: ProgramNumber,
        lengths: (u64, u64),
        rights: Rights,
    ) -> Result<(), Stop> {
        if program == client {
            return Err(Error::InvalidArgument(Argument::Word1).into());
        }
        let (top, current) = lengths;
        let place = self.place(client, 0, top, Argument::Word2, AtEnd::Follow)?;
        let current = self.path(client, top, current, Argument::Word3)?;
        let view = if current == "." {
            // Its own current folder can be gone, and the program can still have others.
            place.existing_folder()?;
            view_of(&mut self.clients, client)?.for_other(&place.path, rights)
        } else {
            let current = self.follow(client, &current, AtEnd::Follow)?;
            let top = place;
            // If the second one is missing, that counts before a file at the first one.
            current.existing()?;
            top.existing_folder()?;
            current.existing_folder()?;
            View::new(&top.path, current.path, rights)
        };
        let view = view.ok_or(Error::InvalidArgument(Argument::Word3))?;
        if !view_of(&mut self.clients, client)?.has(rights) {
            return Err(Error::NotAllowed.into());
        }
        memory::check()?;
        let clients = &self.clients;
        let watch = |program| clients.expect(program);
        self.users.let_into(client, program, view, watch)?;
        Ok(())
    }

    /// Ends the watch over programs for which no admission waits any more. The server of the stick
    /// is watched for another reason.
    fn stop_expecting(&mut self, idle: Vec<ProgramNumber>) {
        let sticks = self.sticks.as_ref();
        for program in idle {
            if !sticks.is_some_and(|sticks| sticks.is_server(program)) {
                self.clients.stop_expecting(program);
            }
        }
    }

    /// Copies the first `count` bytes that a job has read to a client. Returns how many.
    ///
    /// # Errors
    /// [`DISK_FAILED`] if these are more than `most`.
    fn take_from_stick(
        &mut self,
        client: ProgramNumber,
        count: u64,
        most: usize,
    ) -> Result<usize, Error> {
        let count = usize::try_from(count).ok().filter(|count| *count <= most);
        let bytes = count.and_then(|count| self.copy.get_mut(..count));
        let bytes = bytes.ok_or(DISK_FAILED)?;
        self.sticks.as_ref().ok_or(DISK_FAILED)?.copy(bytes)?;
        let buffer = self.clients.buffer(client)?;
        // Each buffer has room for what the stick gives at once.
        buffer.write(0, bytes).map_err(|_| DISK_FAILED)?;
        Ok(bytes.len())
    }

    /// Makes sure that the stick of an open file is still there.
    fn check_stick(&mut self, file: &OpenOnStick) -> Result<(), Error> {
        let is_there = self.stick().is_some_and(|stick| stick.id == file.stick);
        is_there.then_some(()).ok_or(DISK_FAILED)
    }

    /// Returns what is known about an open file on the stick.
    fn look_on_stick(&mut self, file: &OpenOnStick) -> Result<Node, Stop> {
        self.check_stick(file)?;
        let path = file.path.clone();
        let found = self.find_on_stick(Job::LookUp { path });
        let found = found.map_err(for_stream)?;
        match found.kind {
            EntryKind::File => Ok(found.node(file.stick)),
            EntryKind::Folder => Err(DISK_FAILED.into()),
        }
    }

    /// Reads from an open file on the stick. Returns how many bytes there are.
    fn read_on_stick(
        &mut self,
        client: ProgramNumber,
        number: u64,
        file: &OpenOnStick,
        most: usize,
        place: Option<u64>,
    ) -> Result<usize, Stop> {
        let stream = self.opened.stream(number)?;
        if !stream.direction().can_read() {
            return Err(Error::NotAllowed.into());
        }
        self.check_stick(file)?;
        let most = most.min(MOST_ON_STICK);
        let position = place.unwrap_or(stream.position());
        let read = self.do_on_stick(Job::Read {
            path: file.path.clone(),
            position,
            count: most,
        });
        let count = read.map_err(for_stream)?.first;
        let count = self.take_from_stick(client, count, most)?;
        if place.is_none() {
            self.opened.set_position(number, behind(position, count));
        }
        Ok(count)
    }

    /// Writes to an open file on the stick. Returns how many bytes it has taken.
    fn write_on_stick(
        &mut self,
        number: u64,
        file: &OpenOnStick,
        count: usize,
        place: Option<u64>,
    ) -> Result<usize, Stop> {
        let stream = self.opened.stream(number)?;
        if !stream.direction().can_write() {
            return Err(Error::NotAllowed.into());
        }
        self.check_stick(file)?;
        // The client sends the rest again.
        let count = count.min(MOST_ON_STICK);
        let position = place.unwrap_or(stream.position());
        let goes_to_end = place.is_none() && stream.appends();
        // The bytes stay in the buffer of the client until the job begins.
        let written = self.do_on_stick(Job::Write {
            path: file.path.clone(),
            position: if goes_to_end { END } else { position },
            count,
        });
        let written = written.map_err(for_stream)?;
        let taken = usize::try_from(written.first).ok();
        let taken = taken.filter(|taken| (1..=count).contains(taken));
        let taken = taken.ok_or(DISK_FAILED)?;
        if place.is_none() {
            let end = if goes_to_end {
                written.second
            } else {
                behind(position, taken)
            };
            self.opened.set_position(number, end);
        }
        Ok(taken)
    }

    /// Makes sure that a client uses a stream.
    fn check_use(&self, client: ProgramNumber, stream: u64) -> Result<(), Error> {
        let uses = self.users.uses(client, stream);
        uses.then_some(()).ok_or(Error::NotFound)
    }

    /// Returns the answer to a client that asks for its buffer. The first ones get a large one, so
    /// that they can write much at once, and late ones a small one. It never changes afterwards.
    fn open_buffer(&mut self, client: ProgramNumber) -> Result<Buffer, Error> {
        if self.clients.count_buffers(SMALL) >= FULL_BUFFERS {
            return self.clients.open_buffer(client, SMALL);
        }
        if self.clients.count_buffers(LARGE) < LARGE_BUFFERS {
            match self.clients.open_buffer(client, LARGE) {
                // A smaller one can still fit.
                Err(Error::LimitReached | Error::OutOfMemory) => {}
                answer => return answer,
            }
        }
        self.clients.open_buffer(client, PAGES)
    }

    /// Returns how many bytes a client wants to read or write, and checks everything that is the
    /// same for both.
    fn check_count(
        &mut self,
        client: ProgramNumber,
        stream: u64,
        count: u64,
        place: Option<u64>,
    ) -> Result<usize, Error> {
        let size = self.clients.buffer(client)?.size();
        let count = usize::try_from(count).ok();
        let count = count.filter(|count| (1..=size).contains(count));
        let count = count.ok_or(Error::InvalidArgument(Argument::Word2))?;
        if place.is_some_and(|place| Position::new(place).is_none()) {
            return Err(Error::InvalidArgument(Argument::Word3));
        }
        self.check_use(client, stream)?;
        Ok(count)
    }

    /// Reads from an open file, at `place` or at the position. Returns how many bytes there are.
    fn read(
        &mut self,
        client: ProgramNumber,
        stream: u64,
        most: u64,
        place: Option<u64>,
    ) -> Result<u64, Stop> {
        let most = self.check_count(client, stream, most, place)?;
        if let Some(file) = self.opened.stream(stream)?.on_stick() {
            let count = self.read_on_stick(client, stream, file, most, place)?;
            return Ok(in_64_bits(count));
        }
        let bytes = self.copy.get_mut(..most).unwrap_or_default();
        let count = self.opened.read(stream, place, bytes)?;
        let bytes = bytes.get(..count).unwrap_or_default();
        let written = self.clients.buffer(client)?.write(0, bytes);
        written.map_err(|_| Error::InvalidArgument(Argument::Word2))?;
        Ok(in_64_bits(count))
    }

    /// Writes to an open file in the same way. Returns how many bytes it has taken.
    fn write(
        &mut self,
        client: ProgramNumber,
        stream: u64,
        count: u64,
        place: Option<u64>,
    ) -> Result<u64, Stop> {
        let count = self.check_count(client, stream, count, place)?;
        if let Some(file) = self.opened.stream(stream)?.on_stick() {
            let count = self.write_on_stick(stream, file, count, place)?;
            return Ok(in_64_bits(count));
        }
        let bytes = self.copy.get_mut(..count).unwrap_or_default();
        let read = self.clients.buffer(client)?.read(0, bytes);
        read.map_err(|_| Error::InvalidArgument(Argument::Word2))?;
        let clock = &mut self.clock;
        let count = self.opened.write(stream, place, bytes, || clock.now())?;
        Ok(in_64_bits(count))
    }

    /// Carries out a request for streams.
    fn streams(
        &mut self,
        client: ProgramNumber,
        request: streams::Request,
    ) -> Result<streams::Answer, Stop> {
        use streams::{Answer, Request};
        match request {
            Request::Describe => Ok(Answer::Describe {
                version: streams::VERSION,
            }),
            // It is the same one for both protocols.
            Request::Buffer => {
                let buffer = self.open_buffer(client)?;
                Ok(Answer::Buffer(buffer))
            }
            Request::Read { stream, most } => {
                let count = self.read(client, stream, most, None)?;
                Ok(Answer::Read { count })
            }
            Request::Write { stream, count } => {
                let count = self.write(client, stream, count, None)?;
                Ok(Answer::Write { count })
            }
            // A file never lets anybody wait.
            Request::ReadNow { stream, most } => {
                let count = self.read(client, stream, most, None)?;
                Ok(Answer::ReadNow { count })
            }
            Request::WriteNow { stream, count } => {
                let count = self.write(client, stream, count, None)?;
                Ok(Answer::WriteNow { count })
            }
            Request::Ready { stream, direction } => {
                self.check_use(client, stream)?;
                let made_for = self.opened.stream(stream)?.direction();
                let (ready, _) = split(direction, made_for, |_| true);
                Ok(Answer::Ready {
                    ready,
                    is_gone: false,
                })
            }
            // `request` has done what this needs.
            Request::Listen { .. } => Ok(Answer::Listen),
            Request::Close { stream } => {
                let opened = &mut self.opened;
                self.users
                    .close(client, stream, |stream| opened.end(stream))?;
                Ok(Answer::Close)
            }
            Request::Admit { stream, program } => {
                memory::check()?;
                let clients = &self.clients;
                let watch = |program| clients.expect(program);
                self.users.let_in(client, program, stream, watch)?;
                Ok(Answer::Admit)
            }
            Request::TakeBack { program } => {
                let opened = &mut self.opened;
                let idle = self
                    .users
                    .take_back(client, program, |stream| opened.end(stream));
                self.stop_expecting(idle);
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

/// Returns what to do with a link at the end of a path, for the requests that can choose.
const fn at_end(follow: bool) -> AtEnd {
    if follow { AtEnd::Follow } else { AtEnd::Choose }
}

/// How entries are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    /// As for `list`, without links.
    Short,
    /// As for `entries`.
    Long,
}

/// Entries that are put into a buffer.
struct Listing<'a> {
    /// The room that is left.
    rest: &'a mut [u8],
    /// How they are written.
    form: Form,
    /// How many bytes they have so far.
    bytes: usize,
    /// Whether one has not fitted. Then none is added any more.
    is_full: bool,
}

impl<'a> Listing<'a> {
    /// Has no entry yet.
    const fn new(rest: &'a mut [u8], form: Form) -> Self {
        Self {
            rest,
            form,
            bytes: 0,
            is_full: false,
        }
    }

    /// Adds an entry. Returns whether another one can follow.
    fn add(&mut self, name: &str, node: Node) -> bool {
        if self.is_full || (self.form == Form::Short && node.thing == Thing::Link) {
            return !self.is_full;
        }
        let length = match self.form {
            Form::Short => Entry {
                name,
                kind: node.kind(),
                size: node.size,
                time: node.time.seconds(),
            }
            .write_to(self.rest),
            Form::Long => LongEntry {
                name,
                thing: node.thing,
                size: node.size,
                time: node.time,
                number: node.number.get(),
            }
            .write_to(self.rest),
        };
        if let Some(length) = length {
            self.bytes = self.bytes.saturating_add(length);
            let whole = core::mem::take(&mut self.rest);
            self.rest = whole.get_mut(length..).unwrap_or_default();
        } else {
            self.is_full = true;
        }
        !self.is_full
    }

    /// Returns how many bytes the entries have, and whether one has not fitted.
    const fn end(self) -> (usize, bool) {
        (self.bytes, self.is_full)
    }
}

/// Returns the path on the stick that something gets there: the folder as it is written, and the
/// name as in the request. `None` for `/usb` itself, and for everything that is not on the stick.
fn new_path(place: &Place) -> Option<String> {
    let (_, name) = usb::split(&place.on_stick.as_ref()?.asked)?;
    let (above, _) = usb::split(place.inside()?)?;
    Some(usb::join(above, name))
}

/// Returns why a request for a stream has failed. An open file cannot disappear, so an error
/// about its path means that something is wrong with the stick.
fn for_stream(stop: Stop) -> Stop {
    match stop {
        Stop::Error(Error::NotFound | NOT_A_FOLDER | IS_A_FOLDER) => DISK_FAILED.into(),
        stop => stop,
    }
}

/// Converts a size. It has 64 bits already.
fn in_64_bits(size: usize) -> u64 {
    u64::try_from(size).unwrap_or(u64::MAX)
}

/// The part that waits for the stick.
impl<K: Clock, C: RootCalls, S: Store> FileServer<K, C, S> {
    /// Carries out a request, or as much of it as is possible now. Apart from changes of the
    /// stick, nothing changes before it has all results.
    fn carry_out(
        &mut self,
        client: ProgramNumber,
        request: Request,
    ) -> Result<AnswerTo<Request>, Stop> {
        self.turn.start();
        Ok(match request {
            Either::First(request) => Either::First(self.files(client, request)?),
            Either::Second(request) => Either::Second(self.streams(client, request)?),
        })
    }

    /// Returns whether a job is in progress.
    fn is_busy(&self) -> bool {
        self.sticks.as_ref().is_some_and(StickService::is_busy)
    }

    /// Puts a request into the queue. It needs the stick that is there now.
    fn enqueue(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<AnswerTo<Request>>, Error> {
        let stick = self.stick().ok_or(DISK_FAILED)?.id;
        self.queue.check_room()?;
        memory::check()?;
        self.queue.add(Waiting {
            client: call.client(),
            request,
            stick,
            kept: Some(call.keep()?),
            turn: core::mem::take(&mut self.turn).wait(),
        });
        if !self.is_busy() {
            self.go_on(call);
        }
        Ok(Outcome::Kept)
    }

    /// Goes on with the requests in the queue, until one of them needs a job that is not finished.
    /// Each one that needs no other job gets its answer.
    fn go_on(&mut self, context: &mut Context<'_, Request>) {
        while let Some(first) = self.queue.first() {
            if let Some(sticks) = self.sticks.as_mut().filter(|sticks| sticks.is_busy()) {
                let Some(result) = sticks.result() else {
                    return;
                };
                if first.kept.is_none() {
                    // Its program is gone. The job was the last one for it.
                    self.queue.finish();
                    continue;
                }
                first.turn.add(result);
            }
            let (client, request, stick) = (first.client, first.request, first.stick);
            self.turn = core::mem::take(&mut first.turn);
            let result = if self.turn.is_new() && self.stick().map(|now| now.id) != Some(stick) {
                // What the program wants to change was on another stick.
                Err(DISK_FAILED.into())
            } else {
                self.carry_out(client, request)
            };
            let answer = match result {
                Ok(answer) => Ok(answer),
                Err(Stop::Error(error)) => Err(error),
                Err(Stop::Job(job)) => match self.begin(client, stick, &job) {
                    Ok(()) => {
                        if let Some(first) = self.queue.first() {
                            first.turn = core::mem::take(&mut self.turn);
                        }
                        return;
                    }
                    Err(error) => Err(error),
                },
            };
            if let Some(kept) = self.queue.finish().and_then(|one| one.kept) {
                context.answer(kept, answer);
            }
        }
    }

    /// Begins a job for a client.
    fn begin(&mut self, client: ProgramNumber, stick: StickId, job: &Job) -> Result<(), Error> {
        let bytes = if let Job::Write { count, .. } = *job {
            let bytes = self.copy.get_mut(..count).unwrap_or_default();
            let copied = self.clients.buffer(client)?.read(0, bytes);
            copied.map_err(|_| Error::InvalidArgument(Argument::Word2))?;
            &*bytes
        } else {
            &[]
        };
        let sticks = self.sticks.as_mut().ok_or(DISK_FAILED)?;
        sticks.begin(stick, job, bytes)
    }
}

impl<K: Clock, C: RootCalls, S: Store> Server for FileServer<K, C, S> {
    type Request = Request;

    fn request(
        &mut self,
        request: Self::Request,
        call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<AnswerTo<Self::Request>>, Error> {
        let client = call.client();
        self.arrive(client)?;
        if let Either::Second(streams::Request::Listen { .. }) = request {
            // There will never be anything to say, so the Notification need not stay.
            call.try_notification()?;
        }
        self.turn = Turn::default();
        match self.carry_out(client, request) {
            Ok(answer) => Ok(Outcome::Answer(answer)),
            Err(Stop::Error(error)) => Err(error),
            // When its turn comes, it begins again.
            Err(Stop::Job(_)) => self.enqueue(request, call),
        }
    }

    /// The root program signals when a client or `stick` has ended, and `stick` when a job is
    /// finished.
    fn signal(&mut self, _bits: u64, context: &mut Context<'_, Self::Request>) {
        while let Ok(Some(ended)) = self.root.next_gone() {
            if let Some(sticks) = &mut self.sticks {
                sticks.hear_of_end(ended);
            }
            // It can also be one that has only been admitted.
            self.clients.forget_one(ended);
            let opened = &mut self.opened;
            let idle = self.users.forget(ended, |stream| opened.end(stream));
            self.stop_expecting(idle);
            let is_busy = self.is_busy();
            if let Some(kept) = self.queue.leave(ended, is_busy) {
                // Nobody gets it, but it frees the Reply.
                context.answer(kept, Err(Error::Gone));
            }
        }
        self.go_on(context);
    }

    fn given_up(&mut self, client: ProgramNumber) {
        // The loop has answered already.
        let _ = self.queue.leave(client, self.is_busy());
    }
}
