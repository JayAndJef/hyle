//! The file server in its simplest form: a list of paths with what is there. `random` compares
//! the real one with it. The header there explains how both work together.
//!
//! **A request takes two steps.** [`Model::judge`] says which answers the pages allow, and
//! changes nothing. Its functions list the errors in the order of the pages, so they can be
//! read next to them. Then [`Model::carry_out`] gets the answer of the server, checks each word
//! and the buffer, and does the same to the list.
//!
//! **What only the server can choose,** the model learns from the answers and checks later: the
//! numbers of streams, files and buffers, and how much of the bytes one request takes.
//!
//! **Where the pages leave an answer open,** the model allows several. Then it goes on with the
//! one that the server has given.
//!
//! **With a disk,** it has the free blocks from the last answer to `space`. The page says when
//! these are too few: if there is no room for the first byte. Everything in `/bin` counts in RAM
//! as always.
//!
//! What it does not know: paths of more than 4,096 bytes, and more than 128 programs. The random
//! sequences never get there.
#![expect(
    clippy::unwrap_used,
    clippy::unreachable,
    reason = "a test fails by panicking"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Deref;

use protocol::Error;
use protocol::files::{FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, TOO_FAR};

use crate::common::*;
use crate::place::{self, ON_DISK};

/// The most streams that a program can use.
const MAX_STREAMS: usize = 32;

/// The most admissions of a program that can wait.
const MAX_WAITING: usize = 64;

/// The bytes of a path or a name, which a failed test shows as text.
#[derive(Clone)]
pub struct Text(pub Vec<u8>);

impl Text {
    pub fn new(text: impl AsRef<[u8]>) -> Self {
        Self(text.as_ref().to_vec())
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self.0.escape_ascii())
    }
}

impl Deref for Text {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

/// A request, with the text that goes into the buffer.
#[derive(Clone, Debug)]
pub enum Request {
    /// Of this protocol.
    Describe(u64),
    /// Of this protocol.
    Buffer(u64),
    Open {
        path: Text,
        how: u64,
    },
    List {
        path: Text,
        after: Text,
    },
    MakeFolder {
        path: Text,
    },
    Remove {
        path: Text,
        kind: u64,
    },
    Rename {
        old: Text,
        new: Text,
    },
    LookUp {
        path: Text,
    },
    MoveTo {
        stream: u64,
        position: u64,
    },
    AdmitTo {
        program: u64,
        top: Text,
        current: Text,
        rights: u64,
    },
    SetFolder {
        path: Text,
    },
    Folder,
    Space,
    Read {
        stream: u64,
        most: u64,
    },
    /// The bytes are those of [`pattern`].
    Write {
        stream: u64,
        count: u64,
        first: u8,
    },
    Close {
        stream: u64,
    },
    Admit {
        stream: u64,
        program: u64,
    },
    TakeBack {
        program: u64,
    },
    Kind {
        stream: u64,
    },
    /// A label that no operation has.
    Unknown(u64),
    /// The same request with a word that it does not use, and that is not 0.
    Spoiled(Box<Request>),
}

/// Returns the bytes of a [`Request::Write`].
pub fn pattern(count: u64, first: u8) -> Vec<u8> {
    let count = usize::try_from(count).unwrap();
    let part: Vec<u8> = (0..251).map(|byte| byte ^ first).collect();
    let mut bytes = part.repeat(count / part.len() + 1);
    bytes.truncate(count);
    bytes
}

/// A file or a folder.
struct Thing {
    /// The bytes of a file. `None` for a folder.
    contents: Option<Vec<u8>>,
    /// The times that the last change can have. There are several only where the page leaves it
    /// open, and only until the server has said one.
    times: Vec<u64>,
    /// Its number, as soon as the server has said it.
    number: Option<u64>,
    /// Whether it is in RAM. It stays there, or on the disk, as long as it exists.
    is_in_ram: bool,
}

/// An open file.
struct Stream {
    /// The place in the list of things.
    thing: usize,
    position: u64,
    how: u64,
}

/// What a program sees. Both folders are whole paths, as in [`Model::paths`].
#[derive(Clone, Debug)]
struct View {
    top: String,
    current: String,
    writes: bool,
}

/// What an admission is for.
enum Admitted {
    Stream(u64),
    View(View),
}

/// An admission that nobody has used.
struct Waiting {
    by: u64,
    to: u64,
    what: Admitted,
}

/// What the server knows about a program.
struct Program {
    /// `None` for `init`.
    creator: Option<u64>,
    /// The number of its buffer, if it has asked for one.
    buffer: Option<u64>,
    /// How many Pages that buffer has.
    pages: u64,
    view: Option<View>,
    streams: BTreeSet<u64>,
}

/// Why a path leads nowhere.
struct Refused {
    /// The number in the list of errors that every request with a path has. 6 and 7 follow for
    /// requests that need a folder: it does not exist, or is a file.
    step: u8,
    error: Error,
}

/// Which answers are allowed.
#[derive(Debug)]
pub struct Verdict {
    /// What the page says.
    main: Result<(), Error>,
    /// What it allows too, because it leaves something open.
    also: Vec<Result<(), Error>>,
}

impl Verdict {
    pub fn allows(&self, answer: Result<(), Error>) -> bool {
        self.main == answer || self.also.contains(&answer)
    }
}

/// The server on paper.
pub struct Model {
    /// How many Pages there are for files.
    limit: u64,
    /// How many Pages the top folder counts: 0 or 1. The page leaves that open, so the first
    /// answer to `space` says it.
    top_counts: Option<u64>,
    /// How many blocks of the disk were free when somebody asked last.
    free_blocks: u64,
    /// What the clock shows.
    pub now: u64,
    /// What is at each path. The top folder has the path "", and every other path starts with a
    /// `/` and has none at the end. Names are in the order of their bytes.
    paths: BTreeMap<String, usize>,
    /// Every file and folder that a path or a stream leads to.
    things: BTreeMap<usize, Thing>,
    /// How many things there have been.
    made: usize,
    streams: BTreeMap<u64, Stream>,
    /// Every number that a stream has had.
    stream_numbers: BTreeSet<u64>,
    waiting: Vec<Waiting>,
    programs: BTreeMap<u64, Program>,
    /// How many programs that nobody else here knows have a large buffer.
    pub strangers: usize,
}

/// Returns whether `path` is `folder`, or lies in it.
fn is_in(path: &str, folder: &str) -> bool {
    path == folder || path.starts_with(&format!("{folder}/"))
}

/// Returns whether what is at this path is in RAM.
fn is_in_ram(path: &str) -> bool {
    !ON_DISK || is_in(path, "/bin")
}

/// Returns the folder in which something lies.
fn parent(path: &str) -> &str {
    path.rsplit_once('/').unwrap().0
}

fn is_name(bytes: &[u8]) -> bool {
    let is_text = str::from_utf8(bytes).is_ok();
    let is_special = [&b"."[..], b".."].contains(&bytes);
    let has_wrong = [b'/', b':', 0].iter().any(|byte| bytes.contains(byte));
    (1..=252).contains(&bytes.len()) && is_text && !is_special && !has_wrong
}

fn is_path(bytes: &[u8]) -> bool {
    let is_part = |part: &[u8]| [&b""[..], b".", b".."].contains(&part) || is_name(part);
    (1..=1_024).contains(&bytes.len()) && bytes.split(|byte| *byte == b'/').all(is_part)
}

fn is_program(number: u64) -> bool {
    (1..1 << 48).contains(&number)
}

fn is_how(how: u64) -> bool {
    let has = |bit| how & bit != 0;
    let changes = has(AT_THE_END) || has(MAKE) || has(EMPTY) || has(MUST_BE_NEW);
    how < 64
        && (has(FOR_READING) || has(FOR_WRITING))
        && (has(FOR_WRITING) || !changes)
        && (has(MAKE) || !has(MUST_BE_NEW))
}

/// Returns the error if something is wrong.
fn unless(is_right: bool, error: Error) -> Result<(), Error> {
    is_right.then_some(()).ok_or(error)
}

fn ends_with_slash(path: &[u8]) -> bool {
    path.ends_with(b"/")
}

impl Model {
    /// Knows only `init`, and the two folders.
    pub fn new(limit: u64, now: u64) -> Self {
        let mut model = Self {
            limit,
            top_counts: ON_DISK.then_some(0),
            free_blocks: 0,
            now,
            paths: BTreeMap::new(),
            things: BTreeMap::new(),
            made: 0,
            streams: BTreeMap::new(),
            stream_numbers: BTreeSet::new(),
            waiting: Vec::new(),
            programs: BTreeMap::new(),
            strangers: 0,
        };
        for path in ["", "/bin", "/home"] {
            model.add(path, None);
            // The page leaves open which time the first folders have, as nothing was added to
            // them since the start.
            model.at_mut(path).times.push(0);
        }
        model.begin(1, None);
        let everything = View {
            top: String::new(),
            current: String::new(),
            writes: true,
        };
        model.programs.get_mut(&1).unwrap().view = Some(everything);
        model
    }

    /// A new program exists. The server knows nothing of it yet.
    pub fn begin(&mut self, number: u64, creator: Option<u64>) {
        let program = Program {
            creator,
            buffer: None,
            pages: 0,
            view: None,
            streams: BTreeSet::new(),
        };
        self.programs.insert(number, program);
    }

    /// A program ends, and what it has given to others and not been used ends with it.
    pub fn end(&mut self, number: u64) {
        self.programs.remove(&number);
        self.waiting.retain(|waiting| waiting.by != number);
        self.clean();
    }

    /// Returns who has admitted this program to something that it has not used.
    pub fn givers(&self, to: u64) -> BTreeSet<u64> {
        let waiting = self.waiting.iter().filter(|waiting| waiting.to == to);
        waiting.map(|waiting| waiting.by).collect()
    }

    /// Returns whether the program has its buffer.
    pub fn has_buffer(&self, number: u64) -> bool {
        self.programs[&number].buffer.is_some()
    }

    /// Returns the streams of a program.
    pub fn streams_of(&self, number: u64) -> Vec<u64> {
        self.programs[&number].streams.iter().copied().collect()
    }

    /// Returns all streams.
    pub fn streams(&self) -> Vec<u64> {
        self.streams.keys().copied().collect()
    }

    /// Returns whether somebody could notice where the position of a stream is after a write at
    /// the end of its file.
    pub fn is_open_at_the_end(&self, stream: u64) -> bool {
        let both = AT_THE_END | FOR_READING;
        self.streams
            .get(&stream)
            .is_some_and(|stream| stream.how & both == both)
    }

    /// Returns whether nothing is left to read.
    pub fn is_at_the_end(&self, stream: u64) -> bool {
        let stream = &self.streams[&stream];
        stream.position >= self.size(stream)
    }

    /// Returns the paths of all that a program sees, from its top
    /// folder on. With each comes whether it is a folder. Nothing if it sees nothing.
    pub fn seen_by(&self, number: u64) -> Vec<(String, bool)> {
        let Some(view) = &self.programs[&number].view else {
            return Vec::new();
        };
        let paths = self.paths.iter().filter(|(path, _)| is_in(path, &view.top));
        let seen = paths.map(|(path, thing)| {
            let path = path.strip_prefix(&view.top).unwrap();
            let is_folder = self.things[thing].contents.is_none();
            (if path.is_empty() { "/" } else { path }.into(), is_folder)
        });
        seen.collect()
    }

    /// Returns the programs for which admissions of this one wait.
    pub fn guests_of(&self, by: u64) -> BTreeSet<u64> {
        let waiting = self.waiting.iter().filter(|waiting| waiting.by == by);
        waiting.map(|waiting| waiting.to).collect()
    }

    /// Returns every path, and whether it leads to a folder.
    pub fn tree(&self) -> Vec<(String, bool)> {
        let kind = |thing| self.things[thing].contents.is_none();
        let paths = self.paths.iter();
        paths
            .map(|(path, thing)| (path.clone(), kind(thing)))
            .collect()
    }

    /// Returns the streams to which the creator of this program has admitted it, and that it
    /// does not use yet.
    fn new_streams(&self, number: u64) -> Vec<u64> {
        let program = &self.programs[&number];
        let mut new = Vec::new();
        for waiting in &self.waiting {
            if waiting.to == number
                && Some(waiting.by) == program.creator
                && let Admitted::Stream(stream) = waiting.what
                && !program.streams.contains(&stream)
            {
                new.push(stream);
            }
        }
        new
    }

    /// Returns the streams that are waiting for a program if only some of them have room, and
    /// how many of them do. The page leaves open which ones.
    pub fn unsure(&self, number: u64) -> Option<(Vec<u64>, usize)> {
        let new = self.new_streams(number);
        let room = MAX_STREAMS - self.programs[&number].streams.len();
        (0 < room && room < new.len()).then_some((new, room))
    }

    /// A request of this program arrives, so it uses the admissions of its creator, and all
    /// others are forgotten. `chosen` are the streams that it got if that was
    /// [unsure](Self::unsure).
    pub fn arrive(&mut self, number: u64, chosen: Option<Vec<u64>>) {
        let new = chosen.unwrap_or_else(|| self.new_streams(number));
        let program = self.programs.get_mut(&number).unwrap();
        for stream in new {
            if program.streams.len() < MAX_STREAMS {
                program.streams.insert(stream);
            }
        }
        let creator = program.creator;
        for waiting in self.waiting.extract_if(.., |waiting| waiting.to == number) {
            if let Admitted::View(view) = waiting.what
                && Some(waiting.by) == creator
            {
                program.view = Some(view);
            }
        }
        self.clean();
    }

    /// Forgets the streams without users, and the files and folders to which nothing leads.
    fn clean(&mut self) {
        let mut used: BTreeSet<u64> = BTreeSet::new();
        for program in self.programs.values() {
            used.extend(&program.streams);
        }
        for waiting in &self.waiting {
            if let Admitted::Stream(stream) = waiting.what {
                used.insert(stream);
            }
        }
        self.streams.retain(|number, _| used.contains(number));
        let mut led_to: BTreeSet<usize> = self.paths.values().copied().collect();
        led_to.extend(self.streams.values().map(|stream| stream.thing));
        self.things.retain(|thing, _| led_to.contains(thing));
    }

    /// Puts something new at a path.
    fn add(&mut self, path: &str, contents: Option<Vec<u8>>) -> usize {
        self.made += 1;
        let thing = Thing {
            contents,
            times: vec![self.now],
            number: None,
            is_in_ram: is_in_ram(path),
        };
        self.things.insert(self.made, thing);
        self.paths.insert(path.into(), self.made);
        self.made
    }

    fn at(&self, path: &str) -> Option<&Thing> {
        self.paths.get(path).map(|thing| &self.things[thing])
    }

    fn at_mut(&mut self, path: &str) -> &mut Thing {
        self.things.get_mut(&self.paths[path]).unwrap()
    }

    fn is_file(&self, path: &str) -> bool {
        self.at(path).is_some_and(|thing| thing.contents.is_some())
    }

    fn is_folder(&self, path: &str) -> bool {
        self.at(path).is_some_and(|thing| thing.contents.is_none())
    }

    /// Something was added to a folder, removed from it or renamed.
    fn touch(&mut self, folder: &str) {
        self.at_mut(folder).times = vec![self.now];
    }

    /// Returns the names in a folder, in the order of their bytes.
    fn names(&self, folder: &str) -> Vec<String> {
        let start = format!("{folder}/");
        let names = self
            .paths
            .keys()
            .filter_map(|path| path.strip_prefix(&start));
        names
            .filter(|name| !name.contains('/'))
            .map(Into::into)
            .collect()
    }

    /// Returns how many Pages everything in RAM counts, apart from the top folder.
    fn used(&self) -> u64 {
        let top = self.paths[""];
        let others = self.things.iter().filter(|(thing, _)| **thing != top);
        let in_ram = others.filter(|(_, thing)| thing.is_in_ram);
        let pages = in_ram.map(|(_, thing)| {
            let size = thing.contents.as_ref().map_or(0, Vec::len);
            1 + (size as u64).div_ceil(PAGE)
        });
        pages.sum()
    }

    /// Returns how many Pages are free in RAM.
    fn free(&self) -> u64 {
        self.limit - self.used() - self.top_counts.unwrap()
    }

    /// Returns whether there is room for something new at a path.
    fn has_room_at(&self, path: &str) -> bool {
        let free = if is_in_ram(path) {
            self.free()
        } else {
            self.free_blocks
        };
        free > 0
    }

    /// Returns to which path a path leads, by the rules of "The tree" and "Errors". The last
    /// name need not exist. `word` is that of the length.
    fn find(&self, who: u64, path: &[u8], word: u64) -> Result<String, Refused> {
        let refused = |step, error| Refused { step, error };
        let program = &self.programs[&who];
        if program.buffer.is_none() {
            return Err(refused(1, Error::NotAllowed));
        }
        if !is_path(path) {
            return Err(refused(2, wrong(word)));
        }
        let Some(view) = &program.view else {
            return Err(refused(3, Error::NotAllowed));
        };
        let check = |folder: &str| {
            if self.is_folder(folder) {
                Ok(())
            } else if self.is_file(folder) {
                Err(refused(4, NOT_A_FOLDER))
            } else {
                Err(refused(4, Error::NotFound))
            }
        };
        let start = if path.starts_with(b"/") {
            &view.top
        } else {
            &view.current
        };
        let mut place = start.clone();
        check(&place)?;
        for name in str::from_utf8(path).unwrap().split('/') {
            match name {
                "" => continue,
                "." => check(&place)?,
                ".." => {
                    check(&place)?;
                    if place != view.top {
                        place = parent(&place).into();
                    }
                }
                name => {
                    check(&place)?;
                    place = format!("{place}/{name}");
                }
            }
            // The most important rule of all.
            assert!(is_in(&place, &view.top), "{path:?} leads out of {view:?}");
        }
        Ok(place)
    }

    /// Does the same for a request that needs a folder.
    fn find_folder(&self, who: u64, path: &[u8], word: u64) -> Result<String, Refused> {
        let place = self.find(who, path, word)?;
        if self.is_folder(&place) {
            return Ok(place);
        }
        let (step, error) = if self.is_file(&place) {
            (7, NOT_A_FOLDER)
        } else {
            (6, Error::NotFound)
        };
        Err(Refused { step, error })
    }

    /// Returns whether a program may "change something" at a place.
    fn may_change(&self, who: u64, place: &str) -> bool {
        let writes = self.programs[&who].view.as_ref().unwrap().writes;
        writes && (who == 1 || !is_in(place, "/bin"))
    }

    fn uses(&self, who: u64, stream: u64) -> Result<&Stream, Error> {
        let is_user = self.programs[&who].streams.contains(&stream);
        unless(is_user, Error::NotFound)?;
        Ok(&self.streams[&stream])
    }

    /// Returns how large the file of a stream is.
    fn size(&self, stream: &Stream) -> u64 {
        self.things[&stream.thing].contents.as_ref().unwrap().len() as u64
    }

    /// Says whether a program can give another admission. `is_new` is whether there is none yet
    /// that it repeats or replaces.
    fn check_waiting(
        &self,
        by: u64,
        is_new: bool,
        also: &mut Vec<Result<(), Error>>,
    ) -> Result<(), Error> {
        let given = self.waiting.iter().filter(|waiting| waiting.by == by);
        // The page leaves open whether an admission waits if it is for a stream that the program
        // uses already, because "nothing changes" then.
        let (idle, needed): (Vec<_>, Vec<_>) = given.partition(|waiting| match waiting.what {
            Admitted::Stream(stream) => {
                let program = self.programs.get(&waiting.to);
                program.is_some_and(|program| program.streams.contains(&stream))
            }
            Admitted::View(_) => false,
        });
        if needed.len() + idle.len() < MAX_WAITING {
            return Ok(());
        }
        // The page also leaves open whether the limit counts for one that is not new.
        if needed.len() < MAX_WAITING || !is_new {
            also.push(Ok(()));
        }
        Err(Error::LimitReached)
    }

    /// Returns which answers are allowed. All admissions for this program must be used already.
    pub fn judge(&self, who: u64, request: &Request) -> Verdict {
        let mut also = Vec::new();
        let main = self.check(who, request, &mut also);
        let is_missing = main == Err(Error::NotFound) || also.contains(&Err(Error::NotFound));
        if is_missing && self.starts_behind_a_file(who, request) {
            // The page leaves open whether the way begins at the folder of the program, which
            // is not there any more, or at the top of all, from where the file comes first.
            also.push(Err(NOT_A_FOLDER));
        }
        Verdict { main, also }
    }

    /// Returns whether a path of the request begins in a folder that is gone, and one of those
    /// that were above it is a file now.
    fn starts_behind_a_file(&self, who: u64, request: &Request) -> bool {
        let paths = match request {
            Request::Open { path, .. }
            | Request::List { path, .. }
            | Request::MakeFolder { path }
            | Request::Remove { path, .. }
            | Request::LookUp { path }
            | Request::SetFolder { path } => vec![path],
            Request::Rename { old, new } => vec![old, new],
            Request::AdmitTo { top, current, .. } => vec![top, current],
            _ => return false,
        };
        let Some(view) = &self.programs[&who].view else {
            return false;
        };
        paths.into_iter().any(|path| {
            let is_from_top = path.starts_with(b"/");
            let start = if is_from_top {
                &view.top
            } else {
                &view.current
            };
            let mut files = self.paths.keys().filter(|path| self.is_file(path));
            files.any(|file| file != start && is_in(start, file))
        })
    }

    /// Goes through the errors in the order of the pages. Puts other answers that are allowed
    /// into `also`.
    fn check(
        &self,
        who: u64,
        request: &Request,
        also: &mut Vec<Result<(), Error>>,
    ) -> Result<(), Error> {
        let program = &self.programs[&who];
        match request {
            Request::Describe(_) | Request::Buffer(_) | Request::Space => Ok(()),
            Request::TakeBack { .. } => Ok(()),
            Request::Unknown(_) => Err(Error::UnknownOperation),
            Request::Spoiled(_) => Err(wrong(0)),
            Request::Open { path, how } => {
                unless(is_how(*how), wrong(2))?;
                let place = self.find(who, path, 1).map_err(|refused| refused.error)?;
                unless(!self.is_folder(&place), IS_A_FOLDER)?;
                unless(!ends_with_slash(path), NOT_A_FOLDER)?;
                let exists = self.is_file(&place);
                unless(exists || how & MAKE != 0, Error::NotFound)?;
                unless(!exists || how & MUST_BE_NEW == 0, Error::AlreadyExists)?;
                let may = how & FOR_WRITING == 0 || self.may_change(who, &place);
                unless(may, Error::NotAllowed)?;
                unless(program.streams.len() < MAX_STREAMS, Error::LimitReached)?;
                unless(exists || self.has_room_at(&place), FULL)
            }
            Request::List { path, after } => {
                let found = self.find_folder(who, path, 1);
                let is_name = after.is_empty() || is_name(after);
                if let Err(Refused { step: 1 | 2, error }) = found {
                    // The page leaves open whether the name counts before what is in the path, or
                    // only before the length.
                    if !is_name && error != Error::NotAllowed && (1..=1_024).contains(&path.len()) {
                        also.push(Err(wrong(2)));
                    }
                    return Err(error);
                }
                unless(is_name, wrong(2))?;
                found.map(|_| ()).map_err(|refused| refused.error)
            }
            Request::MakeFolder { path } => {
                let place = self.find(who, path, 1).map_err(|refused| refused.error)?;
                if self.is_file(&place) && ends_with_slash(path) {
                    // The page leaves open which of the two counts.
                    also.push(Err(NOT_A_FOLDER));
                }
                unless(self.at(&place).is_none(), Error::AlreadyExists)?;
                unless(self.may_change(who, &place), Error::NotAllowed)?;
                unless(self.has_room_at(&place), FULL)
            }
            Request::Remove { path, kind } => {
                unless([FILE, FOLDER_KIND].contains(kind), wrong(2))?;
                let place = self.find(who, path, 1).map_err(|refused| refused.error)?;
                unless(self.at(&place).is_some(), Error::NotFound)?;
                unless(*kind == FOLDER_KIND || self.is_file(&place), IS_A_FOLDER)?;
                unless(*kind == FILE || self.is_folder(&place), NOT_A_FOLDER)?;
                let is_kept = self.top_of(who) == place || place == "/home";
                let may = !is_kept && self.may_change(who, &place);
                if self.is_file(&place) && ends_with_slash(path) {
                    // The page leaves open which of the two counts.
                    if !may {
                        also.push(Err(Error::NotAllowed));
                    }
                    return Err(NOT_A_FOLDER);
                }
                unless(may, Error::NotAllowed)?;
                unless(self.names(&place).is_empty(), NOT_EMPTY)
            }
            Request::Rename { old, new } => self.check_rename(who, old, new, also),
            Request::LookUp { path } => {
                let place = self.find(who, path, 1).map_err(|refused| refused.error)?;
                unless(self.at(&place).is_some(), Error::NotFound)?;
                unless(
                    self.is_folder(&place) || !ends_with_slash(path),
                    NOT_A_FOLDER,
                )
            }
            Request::MoveTo { stream, position } => {
                unless(*position < 1 << 48, wrong(2))?;
                self.uses(who, *stream).map(|_| ())
            }
            Request::AdmitTo {
                program: to,
                top,
                current,
                rights,
            } => {
                let are_rights = [READ_ONLY, READ_WRITE].contains(rights);
                if *to == who && !are_rights {
                    // The page leaves open which of the two counts, because only the server can
                    // see the first one.
                    also.push(Err(wrong(4)));
                }
                unless(is_program(*to) && *to != who, wrong(1))?;
                unless(are_rights, wrong(4))?;
                let (top, current) = self.both(
                    self.find_folder(who, top, 2),
                    self.find_folder(who, current, 3),
                    also,
                )?;
                unless(is_in(&current, &top), wrong(3))?;
                let view = program.view.as_ref().unwrap();
                unless(view.writes || *rights == READ_ONLY, Error::NotAllowed)?;
                let is_new = !self.waiting.iter().any(|waiting| {
                    let is_view = matches!(waiting.what, Admitted::View(_));
                    is_view && (waiting.by, waiting.to) == (who, *to)
                });
                self.check_waiting(who, is_new, also)
            }
            Request::SetFolder { path } => {
                let found = self.find_folder(who, path, 1);
                found.map(|_| ()).map_err(|refused| refused.error)
            }
            Request::Folder => {
                let can = program.buffer.is_some() && program.view.is_some();
                unless(can, Error::NotAllowed)
            }
            Request::Read { stream, most } => {
                self.check_bytes(who, *most)?;
                let stream = self.uses(who, *stream)?;
                unless(stream.how & FOR_READING != 0, Error::NotAllowed)
            }
            Request::Write { stream, count, .. } => {
                self.check_bytes(who, *count)?;
                let stream = self.uses(who, *stream)?;
                unless(stream.how & FOR_WRITING != 0, Error::NotAllowed)?;
                let (start, room) = self.room(stream);
                if start > self.size(stream) + (1 << 20) {
                    // The page leaves open which of the two counts.
                    if start >= room {
                        also.push(Err(FULL));
                    }
                    return Err(TOO_FAR);
                }
                if !self.things[&stream.thing].is_in_ram && self.free_blocks == 1 {
                    // The first byte can need two: one for the record in which it lies, and one
                    // for the contents of a small file, which lay in the block with its size.
                    also.push(Err(FULL));
                }
                unless(start < room, FULL)
            }
            Request::Close { stream } | Request::Kind { stream } => {
                self.uses(who, *stream).map(|_| ())
            }
            Request::Admit {
                stream,
                program: to,
            } => {
                unless(is_program(*to) && *to != who, wrong(2))?;
                self.uses(who, *stream)?;
                let is_new = !self.waits(who, *to, *stream);
                self.check_waiting(who, is_new, also)
            }
        }
    }

    /// Returns the top folder of a program that has one.
    fn top_of(&self, who: u64) -> &str {
        &self.programs[&who].view.as_ref().unwrap().top
    }

    /// Returns whether an admission to a stream waits.
    fn waits(&self, by: u64, to: u64, stream: u64) -> bool {
        self.waiting.iter().any(|waiting| {
            let is_same = matches!(waiting.what, Admitted::Stream(other) if other == stream);
            is_same && (waiting.by, waiting.to) == (by, to)
        })
    }

    /// Goes through the errors of two paths, "first the old one".
    fn both(
        &self,
        first: Result<String, Refused>,
        second: Result<String, Refused>,
        also: &mut Vec<Result<(), Error>>,
    ) -> Result<(String, String), Error> {
        match (first, second) {
            (Ok(first), Ok(second)) => Ok((first, second)),
            (Ok(_), Err(second)) => Err(second.error),
            (Err(first), second) => {
                // The page leaves open whether this means all steps for the first path and then
                // all for the second one, or each step for both.
                if let Err(second) = second
                    && second.step < first.step
                {
                    also.push(Err(second.error));
                }
                Err(first.error)
            }
        }
    }

    /// Goes through the errors of `rename`.
    fn check_rename(
        &self,
        who: u64,
        old: &[u8],
        new: &[u8],
        also: &mut Vec<Result<(), Error>>,
    ) -> Result<(), Error> {
        let old_place = self.find(who, old, 1);
        if let Ok(place) = &old_place
            && self.is_file(place)
            && ends_with_slash(old)
        {
            // The list of errors for `rename` does not have this one. So the page leaves open
            // where it counts, and for the same file also whether it does.
            let mut others = Vec::new();
            let slashes = old.iter().rev().take_while(|byte| **byte == b'/').count();
            let old = &old[..old.len() - slashes];
            let result = self.check_rename(who, old, new, &mut others);
            let is_same = self.find(who, new, 2).is_ok_and(|new| new == *place);
            if result.is_err() || is_same {
                also.push(result);
            }
            others.retain(Result::is_err);
            also.extend(others);
            return Err(NOT_A_FOLDER);
        }
        let new_place = self.find(who, new, 2);
        let (old, new_place) = self.both(old_place, new_place, also)?;
        unless(self.at(&old).is_some(), Error::NotFound)?;
        let is_kept = old == self.top_of(who) || old == "/home";
        let may = self.may_change(who, &old) && self.may_change(who, &new_place);
        unless(!is_kept && may, Error::NotAllowed)?;
        if new_place == "/home" {
            // The page forbids to rename `/home`, but leaves open whether something can take its
            // place.
            also.push(Err(Error::NotAllowed));
        }
        if old == new_place {
            return Ok(());
        }
        // "These are two different places", also if everything is in RAM.
        let are_apart = is_in(&old, "/bin") != is_in(&new_place, "/bin");
        unless(!are_apart, Error::NotAllowed)?;
        unless(!is_in(&new_place, &old), wrong(2))?;
        if self.is_file(&old) {
            unless(!self.is_folder(&new_place), IS_A_FOLDER)?;
            unless(!ends_with_slash(new), NOT_A_FOLDER)?;
        } else {
            unless(!self.is_file(&new_place), NOT_A_FOLDER)?;
        }
        unless(self.names(&new_place).is_empty(), NOT_EMPTY)
    }

    /// Goes through the first errors of `read` and `write`.
    fn check_bytes(&self, who: u64, count: u64) -> Result<(), Error> {
        unless(self.has_buffer(who), Error::NotAllowed)?;
        unless(
            (1..=self.programs[&who].pages * 4_096).contains(&count),
            wrong(2),
        )
    }

    /// Returns where the next write to a stream begins, and how large the file can become.
    fn room(&self, stream: &Stream) -> (u64, u64) {
        let size = self.size(stream);
        let is_at_the_end = stream.how & AT_THE_END != 0;
        let start = if is_at_the_end { size } else { stream.position };
        if self.things[&stream.thing].is_in_ram {
            return (start, (size.div_ceil(PAGE) + self.free()) * PAGE);
        }
        // Without a free block, the server does not even replace bytes.
        (start, if self.free_blocks > 0 { u64::MAX } else { 0 })
    }

    /// Checks a number that the server has given to something. No other thing has it.
    fn check_number(&mut self, thing: usize, number: u64) {
        assert_ne!(number, 0);
        for (other, known) in &self.things {
            let is_same = *other == thing;
            let has_it = known.number == Some(number);
            assert!(!has_it || is_same, "two things have the number {number}");
        }
        let known = self.things.get_mut(&thing).unwrap();
        assert_eq!(number >> 63 == 1, known.is_in_ram, "{number}");
        assert_eq!(*known.number.get_or_insert(number), number);
    }

    /// Checks kind, size and time of what is at a path.
    fn check_facts(&mut self, path: &str, kind: u64, size: u64, time: u64) {
        let thing = self.at_mut(path);
        let (right_kind, right_size) = match &thing.contents {
            Some(contents) => (FILE, contents.len() as u64),
            None => (FOLDER_KIND, 0),
        };
        assert_eq!((kind, size), (right_kind, right_size), "{path:?}");
        let times = &mut thing.times;
        assert!(
            times.contains(&time),
            "{path:?} has {time}, and not {times:?}"
        );
        *times = vec![time];
    }

    /// Checks the answer to a request that has worked, and does the same. `bytes` is the start
    /// of the buffer, as long as word 1 says.
    pub fn carry_out(&mut self, who: u64, request: &Request, words: [u64; 4], bytes: &[u8]) {
        let place = |model: &Self, path: &[u8]| {
            let place = model.find(who, path, 0);
            place.map_err(|refused| refused.error).unwrap()
        };
        let [one, two, three, four] = words;
        // How many words the answer has. The others must be 0.
        let mut used = 0;
        match request {
            Request::Describe(protocol) => {
                used = 2;
                assert_eq!((one, two), (*protocol, 2));
            }
            Request::Buffer(_) => {
                used = 2;
                let large = self.programs.values().filter(|program| program.pages == 64);
                let is_free = large.count() + self.strangers < 16;
                let program = self.programs.get_mut(&who).unwrap();
                if program.buffer.is_none() {
                    program.buffer = Some(one);
                    program.pages = if is_free { 64 } else { 16 };
                }
                assert_eq!((program.buffer, program.pages), (Some(one), two));
            }
            Request::Open { path, how } => {
                used = 2;
                let path = place(self, path);
                if !self.is_file(&path) {
                    self.add(&path, Some(Vec::new()));
                    self.touch(parent(&path));
                } else if how & EMPTY != 0 {
                    let now = self.now;
                    let thing = self.at_mut(&path);
                    let contents = thing.contents.as_mut().unwrap();
                    if contents.is_empty() {
                        // The page leaves open whether that is a change.
                        thing.times.push(now);
                    } else {
                        contents.clear();
                        thing.times = vec![now];
                    }
                }
                let stream = Stream {
                    thing: self.paths[&path],
                    position: 0,
                    how: *how,
                };
                assert_eq!(two, self.size(&stream));
                let is_new = one != 0 && self.stream_numbers.insert(one);
                assert!(is_new, "stream {one} is not new");
                self.streams.insert(one, stream);
                self.programs.get_mut(&who).unwrap().streams.insert(one);
            }
            Request::List { path, after } => {
                used = 2;
                let path = place(self, path);
                let mut names = self.names(&path);
                names.retain(|name| name.as_bytes() > &after[..]);
                let items = items(bytes);
                assert!(!items.is_empty() || names.is_empty());
                assert_eq!(two, u64::from(items.len() < names.len()));
                assert!(items.len() <= names.len());
                for (item, name) in items.iter().zip(names) {
                    assert_eq!(item.name, name.as_bytes());
                    let path = format!("{path}/{name}");
                    self.check_facts(&path, item.kind, item.size, item.time);
                }
            }
            Request::MakeFolder { path } => {
                let path = place(self, path);
                self.add(&path, None);
                self.touch(parent(&path));
            }
            Request::Remove { path, .. } => {
                let path = place(self, path);
                self.paths.remove(&path);
                self.touch(parent(&path));
            }
            Request::Rename { old, new } => {
                let (old, new) = (place(self, old), place(self, new));
                if old != new {
                    self.rename(&old, &new);
                }
            }
            Request::LookUp { path } => {
                used = 4;
                let path = place(self, path);
                self.check_facts(&path, one, two, three);
                self.check_number(self.paths[&path], four);
            }
            Request::MoveTo { stream, position } => {
                used = 1;
                assert_eq!(one, self.size(&self.streams[stream]));
                self.streams.get_mut(stream).unwrap().position = *position;
            }
            Request::AdmitTo {
                program,
                top,
                current,
                rights,
            } => {
                let view = View {
                    top: place(self, top),
                    current: place(self, current),
                    writes: *rights == READ_WRITE,
                };
                self.waiting.retain(|waiting| {
                    let is_view = matches!(waiting.what, Admitted::View(_));
                    !is_view || (waiting.by, waiting.to) != (who, *program)
                });
                self.waiting.push(Waiting {
                    by: who,
                    to: *program,
                    what: Admitted::View(view),
                });
            }
            Request::SetFolder { path } => {
                let path = place(self, path);
                let program = self.programs.get_mut(&who).unwrap();
                program.view.as_mut().unwrap().current = path;
            }
            Request::Folder => {
                used = 1;
                let view = self.programs[&who].view.as_ref().unwrap();
                let folder = view.current.strip_prefix(&view.top).unwrap();
                let folder = if folder.is_empty() { "/" } else { folder };
                assert_eq!(str::from_utf8(bytes), Ok(folder));
            }
            Request::Space => {
                used = 2;
                assert_eq!(one, place::pages(self.limit));
                if ON_DISK {
                    assert!(two <= one);
                    self.free_blocks = two;
                    return;
                }
                let taken = one.checked_sub(two).unwrap();
                let top = taken.checked_sub(self.used());
                assert!(top.is_some_and(|top| top <= 1), "{taken} Pages are used");
                assert_eq!(self.top_counts.get_or_insert(top.unwrap()), &top.unwrap());
            }
            Request::Read { stream, most } => {
                used = 1;
                let stream = self.streams.get_mut(stream).unwrap();
                let contents = self.things[&stream.thing].contents.as_ref().unwrap();
                let start = contents
                    .len()
                    .min(usize::try_from(stream.position).unwrap());
                let rest = &contents[start..];
                // There can be fewer bytes than there could be, but 0 means the end.
                assert!(one <= *most && (one > 0 || rest.is_empty()));
                assert_eq!(Some(bytes), rest.get(..bytes.len()));
                stream.position += one;
            }
            Request::Write {
                stream: number,
                count,
                first,
            } => {
                used = 1;
                let (start, room) = self.room(&self.streams[number]);
                assert!((1..=*count).contains(&one) && start + one <= room);
                let stream = self.streams.get_mut(number).unwrap();
                let thing = self.things.get_mut(&stream.thing).unwrap();
                let contents = thing.contents.as_mut().unwrap();
                let [start, end] =
                    [start, start + one].map(|place| usize::try_from(place).unwrap());
                if contents.len() < end {
                    contents.resize(end, 0);
                }
                contents[start..end].copy_from_slice(&pattern(one, *first));
                thing.times = vec![self.now];
                stream.position = end as u64;
            }
            Request::Close { stream } => {
                self.programs.get_mut(&who).unwrap().streams.remove(stream);
            }
            Request::Admit { stream, program } => {
                if !self.waits(who, *program, *stream) {
                    self.waiting.push(Waiting {
                        by: who,
                        to: *program,
                        what: Admitted::Stream(*stream),
                    });
                }
            }
            Request::TakeBack { program } => {
                let is_over = |waiting: &Waiting| (waiting.by, waiting.to) == (who, *program);
                self.waiting.retain(|waiting| !is_over(waiting));
            }
            Request::Kind { stream } => {
                used = 3;
                let Stream { thing, how, .. } = self.streams[stream];
                assert_eq!((one, two), (1, how & (FOR_READING | FOR_WRITING)));
                self.check_number(thing, three);
            }
            Request::Unknown(_) | Request::Spoiled(_) => unreachable!("they never work"),
        }
        assert!(words[used..].iter().all(|word| *word == 0), "{words:?}");
        self.clean();
    }

    /// Gives something another path, with all that is in it.
    fn rename(&mut self, old: &str, new: &str) {
        let paths: Vec<_> = self
            .paths
            .keys()
            .filter(|path| is_in(path, old))
            .cloned()
            .collect();
        for path in paths {
            let thing = self.paths.remove(&path).unwrap();
            // This also replaces what was there.
            self.paths.insert(path.replacen(old, new, 1), thing);
        }
        self.touch(parent(old));
        self.touch(parent(new));
        if self.is_file(new) {
            // The page leaves open whether this counts as a change of the file.
            let now = self.now;
            self.at_mut(new).times.push(now);
        }
    }
}
