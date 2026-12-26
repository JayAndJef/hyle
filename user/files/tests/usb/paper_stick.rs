//! An imitation of the server `stick`, as `docs/spec/stick.md` describes it for `files`. Its files
//! are on paper, and a job is finished only when the test wants that.

use std::collections::BTreeMap;

use abi::SlotName;
use protocol::files::{
    Create, DISK_FAILED, Entry, EntryKind, FULL, How, IS_A_FOLDER, MAX_GAP, NOT_A_FOLDER,
    NOT_EMPTY, TOO_FAR,
};
use protocol::memory::Pages;
use protocol::stick::{
    Answer, BUFFER_PAGES, DATA, END, MAX_BYTES, MAX_PATH, Outcome as Values, Request, SECOND,
    VERSION,
};
use protocol::{Argument, Error, ProgramNumber};
use runtime::clients::Clients;
use runtime::root::RootCalls;
use runtime::server::{Call, Context, Outcome, Server};

/// The time of everything that a job makes or changes.
pub const NOW: u64 = 2_000;

/// The slot of the server for the Notification of its client.
const LISTENER: SlotName = SlotName::own(77);

/// A file or folder on the stick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: EntryKind,
    pub bytes: Vec<u8>,
    pub time: u64,
}

/// A stick with its files, by their paths as they are written. The top is not in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paper {
    pub items: BTreeMap<String, Item>,
    pub is_writable: bool,
    /// The most bytes in a file.
    pub largest: usize,
    /// How many bytes of entries fit into one answer.
    pub room: usize,
}

impl Paper {
    /// Has these files and folders. A path with `/` at its end is a folder, and a file has its own
    /// path as its contents. Folders on the way must come first.
    pub fn with(paths: &[&str]) -> Self {
        let mut items = BTreeMap::new();
        for path in paths {
            let (path, item) = match path.strip_suffix('/') {
                Some(folder) => (folder, folder_at(1_000)),
                None => (*path, file_at(path.as_bytes(), 1_000)),
            };
            items.insert(path.into(), item);
        }
        Self {
            items,
            is_writable: true,
            largest: usize::MAX,
            room: 65_536,
        }
    }

    /// Returns the paths of everything, with one space between two. Folders end with `/`.
    pub fn paths(&self) -> String {
        let paths = self.items.iter().map(|(path, item)| match item.kind {
            EntryKind::File => path.clone(),
            EntryKind::Folder => format!("{path}/"),
        });
        paths.collect::<Vec<_>>().join(" ")
    }

    /// Returns what is there. The top is a folder without a time.
    fn item(&self, path: &str) -> Item {
        let item = self.items.get(path).cloned();
        item.unwrap_or_else(|| folder_at(0))
    }

    /// Returns the names in a folder, in the order of their bytes.
    fn names(&self, folder: &str) -> Vec<String> {
        let start = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let inside = self.items.keys().filter_map(|path| {
            let name = path.strip_prefix(&start)?;
            (!name.contains('/')).then(|| name.to_string())
        });
        inside.collect()
    }

    /// Returns the path as it is written. If several names fit, only the one that is written
    /// exactly like this counts.
    fn find(&self, path: &str) -> Result<String, Error> {
        let mut written = String::new();
        for name in path.split('/').filter(|name| !name.is_empty()) {
            if self.item(&written).kind == EntryKind::File {
                return Err(NOT_A_FOLDER);
            }
            let names = self.names(&written);
            let fitting: Vec<_> = names
                .iter()
                .filter(|other| other.to_uppercase() == name.to_uppercase())
                .collect();
            let found = match *fitting {
                [one] => one,
                _ => *fitting
                    .iter()
                    .find(|other| **other == name)
                    .ok_or(Error::NotFound)?,
            };
            written = join(&written, found);
        }
        Ok(written)
    }

    /// Returns where something new goes: the folder as it is written, and the name as asked for.
    fn place(&self, path: &str) -> Result<String, Error> {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let folder = self.find(folder)?;
        if self.item(&folder).kind == EntryKind::File {
            return Err(NOT_A_FOLDER);
        }
        Ok(join(&folder, name))
    }

    /// Makes sure that this place can be written, and that FAT allows the name.
    fn check_name(&self, path: &str) -> Result<(), Error> {
        let name = path.rsplit('/').next().unwrap();
        let is_wrong = |one: char| matches!(one, '"' | '*' | '<' | '>' | '?' | '\\' | '|');
        let is_wrong = name.contains(is_wrong) || name.ends_with(['.', ' ']);
        if self.is_writable && !is_wrong {
            Ok(())
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Renames, by the rules of `rename` in `files`.
    fn rename(&mut self, old: &str, new: &str) -> Result<(), Error> {
        let from = self.find(old)?;
        let to = self.place(new)?;
        self.check_name(&to)?;
        let there = match self.find(new) {
            Err(Error::NotFound) => None,
            there => Some(there?),
        };
        let moved = self.item(&from);
        if let Some(there) = there.filter(|there| *there != from) {
            if starts_in(&there, &from) {
                return Err(Error::InvalidArgument(Argument::Word2));
            }
            match (moved.kind, self.item(&there).kind) {
                (EntryKind::File, EntryKind::Folder) => return Err(IS_A_FOLDER),
                (EntryKind::Folder, EntryKind::File) => return Err(NOT_A_FOLDER),
                _ if !self.names(&there).is_empty() => return Err(NOT_EMPTY),
                _ => {}
            }
            self.items.remove(&there);
        } else if starts_in(&to, &from) {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        let items = std::mem::take(&mut self.items);
        for (path, item) in items {
            let path = if path == from || starts_in(&path, &from) {
                format!("{to}{}", &path[from.len()..])
            } else {
                path
            };
            self.items.insert(path, item);
        }
        Ok(())
    }

    /// Opens a file. Returns its path.
    fn open(&mut self, path: &str, how: How) -> Result<String, Error> {
        let How::Write { create, empty, .. } = how else {
            return self.file(path);
        };
        let found = match self.find(path) {
            Err(Error::NotFound) if create != Create::Never => {
                let place = self.place(path)?;
                self.check_name(&place)?;
                self.items.insert(place.clone(), file_at(b"", NOW));
                return Ok(place);
            }
            Ok(_) if create == Create::MustBeNew => return Err(Error::AlreadyExists),
            _ => self.file(path)?,
        };
        self.check_name(&found)?;
        if empty {
            self.items.insert(found.clone(), file_at(b"", NOW));
        }
        Ok(found)
    }

    /// Finds a file.
    fn file(&self, path: &str) -> Result<String, Error> {
        let path = self.find(path)?;
        match self.item(&path).kind {
            EntryKind::File => Ok(path),
            EntryKind::Folder => Err(IS_A_FOLDER),
        }
    }

    /// Writes to a file. Returns how many bytes that are, and its new size.
    fn write(&mut self, path: &str, position: u64, bytes: &[u8]) -> Result<(usize, usize), Error> {
        let path = self.file(path)?;
        self.check_name(&path)?;
        let largest = self.largest;
        let file = self.items.get_mut(&path).unwrap();
        let size = file.bytes.len();
        let position = if position == END {
            size
        } else if position > size as u64 + MAX_GAP {
            return Err(TOO_FAR);
        } else {
            usize::try_from(position).unwrap()
        };
        let count = largest.saturating_sub(position).min(bytes.len());
        if count == 0 {
            return Err(FULL);
        }
        let end = position + count;
        file.bytes.resize(size.max(end), 0);
        file.bytes[position..end].copy_from_slice(&bytes[..count]);
        file.time = NOW;
        Ok((count, file.bytes.len()))
    }
}

/// Returns whether this path leads into the folder.
fn starts_in(path: &str, folder: &str) -> bool {
    let rest = path.strip_prefix(folder);
    rest.is_some_and(|rest| rest.starts_with('/'))
}

/// Returns the path of something in a folder.
fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.into()
    } else {
        format!("{folder}/{name}")
    }
}

/// Returns a file with these bytes.
pub fn file_at(bytes: &[u8], time: u64) -> Item {
    Item {
        kind: EntryKind::File,
        bytes: bytes.into(),
        time,
    }
}

/// Returns a folder.
pub fn folder_at(time: u64) -> Item {
    Item {
        kind: EntryKind::Folder,
        bytes: Vec::new(),
        time,
    }
}

/// A job as it has begun, with what was in the buffer then.
#[derive(Clone, Debug)]
struct Job {
    request: Request,
    path: String,
    second: String,
    bytes: Vec<u8>,
}

/// What a job puts into the buffer: a path at the start, or data.
enum Read {
    Path(String, Values),
    Data(Vec<u8>, Values),
}

/// The server.
pub struct StickServer<C> {
    clients: Clients<(), 1, C>,
    /// Who hears of finished jobs.
    listener: Option<ProgramNumber>,
    /// The number of the stick of now, and its files.
    stick: Option<(u64, Paper)>,
    /// The number of the last stick.
    last: u64,
    /// The job in progress.
    job: Option<Job>,
    /// Its result, as soon as it is finished.
    result: Option<Result<Values, Error>>,
    /// All jobs so far, in words.
    pub jobs: Vec<String>,
    /// Lets jobs fail: how many work before that, and the error.
    pub failure: Option<(usize, Error)>,
    /// Lets `buffer` fail.
    pub is_full: bool,
    /// How many Pages the buffer has.
    pub pages: u64,
    /// Lets `listen` fail.
    pub is_deaf: bool,
    /// Returns this in place of what the job says.
    pub lie: Option<Values>,
    /// Puts this path into the buffer in place of the right one.
    pub wrong_path: Option<Vec<u8>>,
    /// How often somebody has asked for the state.
    pub asked: usize,
}

impl<C: RootCalls> StickServer<C> {
    /// Has no stick.
    pub fn new(clients: Clients<(), 1, C>) -> Self {
        Self {
            clients,
            listener: None,
            stick: None,
            last: 0,
            job: None,
            result: None,
            jobs: Vec::new(),
            failure: None,
            is_full: false,
            pages: BUFFER_PAGES,
            is_deaf: false,
            lie: None,
            wrong_path: None,
            asked: 0,
        }
    }

    /// Plugs a stick in.
    pub fn plug_in(&mut self, paper: Paper) {
        self.last += 1;
        self.stick = Some((self.last, paper));
    }

    /// Pulls the stick out, and returns what was on it.
    pub fn pull_out(&mut self) -> Paper {
        self.stick.take().unwrap().1
    }

    /// Returns the files.
    pub fn paper(&mut self) -> &mut Paper {
        &mut self.stick.as_mut().unwrap().1
    }

    /// Returns the number of the stick.
    pub fn number(&self) -> u64 {
        self.stick.as_ref().map_or(0, |(number, _)| *number)
    }

    /// Returns whether a job is in progress.
    pub fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    /// Checks a request for a job, in the order of the page.
    fn begin(&mut self, client: ProgramNumber, request: Request) -> Result<(), Error> {
        let buffer = self.clients.buffer(client)?;
        if self.listener != Some(client) {
            return Err(Error::NotAllowed);
        }
        let wrong = |argument| Error::InvalidArgument(argument);
        let text = |place: usize, length: u64, argument| {
            if length > MAX_PATH {
                return Err(wrong(argument));
            }
            let mut bytes = vec![0; usize::try_from(length).unwrap()];
            buffer.read(place as u64, &mut bytes).unwrap();
            let text = String::from_utf8(bytes).map_err(|_| wrong(argument))?;
            let is_right = |name: &str| !matches!(name, "" | "." | "..") && !name.contains('\0');
            if text.is_empty() || text.split('/').all(is_right) {
                Ok(text)
            } else {
                Err(wrong(argument))
            }
        };
        let count = |bytes: u64| {
            let is_right = (1..=MAX_BYTES).contains(&bytes);
            is_right.then_some(bytes).ok_or(wrong(Argument::Word4))
        };
        let (stick, path, second, bytes) = match request {
            Request::List { stick, path, after } => {
                let path = text(0, path, Argument::Word2)?;
                (stick, path, text(SECOND, after, Argument::Word3)?, 0)
            }
            Request::Rename { stick, path, new } => {
                let path = text(0, path, Argument::Word2)?;
                (stick, path, text(SECOND, new, Argument::Word3)?, 0)
            }
            Request::Write {
                stick, path, bytes, ..
            } => {
                let path = text(0, path, Argument::Word2)?;
                (stick, path, String::new(), count(bytes)?)
            }
            Request::Read {
                stick, path, bytes, ..
            } => {
                count(bytes)?;
                (stick, text(0, path, Argument::Word2)?, String::new(), 0)
            }
            Request::LookUp { stick, path }
            | Request::MakeFolder { stick, path }
            | Request::Remove { stick, path, .. }
            | Request::Open { stick, path, .. } => {
                (stick, text(0, path, Argument::Word2)?, String::new(), 0)
            }
            _ => return Err(Error::UnknownOperation),
        };
        if self.job.is_some() || self.result.is_some() {
            return Err(Error::AlreadyExists);
        }
        if stick == 0 || self.stick.as_ref().map(|(number, _)| *number) != Some(stick) {
            return Err(Error::NotFound);
        }
        let mut data = vec![0; usize::try_from(bytes).unwrap()];
        buffer.read(DATA as u64, &mut data).unwrap();
        self.jobs.push(in_words(&request, &path, &second));
        self.job = Some(Job {
            request,
            path,
            second,
            bytes: data,
        });
        Ok(())
    }

    /// Finishes the job, if there is one: carries it out, and puts what it has read into the
    /// buffer.
    fn finish(&mut self) -> bool {
        let Some(job) = self.job.take() else {
            return false;
        };
        let result = match &mut self.failure {
            Some((0, error)) => Err(*error),
            failure => {
                if let Some((rest, _)) = failure {
                    *rest -= 1;
                }
                self.carry_out(&job)
            }
        };
        let buffer = self.listener.and_then(|one| self.clients.buffer(one).ok());
        let Some(buffer) = buffer else {
            // The client has ended.
            return false;
        };
        let mut values = result.map(|result| match result {
            Read::Path(path, values) => {
                let path = self.wrong_path.clone().unwrap_or(path.into_bytes());
                buffer.write(0, &path).unwrap();
                values
            }
            Read::Data(bytes, values) => {
                buffer.write(DATA as u64, &bytes).unwrap();
                values
            }
        });
        if let (Some(lie), Ok(values)) = (self.lie, &mut values) {
            *values = lie;
        }
        self.result = Some(values);
        true
    }

    fn carry_out(&mut self, job: &Job) -> Result<Read, Error> {
        let stick = job_stick(&job.request);
        let paper = match &mut self.stick {
            Some((number, paper)) if *number == stick => paper,
            _ => return Err(DISK_FAILED),
        };
        let values = |first: usize, second: usize| Values {
            first: first as u64,
            second: second as u64,
            third: 0,
        };
        let nothing = Ok(Read::Data(Vec::new(), Values::default()));
        let found = |paper: &Paper, path: String| {
            let item = paper.item(&path);
            let values = Values {
                first: item.kind.number(),
                second: item.bytes.len() as u64,
                third: item.time,
            };
            Ok(Read::Path(path, values))
        };
        match job.request {
            Request::LookUp { .. } => {
                let path = paper.find(&job.path)?;
                found(paper, path)
            }
            Request::Open { how, .. } => {
                let path = paper.open(&job.path, how)?;
                found(paper, path)
            }
            Request::List { .. } => {
                let folder = paper.find(&job.path)?;
                if paper.item(&folder).kind == EntryKind::File {
                    return Err(NOT_A_FOLDER);
                }
                let mut bytes = Vec::new();
                for name in paper.names(&folder) {
                    if name <= job.second {
                        continue;
                    }
                    let item = paper.item(&join(&folder, &name));
                    let entry = Entry {
                        name: &name,
                        kind: item.kind,
                        size: item.bytes.len() as u64,
                        time: item.time,
                    };
                    let mut one = [0; 300];
                    let length = entry.write_to(&mut one).unwrap();
                    if bytes.len() + length > paper.room {
                        let values = values(bytes.len(), 1);
                        return Ok(Read::Data(bytes, values));
                    }
                    bytes.extend(&one[..length]);
                }
                let values = values(bytes.len(), 0);
                Ok(Read::Data(bytes, values))
            }
            Request::MakeFolder { .. } => {
                match paper.find(&job.path) {
                    Err(Error::NotFound) => {}
                    Ok(_) => return Err(Error::AlreadyExists),
                    Err(error) => return Err(error),
                }
                let place = paper.place(&job.path)?;
                paper.check_name(&place)?;
                paper.items.insert(place, folder_at(NOW));
                nothing
            }
            Request::Remove { kind, .. } => {
                let path = paper.find(&job.path)?;
                match (kind, paper.item(&path).kind) {
                    (EntryKind::File, EntryKind::Folder) => return Err(IS_A_FOLDER),
                    (EntryKind::Folder, EntryKind::File) => return Err(NOT_A_FOLDER),
                    _ if !paper.is_writable => return Err(Error::NotAllowed),
                    _ if !paper.names(&path).is_empty() => return Err(NOT_EMPTY),
                    _ => {}
                }
                paper.items.remove(&path);
                nothing
            }
            Request::Rename { .. } => {
                paper.rename(&job.path, &job.second)?;
                nothing
            }
            Request::Read {
                position, bytes, ..
            } => {
                let file = paper.item(&paper.file(&job.path)?).bytes;
                let start = usize::try_from(position).unwrap().min(file.len());
                let end = file
                    .len()
                    .min(start.saturating_add(usize::try_from(bytes).unwrap()));
                let bytes = file[start..end].to_vec();
                let values = values(bytes.len(), 0);
                Ok(Read::Data(bytes, values))
            }
            Request::Write { position, .. } => {
                let (count, size) = paper.write(&job.path, position, &job.bytes)?;
                Ok(Read::Data(Vec::new(), values(count, size)))
            }
            _ => panic!("`begin` lets only jobs through"),
        }
    }
}

/// Returns the number of the stick in a job.
fn job_stick(request: &Request) -> u64 {
    match *request {
        Request::LookUp { stick, .. }
        | Request::List { stick, .. }
        | Request::MakeFolder { stick, .. }
        | Request::Remove { stick, .. }
        | Request::Rename { stick, .. }
        | Request::Read { stick, .. }
        | Request::Write { stick, .. }
        | Request::Open { stick, .. } => stick,
        _ => 0,
    }
}

/// Describes a job.
fn in_words(request: &Request, path: &str, second: &str) -> String {
    match *request {
        Request::LookUp { .. } => format!("look_up {path}"),
        Request::List { .. } => format!("list {path} {second}"),
        Request::MakeFolder { .. } => format!("make_folder {path}"),
        Request::Remove { kind, .. } => format!("remove {path} {}", kind.number()),
        Request::Rename { .. } => format!("rename {path} {second}"),
        Request::Read {
            position, bytes, ..
        } => format!("read {path} {position} {bytes}"),
        Request::Write {
            position, bytes, ..
        } if position == END => format!("write {path} end {bytes}"),
        Request::Write {
            position, bytes, ..
        } => format!("write {path} {position} {bytes}"),
        Request::Open { how, .. } => format!("open {path} {}", how.number()),
        _ => panic!("no job"),
    }
}

impl<C: RootCalls> Server for StickServer<C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        Ok(Outcome::Answer(match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Buffer => {
                if self.is_full || self.job.is_some() && self.listener != Some(client) {
                    return Err(Error::LimitReached);
                }
                let pages = Pages::new(self.pages).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::Listen { .. } => {
                if self.is_deaf {
                    return Err(Error::OutOfMemory);
                }
                self.clients.find_or_add(client)?;
                call.take_notification(LISTENER)?;
                self.listener = Some(client);
                Answer::Listen
            }
            Request::State => {
                self.asked += 1;
                let stick = self.stick.as_ref();
                Answer::State {
                    stick: self.number(),
                    is_writable: stick.is_some_and(|(_, paper)| paper.is_writable),
                }
            }
            Request::Result if self.job.is_some() => Answer::Result(None),
            Request::Result => {
                let result = self.result.take().ok_or(Error::NotFound)?;
                Answer::Result(Some(result?))
            }
            job => {
                self.begin(client, job)?;
                match job {
                    Request::LookUp { .. } => Answer::LookUp,
                    Request::List { .. } => Answer::List,
                    Request::MakeFolder { .. } => Answer::MakeFolder,
                    Request::Remove { .. } => Answer::Remove,
                    Request::Rename { .. } => Answer::Rename,
                    Request::Read { .. } => Answer::Read,
                    Request::Write { .. } => Answer::Write,
                    _ => Answer::Open,
                }
            }
        }))
    }

    /// The test signals with 1 when a client has ended, and with 2 to finish the job.
    fn signal(&mut self, bits: u64, context: &mut Context<'_, Request>) {
        if bits & 1 != 0 {
            let listener = &mut self.listener;
            self.clients.forget_ended(|client, ()| {
                if *listener == Some(client) {
                    *listener = None;
                }
            });
        }
        if bits & 2 != 0 && self.finish() {
            assert!(context.signal(LISTENER));
        }
    }
}
