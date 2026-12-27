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
//! these are too few: if there is no room for the first byte. Everything in `/bin`, `/usr` and
//! `/tmp` counts in RAM as always.
//!
//! **A link** is one more kind of thing in the list. [`Model::find`] is the only function that
//! follows one.
//!
//! What it does not know: paths of more than 4,096 bytes, more than 256 programs, and `/usb`. The
//! random sequences never get there.
#![expect(
    clippy::unwrap_used,
    clippy::unreachable,
    reason = "a test fails by panicking"
)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::ops::Deref;

use protocol::Error;
use protocol::files::{
    FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_A_LINK, NOT_EMPTY, OTHER_PLACE, TOO_FAR, TOO_MANY_LINKS,
};

use crate::common::*;
use crate::place::{self, ON_DISK};

/// The most streams that a program can use.
pub const MAX_STREAMS: usize = 64;

/// The most admissions of a program that can wait.
const MAX_WAITING: usize = 256;

/// The most programs that the server can watch.
const MAX_WATCHED: usize = 256;

/// Through how many links a path can lead.
const MAX_LINKS: usize = 40;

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

/// How `read` and `write` are asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// `read` and `write`.
    Plain,
    /// `read_now` and `write_now`.
    Now,
    /// `read_at` and `write_at`, with this place.
    At(u64),
}

/// What `look_at` and `set_time` are about.
#[derive(Clone, Debug)]
pub enum About {
    Path(Text),
    Stream(u64),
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
        way: Way,
    },
    /// The bytes are those of [`pattern`].
    Write {
        stream: u64,
        count: u64,
        first: u8,
        way: Way,
    },
    Seek {
        stream: u64,
        by: i64,
        from: u64,
    },
    SetSize {
        stream: u64,
        size: u64,
    },
    /// The last one is word 3.
    LookAt {
        about: About,
        itself: u64,
    },
    /// The last one is word 4.
    SetTime {
        about: About,
        seconds: u64,
        rest: u64,
    },
    MakeLink {
        target: Text,
        path: Text,
    },
    ReadLink {
        path: Text,
    },
    Entries {
        path: Text,
        after: Text,
    },
    SpaceAt {
        path: Text,
    },
    Ready {
        stream: u64,
        directions: u64,
    },
    /// Without a capability.
    Listen,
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

/// Seconds and billionths of a second.
pub type Time = (u64, u32);

/// What there can be at a path.
enum What {
    /// With its bytes.
    File(Vec<u8>),
    Folder,
    /// With its target.
    Link(Vec<u8>),
}

impl What {
    /// Returns the number that `entries` has for this kind.
    const fn kind(&self) -> u64 {
        match self {
            Self::File(_) => FILE,
            Self::Folder => FOLDER_KIND,
            Self::Link(_) => LINK,
        }
    }

    /// Returns the size for `entries` and `look_at`.
    const fn size(&self) -> u64 {
        match self {
            Self::File(bytes) | Self::Link(bytes) => bytes.len() as u64,
            Self::Folder => 0,
        }
    }
}

/// A file, a folder or a link.
struct Thing {
    what: What,
    /// The times that the last change can have. There are several only where the page leaves it
    /// open, and only until the server has said one.
    times: Vec<Time>,
    /// Its number, as soon as the server has said it.
    number: Option<u64>,
    /// The number of the place where it is. It stays there as long as it exists.
    place: u64,
}

impl Thing {
    /// Returns the bytes of a file. Only files are open.
    fn bytes(&self) -> &Vec<u8> {
        match &self.what {
            What::File(bytes) => bytes,
            _ => unreachable!("only files have bytes"),
        }
    }

    fn bytes_mut(&mut self) -> &mut Vec<u8> {
        match &mut self.what {
            What::File(bytes) => bytes,
            _ => unreachable!("only files have bytes"),
        }
    }

    /// Returns whether it is in RAM.
    const fn is_in_ram(&self) -> bool {
        !ON_DISK || self.place != MAIN
    }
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
    /// Whether this happened behind a link at the end, in a request that means links themselves.
    /// See [`Found::is_link_with_slash`].
    is_link_with_slash: bool,
}

/// Where a path leads.
struct Found {
    /// The path from the top of the tree on. There need not be anything.
    place: String,
    /// Whether the path has ended with `/`, or the target of a link at its end has.
    slash: bool,
    /// Whether the path has ended with a link and a `/`, in a request that means links
    /// themselves. Then the place is the target.
    is_link_with_slash: bool,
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
    /// How many Pages `/tmp` has.
    tmp: u64,
    /// How many blocks of the disk were free when somebody asked last.
    free_blocks: u64,
    /// What the clock shows.
    pub now: Time,
    /// What is at each path. The top folder has the path "", and every other path starts with a
    /// `/` and has none at the end. Names are in the order of their bytes.
    paths: BTreeMap<String, usize>,
    /// Everything that a path or a stream leads to.
    things: BTreeMap<usize, Thing>,
    /// How many things there have been.
    made: usize,
    streams: BTreeMap<u64, Stream>,
    /// Every number that a stream has had.
    stream_numbers: BTreeSet<u64>,
    waiting: Vec<Waiting>,
    /// Everybody who has ever been admitted to something, and has not ended.
    let_in: BTreeSet<u64>,
    /// The programs that have ended.
    ended: BTreeSet<u64>,
    programs: BTreeMap<u64, Program>,
    /// How many programs that nobody else here knows have a buffer. The first 16 have a large
    /// one.
    pub strangers: usize,
}

/// Returns whether `path` is `folder`, or lies in it.
fn is_in(path: &str, folder: &str) -> bool {
    path == folder || path.starts_with(&format!("{folder}/"))
}

/// Returns the number of the place in which a path lies.
fn place_of(path: &str) -> u64 {
    let own = [("/bin", BIN), ("/usr", USR), ("/tmp", TMP)];
    let own = own.iter().find(|(folder, _)| is_in(path, folder));
    own.map_or(MAIN, |(_, place)| *place)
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
    let changes = has(AT_THE_END) || has(EMPTY);
    how < 128
        && (has(FOR_READING) || has(FOR_WRITING))
        && (has(FOR_WRITING) || !changes)
        && (has(MAKE) || !has(MUST_BE_NEW))
}

/// Returns the error if something is wrong.
fn unless(is_right: bool, error: Error) -> Result<(), Error> {
    is_right.then_some(()).ok_or(error)
}

/// Splits a path into its names. `.` and `..` count as names here.
fn split(path: &[u8]) -> impl DoubleEndedIterator<Item = String> {
    let names = str::from_utf8(path).unwrap().split('/');
    names.filter(|name| !name.is_empty()).map(Into::into)
}

impl Model {
    /// Knows only `init`, and the first folders. The example on the page says that there is no
    /// `/usr` if the image has none.
    pub fn new(limit: u64, tmp: u64, now: u64) -> Self {
        let mut model = Self {
            limit,
            tmp,
            free_blocks: 0,
            now: (now, 0),
            paths: BTreeMap::new(),
            things: BTreeMap::new(),
            made: 0,
            streams: BTreeMap::new(),
            stream_numbers: BTreeSet::new(),
            waiting: Vec::new(),
            let_in: BTreeSet::new(),
            ended: BTreeSet::new(),
            programs: BTreeMap::new(),
            strangers: 0,
        };
        for path in ["", "/bin", "/home", "/tmp"] {
            model.add(path, What::Folder);
            // The page leaves open which time the first folders have, as nothing was added to
            // them since the start.
            model.at_mut(path).times.push((0, 0));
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

    /// A program ends. An admission "ends with that program, and with the one that is admitted".
    pub fn end(&mut self, number: u64) {
        self.programs.remove(&number);
        self.ended.insert(number);
        self.let_in.remove(&number);
        self.waiting
            .retain(|waiting| waiting.by != number && waiting.to != number);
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

    /// Returns whether every write to a stream goes to the end of its file.
    pub fn is_open_at_the_end(&self, stream: u64) -> bool {
        let stream = self.streams.get(&stream);
        stream.is_some_and(|stream| stream.how & AT_THE_END != 0)
    }

    /// Returns whether nothing is left to read.
    pub fn is_at_the_end(&self, stream: u64) -> bool {
        let stream = &self.streams[&stream];
        stream.position >= self.size(stream)
    }

    /// Returns the paths of all that a program sees, from its top folder on, with the number of
    /// each kind. Nothing if it sees nothing.
    pub fn seen_by(&self, number: u64) -> Vec<(String, u64)> {
        let Some(view) = &self.programs[&number].view else {
            return Vec::new();
        };
        let paths = self.paths.iter().filter(|(path, _)| is_in(path, &view.top));
        let seen = paths.map(|(path, thing)| {
            let path = path.strip_prefix(&view.top).unwrap();
            let kind = self.things[thing].what.kind();
            (if path.is_empty() { "/" } else { path }.into(), kind)
        });
        seen.collect()
    }

    /// Returns the programs for which admissions of this one wait.
    pub fn guests_of(&self, by: u64) -> BTreeSet<u64> {
        let waiting = self.waiting.iter().filter(|waiting| waiting.by == by);
        waiting.map(|waiting| waiting.to).collect()
    }

    /// Returns every path, and the number of the kind of what is there.
    pub fn tree(&self) -> Vec<(String, u64)> {
        let kind = |thing| self.things[thing].what.kind();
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
    fn add(&mut self, path: &str, what: What) {
        self.made += 1;
        let thing = Thing {
            what,
            times: vec![self.now],
            number: None,
            place: place_of(path),
        };
        self.things.insert(self.made, thing);
        self.paths.insert(path.into(), self.made);
    }

    fn at(&self, path: &str) -> Option<&Thing> {
        self.paths.get(path).map(|thing| &self.things[thing])
    }

    fn at_mut(&mut self, path: &str) -> &mut Thing {
        self.things.get_mut(&self.paths[path]).unwrap()
    }

    fn is_file(&self, path: &str) -> bool {
        self.kind_at(path) == Some(FILE)
    }

    fn is_folder(&self, path: &str) -> bool {
        self.kind_at(path) == Some(FOLDER_KIND)
    }

    fn is_link(&self, path: &str) -> bool {
        self.kind_at(path) == Some(LINK)
    }

    fn kind_at(&self, path: &str) -> Option<u64> {
        self.at(path).map(|thing| thing.what.kind())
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

    /// Returns how many Pages everything at a place in RAM counts.
    fn used(&self, place: u64) -> u64 {
        let here = self.things.values().filter(|thing| thing.place == place);
        let pages = here.map(|thing| match &thing.what {
            What::File(bytes) => 1 + (bytes.len() as u64).div_ceil(PAGE),
            // "A folder counts as 1, also `/`, and so does a link."
            What::Folder | What::Link(_) => 1,
        });
        pages.sum()
    }

    /// Returns how many Pages or blocks somebody can fill at a place. `/bin` and `/usr` "have
    /// room of their own", and the page has no limit for it.
    fn free(&self, place: u64) -> u64 {
        match place {
            MAIN if ON_DISK => self.free_blocks,
            MAIN => self.limit - self.used(MAIN),
            TMP => self.tmp - self.used(TMP),
            _ => 1 << 30,
        }
    }

    /// Returns whether there is room for something new at a path.
    fn has_room_at(&self, path: &str) -> bool {
        self.free(place_of(path)) > 0
    }

    /// Returns to which path a path leads, by the rules of "The tree", "Links" and "Errors". The
    /// last name need not exist. `word` is that of the length. `follows` is whether the request
    /// follows a link at the end.
    fn find(&self, who: u64, path: &[u8], word: u64, follows: bool) -> Result<Found, Refused> {
        let refused = |step, error| Refused {
            step,
            error,
            is_link_with_slash: false,
        };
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
        let start = if path.starts_with(b"/") {
            &view.top
        } else {
            &view.current
        };
        let mut found = Found {
            place: start.clone(),
            slash: path.ends_with(b"/"),
            is_link_with_slash: false,
        };
        match self.walk(&mut found, &view.top, split(path).collect(), follows) {
            Ok(()) => Ok(found),
            Err(error) => Err(Refused {
                step: 4,
                error,
                is_link_with_slash: found.is_link_with_slash,
            }),
        }
    }

    /// Follows names from the place on that `found` has, and changes it.
    fn walk(
        &self,
        found: &mut Found,
        top: &str,
        mut names: VecDeque<String>,
        follows: bool,
    ) -> Result<(), Error> {
        let check = |folder: &str| match self.kind_at(folder) {
            Some(FOLDER_KIND) => Ok(()),
            Some(FILE) => Err(NOT_A_FOLDER),
            // Only the first folder can be a link here, and what the server remembers "is never
            // a link".
            _ => Err(Error::NotFound),
        };
        let mut links = 0;
        check(&found.place)?;
        while let Some(name) = names.pop_front() {
            check(&found.place)?;
            match &name[..] {
                "." => {}
                ".." if found.place == top => {}
                ".." => found.place = parent(&found.place).into(),
                name => {
                    let next = format!("{}/{name}", found.place);
                    let is_last = names.is_empty();
                    if let Some(Thing {
                        what: What::Link(target),
                        ..
                    }) = self.at(&next)
                        && (follows || !is_last || found.slash)
                    {
                        found.is_link_with_slash |= is_last && !follows;
                        links += 1;
                        unless(links <= MAX_LINKS, TOO_MANY_LINKS)?;
                        unless(is_path(target), Error::NotFound)?;
                        found.slash |= is_last && target.ends_with(b"/");
                        for name in split(target).rev() {
                            names.push_front(name);
                        }
                        if target.starts_with(b"/") {
                            found.place = top.into();
                        }
                    } else {
                        found.place = next;
                    }
                }
            }
            // The most important rule of all.
            assert!(is_in(&found.place, top), "{names:?} leads out of {top:?}");
        }
        Ok(())
    }

    /// Does the same as [`Self::find`] for the last or only path of a request.
    fn locate(
        &self,
        who: u64,
        path: &[u8],
        (word, follows): (u64, bool),
        also: &mut Vec<Result<(), Error>>,
    ) -> Result<Found, Error> {
        self.find(who, path, word, follows).map_err(|refused| {
            if refused.is_link_with_slash {
                // The page leaves open which one counts if nobody can follow the link: that, or
                // that the request means the link itself.
                also.push(Err(NOT_A_FOLDER));
            }
            refused.error
        })
    }

    /// Does the same for a request that needs a folder.
    fn find_folder(&self, who: u64, path: &[u8], word: u64) -> Result<String, Refused> {
        let place = self.find(who, path, word, true)?.place;
        let (step, error) = match self.kind_at(&place) {
            Some(FOLDER_KIND) => return Ok(place),
            Some(_) => (7, NOT_A_FOLDER),
            None => (6, Error::NotFound),
        };
        Err(Refused {
            step,
            error,
            is_link_with_slash: false,
        })
    }

    /// Goes through the errors of `look_up`, `look_at`, `set_time` and `space_at`. Returns where
    /// the path leads.
    fn find_something(
        &self,
        who: u64,
        path: &[u8],
        follows: bool,
        also: &mut Vec<Result<(), Error>>,
    ) -> Result<String, Error> {
        let found = self.locate(who, path, (1, follows), also)?;
        if found.is_link_with_slash {
            // "With a `/` at the end, the target is meant, but the requests that mean the link
            // itself fail with `NotAFolder`." The page leaves open which half is for those that
            // can choose.
            also.push(Err(NOT_A_FOLDER));
        }
        unless(self.at(&found.place).is_some(), Error::NotFound)?;
        let is_right = self.is_folder(&found.place) || !found.slash;
        unless(is_right, NOT_A_FOLDER)?;
        Ok(found.place)
    }

    /// Returns whether a program may "change something" at a place.
    fn may_change(&self, who: u64, place: &str) -> bool {
        self.may_change_at(who, place_of(place))
    }

    /// Does the same for the number of a place. A program that sees nothing may not.
    fn may_change_at(&self, who: u64, place: u64) -> bool {
        let view = self.programs[&who].view.as_ref();
        let writes = view.is_some_and(|view| view.writes);
        writes && (who == 1 || ![BIN, USR].contains(&place))
    }

    /// Returns the Pages of a place, and how many of them are free, as `space_at` does.
    fn space_at(&self, place: u64) -> (u64, u64) {
        match place {
            MAIN => (place::pages(self.limit), self.free(MAIN)),
            TMP => (self.tmp, self.free(TMP)),
            _ => (self.used(place), 0),
        }
    }

    fn uses(&self, who: u64, stream: u64) -> Result<&Stream, Error> {
        let is_user = self.programs[&who].streams.contains(&stream);
        unless(is_user, Error::NotFound)?;
        Ok(&self.streams[&stream])
    }

    /// Returns how large the file of a stream is.
    fn size(&self, stream: &Stream) -> u64 {
        self.things[&stream.thing].bytes().len() as u64
    }

    /// Returns how many programs the server watches at least: its clients, and those for which
    /// admissions wait. And it returns how many it can watch at most. The page leaves open whether
    /// it still watches a program after `take_back`, or after it has forgotten an admission, and
    /// what makes a program without a buffer a client. `except` does not count.
    fn watched(&self, except: u64) -> (usize, usize) {
        let clients = self.programs.iter();
        let clients = clients.filter(|(_, program)| program.buffer.is_some());
        let mut watched: BTreeSet<u64> = clients.map(|(number, _)| *number).collect();
        watched.extend(self.waiting.iter().map(|waiting| waiting.to));
        watched.remove(&except);
        let least = watched.len() + self.strangers;
        watched.extend(self.programs.keys());
        watched.extend(&self.let_in);
        watched.remove(&except);
        (least, watched.len() + self.strangers)
    }

    /// Returns whether the server can have no place for a program that has no buffer yet. The page
    /// leaves open whether programs that are only admitted use up the 256 places. "A program that
    /// starts many others can use up these places."
    pub fn may_lack_place(&self, who: u64) -> bool {
        let is_expected = self.waiting.iter().any(|waiting| waiting.to == who);
        !self.has_buffer(who) && !is_expected && self.watched(who).1 >= MAX_WATCHED
    }

    /// Makes sure that the server can watch one more program.
    fn check_watched(&self, to: u64, also: &mut Vec<Result<(), Error>>) -> Result<(), Error> {
        let is_client = self.programs.contains_key(&to) && self.has_buffer(to);
        let is_expected = self.waiting.iter().any(|waiting| waiting.to == to);
        if is_client || is_expected || self.ended.contains(&to) {
            return Ok(());
        }
        let (least, most) = self.watched(to);
        unless(least < MAX_WATCHED, Error::LimitReached)?;
        if most >= MAX_WATCHED {
            also.push(Err(Error::LimitReached));
        }
        Ok(())
    }

    /// Says whether a program can give another admission to `to`. `is_new` is whether there is none
    /// yet that it repeats or replaces. The page of `files` names only the first of the two limits
    /// for `admit_to`, and refers to the page about streams, which has both.
    fn check_waiting(
        &self,
        (by, to): (u64, u64),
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
            return self.check_watched(to, also);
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
            | Request::LookAt {
                about: About::Path(path),
                ..
            }
            | Request::SetTime {
                about: About::Path(path),
                ..
            }
            | Request::MakeLink { path, .. }
            | Request::ReadLink { path }
            | Request::Entries { path, .. }
            | Request::SpaceAt { path }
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
                let follows = how & (DO_NOT_FOLLOW | MUST_BE_NEW) == 0;
                let found = self.locate(who, path, (1, follows), also)?;
                let place = found.place;
                if found.is_link_with_slash {
                    // The page leaves open whether the target counts, or the link itself.
                    also.push(Err(NOT_A_FOLDER));
                }
                unless(!self.is_folder(&place), IS_A_FOLDER)?;
                unless(!found.slash, NOT_A_FOLDER)?;
                let is_new = how & MUST_BE_NEW != 0;
                unless(!self.is_link(&place) || is_new, TOO_MANY_LINKS)?;
                let exists = self.at(&place).is_some();
                unless(exists || how & MAKE != 0, Error::NotFound)?;
                unless(!exists || !is_new, Error::AlreadyExists)?;
                let changes = how & FOR_WRITING != 0 || !exists;
                unless(!changes || self.may_change(who, &place), Error::NotAllowed)?;
                if !exists {
                    also.extend(Self::refusal_of(&place));
                }
                unless(program.streams.len() < MAX_STREAMS, Error::LimitReached)?;
                unless(exists || self.has_room_at(&place), FULL)
            }
            Request::List { path, after } | Request::Entries { path, after } => {
                let found = self.find_folder(who, path, 1);
                let is_name = after.is_empty() || is_name(after);
                if let Err(Refused {
                    step: 1 | 2, error, ..
                }) = found
                {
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
                let found = self.locate(who, path, (1, false), also)?;
                // "That counts directly after the errors of all their paths."
                unless(!found.is_link_with_slash, NOT_A_FOLDER)?;
                let place = found.place;
                if self.is_file(&place) && found.slash {
                    // The page leaves open which of the two counts.
                    also.push(Err(NOT_A_FOLDER));
                }
                unless(self.at(&place).is_none(), Error::AlreadyExists)?;
                unless(self.may_change(who, &place), Error::NotAllowed)?;
                unless(self.has_room_at(&place), FULL)
            }
            Request::Remove { path, kind } => {
                unless([FILE, FOLDER_KIND].contains(kind), wrong(2))?;
                let found = self.locate(who, path, (1, false), also)?;
                if found.is_link_with_slash {
                    // The page leaves open which one counts if the target does not exist.
                    also.push(Err(NOT_A_FOLDER));
                }
                let place = found.place;
                unless(self.at(&place).is_some(), Error::NotFound)?;
                // "That counts directly after the errors of all their paths, and after
                // `NotFound`."
                unless(!found.is_link_with_slash, NOT_A_FOLDER)?;
                let is_folder = self.is_folder(&place);
                unless(*kind == FOLDER_KIND || !is_folder, IS_A_FOLDER)?;
                // "A path with `/` at its end never names a file."
                let is_right = is_folder || (*kind == FILE && !found.slash);
                unless(is_right, NOT_A_FOLDER)?;
                let may = !self.is_kept(who, &place) && self.may_change(who, &place);
                unless(may, Error::NotAllowed)?;
                unless(self.names(&place).is_empty(), NOT_EMPTY)
            }
            Request::Rename { old, new } => self.check_rename(who, old, new, also),
            Request::LookUp { path } | Request::SpaceAt { path } => {
                self.find_something(who, path, true, also).map(|_| ())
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
                unless(is_program(*to), wrong(1))?;
                unless(are_rights, wrong(4))?;
                unless(*to != who, wrong(1))?;
                let (top, current) = self.both(
                    self.find_folder(who, top, 2),
                    // "`.` is always the current folder of the caller."
                    match &program.view {
                        Some(view) if **current == b"."[..] => Ok(view.current.clone()),
                        _ => self.find_folder(who, current, 3),
                    },
                    also,
                )?;
                unless(is_in(&current, &top), wrong(3))?;
                let view = program.view.as_ref().unwrap();
                unless(view.writes || *rights == READ_ONLY, Error::NotAllowed)?;
                let is_new = !self.waiting.iter().any(|waiting| {
                    let is_view = matches!(waiting.what, Admitted::View(_));
                    is_view && (waiting.by, waiting.to) == (who, *to)
                });
                self.check_waiting((who, *to), is_new, also)
            }
            Request::SetFolder { path } => {
                let found = self.find_folder(who, path, 1);
                found.map(|_| ()).map_err(|refused| refused.error)
            }
            Request::Folder => {
                let can = program.buffer.is_some() && program.view.is_some();
                unless(can, Error::NotAllowed)
            }
            Request::Read { stream, most, way } => {
                self.check_bytes(who, *most, *way)?;
                let stream = self.uses(who, *stream)?;
                unless(stream.how & FOR_READING != 0, Error::NotAllowed)
            }
            Request::Write {
                stream, count, way, ..
            } => {
                self.check_bytes(who, *count, *way)?;
                let stream = self.uses(who, *stream)?;
                unless(stream.how & FOR_WRITING != 0, Error::NotAllowed)?;
                let (start, room) = self.room(stream, *way);
                if start > self.size(stream) + (1 << 20) {
                    // The page leaves open which of the two counts.
                    if start >= room {
                        also.push(Err(FULL));
                    }
                    return Err(TOO_FAR);
                }
                if !self.things[&stream.thing].is_in_ram() && self.free_blocks == 1 {
                    // The first byte can need two: one for the record in which it lies, and one
                    // for the contents of a small file, which lay in the block with its size.
                    also.push(Err(FULL));
                }
                unless(start < room, FULL)
            }
            Request::Seek { stream, by, from } => {
                unless(*from <= FROM_END, wrong(3))?;
                let stream = self.uses(who, *stream)?;
                let new = self.sought(stream, *by, *from);
                unless((0..1 << 48).contains(&new), wrong(2))
            }
            Request::SetSize { stream, size } => {
                unless(*size < 1 << 48, wrong(2))?;
                let stream = self.uses(who, *stream)?;
                unless(stream.how & FOR_WRITING != 0, Error::NotAllowed)?;
                let old = self.size(stream);
                unless(*size <= old + (1 << 20), TOO_FAR)?;
                let more = size.div_ceil(PAGE).saturating_sub(old.div_ceil(PAGE));
                let thing = &self.things[&stream.thing];
                if !thing.is_in_ram() {
                    // The page does not say how many blocks the zeros need.
                    if *size > old && self.free_blocks < more + 16 {
                        also.push(Err(FULL));
                    }
                    return Ok(());
                }
                unless(more <= self.free(thing.place), FULL)
            }
            Request::LookAt { about, itself } => {
                unless(*itself <= 1, wrong(3))?;
                match about {
                    About::Path(path) => {
                        unless(!path.is_empty(), wrong(2))?;
                        let found = self.find_something(who, path, *itself == 0, also);
                        found.map(|_| ())
                    }
                    About::Stream(stream) => {
                        unless(*stream != 0, wrong(2))?;
                        unless(self.has_buffer(who), Error::NotAllowed)?;
                        self.uses(who, *stream).map(|_| ())
                    }
                }
            }
            Request::SetTime {
                about,
                seconds,
                rest,
            } => {
                let is_one = match about {
                    About::Path(path) => !path.is_empty(),
                    About::Stream(stream) => *stream != 0,
                };
                unless(is_one, wrong(2))?;
                unless(*seconds < 1 << 48, wrong(3))?;
                let itself = rest & THE_LINK_ITSELF != 0;
                let is_stream = matches!(about, About::Stream(_));
                let is_right = rest & !THE_LINK_ITSELF < 1_000_000_000 && !(itself && is_stream);
                unless(is_right, wrong(4))?;
                match about {
                    About::Stream(stream) => {
                        let stream = self.uses(who, *stream)?;
                        unless(stream.how & FOR_WRITING != 0, Error::NotAllowed)
                    }
                    About::Path(path) => {
                        let place = self.find_something(who, path, !itself, also)?;
                        unless(self.may_change(who, &place), Error::NotAllowed)
                    }
                }
            }
            Request::MakeLink { target, path } => {
                unless(self.has_buffer(who), Error::NotAllowed)?;
                let is_right = (1..=1_024).contains(&target.len())
                    && !target.contains(&0)
                    && str::from_utf8(target).is_ok();
                unless(is_right, wrong(1))?;
                let found = self.locate(who, path, (2, false), also)?;
                unless(!found.is_link_with_slash, NOT_A_FOLDER)?;
                let place = found.place;
                unless(self.at(&place).is_none(), Error::AlreadyExists)?;
                unless(!found.slash, NOT_A_FOLDER)?;
                unless(self.may_change(who, &place), Error::NotAllowed)?;
                also.extend(Self::refusal_of(&place));
                unless(self.has_room_at(&place), FULL)
            }
            Request::ReadLink { path } => {
                let found = self.locate(who, path, (1, false), also)?;
                if found.is_link_with_slash || (self.is_file(&found.place) && found.slash) {
                    // The page leaves open which one counts: for a link whose target does not
                    // exist, and for a file.
                    also.push(Err(NOT_A_FOLDER));
                }
                unless(self.at(&found.place).is_some(), Error::NotFound)?;
                unless(!found.is_link_with_slash, NOT_A_FOLDER)?;
                unless(self.is_link(&found.place), NOT_A_LINK)
            }
            Request::Ready { stream, directions } => {
                unless((1..=3).contains(directions), wrong(2))?;
                self.uses(who, *stream).map(|_| ())
            }
            // "No capability has arrived."
            Request::Listen => Err(wrong(5)),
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
                self.check_waiting((who, *to), is_new, also)
            }
        }
    }

    /// Returns the top folder of a program that has one.
    fn top_of(&self, who: u64) -> &str {
        &self.programs[&who].view.as_ref().unwrap().top
    }

    /// The page calls `/bin` and `/usr` folders, and leaves open whether `init` can make a file or
    /// link with one of these names. Returns the other answer that this allows.
    fn refusal_of(path: &str) -> Option<Result<(), Error>> {
        let is_one = ["/bin", "/usr"].contains(&path);
        is_one.then_some(Err(Error::NotAllowed))
    }

    /// Returns whether nobody, or not this program, can remove or rename what is at a path.
    fn is_kept(&self, who: u64, path: &str) -> bool {
        path == self.top_of(who) || ["/home", "/tmp"].contains(&path)
    }

    /// Returns where `seek` leads.
    fn sought(&self, stream: &Stream, by: i64, from: u64) -> i128 {
        let start = match from {
            FROM_START => 0,
            FROM_POSITION => stream.position,
            _ => self.size(stream),
        };
        i128::from(start) + i128::from(by)
    }

    /// Returns whether an admission to a stream waits.
    fn waits(&self, by: u64, to: u64, stream: u64) -> bool {
        self.waiting.iter().any(|waiting| {
            let is_same = matches!(waiting.what, Admitted::Stream(other) if other == stream);
            is_same && (waiting.by, waiting.to) == (by, to)
        })
    }

    /// Goes through the errors of two paths, "first the old one".
    fn both<T>(
        &self,
        first: Result<T, Refused>,
        second: Result<T, Refused>,
        also: &mut Vec<Result<(), Error>>,
    ) -> Result<(T, T), Error> {
        match (first, second) {
            (Ok(first), Ok(second)) => Ok((first, second)),
            (Ok(_), Err(second)) => Err(second.error),
            (Err(first), second) => {
                // The page leaves open whether this means all steps for the first path and then
                // all for the second one, or each step for both. And if the first path means a
                // link itself, nobody needs to follow it: that it ends with `/` counts "after the
                // errors of all their paths".
                if let Err(second) = second
                    && (second.step < first.step || first.is_link_with_slash)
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
        let [first, second] = [(old, 1), (new, 2)].map(|(path, word)| {
            let found = self.find(who, path, word, false);
            if let Err(refused) = &found
                && refused.is_link_with_slash
            {
                // The page leaves open which one counts if nobody can follow the link.
                also.push(Err(NOT_A_FOLDER));
            }
            found
        });
        if let (Ok(first), Err(second)) = (&first, &second)
            && second.is_link_with_slash
            && self.at(&first.place).is_none()
        {
            // The link itself does not count before the missing old path.
            also.push(Err(Error::NotFound));
        }
        let (old, new) = self.both(first, second, also)?;
        if old.is_link_with_slash {
            // The same if its target does not exist.
            also.push(Err(NOT_A_FOLDER));
        }
        unless(self.at(&old.place).is_some(), Error::NotFound)?;
        let is_folder = self.is_folder(&old.place);
        unless(!old.is_link_with_slash, NOT_A_FOLDER)?;
        unless(!new.is_link_with_slash, NOT_A_FOLDER)?;
        unless(is_folder || !old.slash, NOT_A_FOLDER)?;
        let (old, slash, new) = (old.place, new.slash, new.place);
        let may = self.may_change(who, &old) && self.may_change(who, &new);
        unless(!self.is_kept(who, &old) && may, Error::NotAllowed)?;
        if old == new {
            return Ok(());
        }
        let are_apart = |folder| is_in(&old, folder) != is_in(&new, folder);
        unless(!are_apart("/bin") && !are_apart("/usr"), Error::NotAllowed)?;
        unless(!are_apart("/tmp"), OTHER_PLACE)?;
        unless(!is_in(&new, &old), wrong(2))?;
        if is_folder {
            let is_right = self.at(&new).is_none() || self.is_folder(&new);
            unless(is_right, NOT_A_FOLDER)?;
        } else {
            unless(!self.is_folder(&new), IS_A_FOLDER)?;
            unless(!slash, NOT_A_FOLDER)?;
        }
        unless(self.names(&new).is_empty(), NOT_EMPTY)
    }

    /// Goes through the first errors of `read` and `write`.
    fn check_bytes(&self, who: u64, count: u64, way: Way) -> Result<(), Error> {
        unless(self.has_buffer(who), Error::NotAllowed)?;
        unless(
            (1..=self.programs[&who].pages * 4_096).contains(&count),
            wrong(2),
        )?;
        // "After the number of bytes, one more counts."
        unless(!matches!(way, Way::At(place) if place >= 1 << 48), wrong(3))
    }

    /// Returns where a write to a stream begins, and how large the file can become.
    fn room(&self, stream: &Stream, way: Way) -> (u64, u64) {
        let size = self.size(stream);
        let is_at_the_end = stream.how & AT_THE_END != 0;
        let start = match way {
            Way::At(place) => place,
            _ if is_at_the_end => size,
            _ => stream.position,
        };
        let thing = &self.things[&stream.thing];
        if thing.is_in_ram() {
            return (start, (size.div_ceil(PAGE) + self.free(thing.place)) * PAGE);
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
        assert_eq!(number >> 63 == 1, known.is_in_ram(), "{number}");
        assert_eq!(*known.number.get_or_insert(number), number);
    }

    /// Checks kind, size and time of what is at a path.
    fn check_facts(&mut self, path: &str, kind: u64, size: u64, time: u64) {
        let thing = self.at_mut(path);
        let right = (thing.what.kind(), thing.what.size());
        assert_eq!((kind, size), right, "{path:?}");
        let old = thing.times.clone();
        // Only whole seconds are known here.
        thing.times.retain(|(seconds, _)| *seconds == time);
        let has_one = !thing.times.is_empty();
        assert!(has_one, "{path:?} has {time}, and not {old:?}");
    }

    /// Does the same with the exact time, and with the number.
    fn check_exactly(&mut self, thing: usize, (kind, size): (u64, u64), time: Time, number: u64) {
        let known = self.things.get_mut(&thing).unwrap();
        assert_eq!((kind, size), (known.what.kind(), known.what.size()));
        let times = &mut known.times;
        assert!(times.contains(&time), "{time:?}, and not {times:?}");
        *times = vec![time];
        self.check_number(thing, number);
    }

    /// Returns what a path leads to, or the file of a stream.
    fn thing_of(&self, who: u64, about: &About, follows: bool) -> usize {
        match about {
            About::Path(path) => {
                let found = self.find(who, path, 0, follows);
                let place = found.map_err(|refused| refused.error).unwrap().place;
                self.paths[&place]
            }
            About::Stream(stream) => self.streams[stream].thing,
        }
    }

    /// Checks the answer to a request that has worked, and does the same. `bytes` is the start
    /// of the buffer, as long as word 1 says.
    pub fn carry_out(&mut self, who: u64, request: &Request, words: [u64; 4], bytes: &[u8]) {
        let find = |model: &Self, path: &[u8], follows| {
            let found = model.find(who, path, 0, follows);
            found.map_err(|refused| refused.error).unwrap().place
        };
        let place = |model: &Self, path: &[u8]| find(model, path, true);
        // For the requests that mean a link itself.
        let itself = |model: &Self, path: &[u8]| find(model, path, false);
        let [one, two, three, four] = words;
        // How many words the answer has. The others must be 0.
        let mut used = 0;
        match request {
            Request::Describe(protocol) => {
                used = 2;
                assert_eq!((one, two), (*protocol, 3));
            }
            Request::Buffer(_) => {
                used = 2;
                let large = self.programs.values().filter(|program| program.pages == 64);
                let large = large.count() + self.strangers.min(16);
                let with_buffer = self.programs.values().filter(|one| one.buffer.is_some());
                let with_buffer = with_buffer.count() + self.strangers;
                let program = self.programs.get_mut(&who).unwrap();
                if program.buffer.is_none() {
                    program.buffer = Some(one);
                    program.pages = match (large, with_buffer) {
                        (..16, _) => 64,
                        (_, ..64) => 16,
                        _ => 4,
                    };
                }
                assert_eq!((program.buffer, program.pages), (Some(one), two));
            }
            Request::Open { path, how } => {
                used = 2;
                let path = find(self, path, how & (DO_NOT_FOLLOW | MUST_BE_NEW) == 0);
                if !self.is_file(&path) {
                    self.add(&path, What::File(Vec::new()));
                    self.touch(parent(&path));
                } else if how & EMPTY != 0 {
                    let now = self.now;
                    let thing = self.at_mut(&path);
                    let contents = thing.bytes_mut();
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
                names.retain(|name| {
                    let is_link = self.is_link(&format!("{path}/{name}"));
                    name.as_bytes() > &after[..] && !is_link
                });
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
                let path = itself(self, path);
                self.add(&path, What::Folder);
                self.touch(parent(&path));
            }
            Request::Remove { path, .. } => {
                let path = itself(self, path);
                self.paths.remove(&path);
                self.touch(parent(&path));
            }
            Request::Rename { old, new } => {
                let (old, new) = (itself(self, old), itself(self, new));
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
                    current: if **current == b"."[..] {
                        self.programs[&who].view.as_ref().unwrap().current.clone()
                    } else {
                        place(self, current)
                    },
                    writes: *rights == READ_WRITE,
                };
                self.waiting.retain(|waiting| {
                    let is_view = matches!(waiting.what, Admitted::View(_));
                    !is_view || (waiting.by, waiting.to) != (who, *program)
                });
                if !self.ended.contains(program) {
                    self.let_in.insert(*program);
                    self.waiting.push(Waiting {
                        by: who,
                        to: *program,
                        what: Admitted::View(view),
                    });
                }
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
                assert_eq!(two, self.free(MAIN));
            }
            Request::Read { stream, most, way } => {
                used = 1;
                let stream = self.streams.get_mut(stream).unwrap();
                let contents = self.things[&stream.thing].bytes();
                let start = match way {
                    Way::At(place) => *place,
                    _ => stream.position,
                };
                let start = contents.len().min(usize::try_from(start).unwrap());
                let rest = &contents[start..];
                // There can be fewer bytes than there could be, but 0 means the end.
                assert!(one <= *most && (one > 0 || rest.is_empty()));
                assert_eq!(Some(bytes), rest.get(..bytes.len()));
                if !matches!(way, Way::At(_)) {
                    stream.position += one;
                }
            }
            Request::Write {
                stream: number,
                count,
                first,
                way,
            } => {
                used = 1;
                let (start, room) = self.room(&self.streams[number], *way);
                assert!((1..=*count).contains(&one) && start + one <= room);
                let stream = self.streams.get_mut(number).unwrap();
                let thing = self.things.get_mut(&stream.thing).unwrap();
                let contents = thing.bytes_mut();
                let [start, end] =
                    [start, start + one].map(|place| usize::try_from(place).unwrap());
                if contents.len() < end {
                    contents.resize(end, 0);
                }
                contents[start..end].copy_from_slice(&pattern(one, *first));
                thing.times = vec![self.now];
                if !matches!(way, Way::At(_)) {
                    stream.position = end as u64;
                }
            }
            Request::Close { stream } => {
                self.programs.get_mut(&who).unwrap().streams.remove(stream);
            }
            Request::Admit { stream, program } => {
                if !self.ended.contains(program) && !self.waits(who, *program, *stream) {
                    self.let_in.insert(*program);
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
            Request::Seek { stream, by, from } => {
                used = 2;
                let new = self.sought(&self.streams[stream], *by, *from);
                assert_eq!(
                    (i128::from(one), two),
                    (new, self.size(&self.streams[stream]))
                );
                self.streams.get_mut(stream).unwrap().position = one;
            }
            Request::SetSize { stream, size } => {
                let now = self.now;
                let thing = self.streams[stream].thing;
                let thing = self.things.get_mut(&thing).unwrap();
                let size = usize::try_from(*size).unwrap();
                if thing.bytes().len() == size {
                    // The page leaves open whether that is a change.
                    thing.times.push(now);
                } else {
                    thing.bytes_mut().resize(size, 0);
                    thing.times = vec![now];
                }
            }
            Request::LookAt { about, itself } => {
                used = 1;
                assert_eq!(one, 48);
                let look = Look::new(bytes);
                let thing = self.thing_of(who, about, *itself == 0);
                self.check_exactly(thing, (look.kind, look.size), look.time, look.number);
                let place = self.things[&thing].place;
                assert_eq!(look.place, place);
                assert_eq!(look.may_change, self.may_change_at(who, place));
            }
            Request::SetTime {
                about,
                seconds,
                rest,
            } => {
                let thing = self.thing_of(who, about, rest & THE_LINK_ITSELF == 0);
                let billionths = rest & !THE_LINK_ITSELF;
                let time = (*seconds, u32::try_from(billionths).unwrap());
                self.things.get_mut(&thing).unwrap().times = vec![time];
            }
            Request::MakeLink { target, path } => {
                let path = itself(self, path);
                self.add(&path, What::Link(target.to_vec()));
                self.touch(parent(&path));
            }
            Request::ReadLink { path } => {
                used = 1;
                let path = itself(self, path);
                let is_right =
                    matches!(&self.at(&path).unwrap().what, What::Link(target) if target == bytes);
                assert!(is_right, "{path:?} does not lead to {bytes:?}");
            }
            Request::Entries { path, after } => {
                used = 2;
                let path = place(self, path);
                let mut names = self.names(&path);
                names.retain(|name| name.as_bytes() > &after[..]);
                let members = members(bytes);
                assert!(!members.is_empty() || names.is_empty());
                assert_eq!(two, u64::from(members.len() < names.len()));
                assert!(members.len() <= names.len());
                for (member, name) in members.iter().zip(names) {
                    assert_eq!(member.name, name.as_bytes());
                    let thing = self.paths[&format!("{path}/{name}")];
                    let facts = (member.kind, member.size);
                    self.check_exactly(thing, facts, member.time, member.number);
                }
            }
            Request::SpaceAt { path } => {
                used = 3;
                let place = self.at(&place(self, path)).unwrap().place;
                let (pages, free) = self.space_at(place);
                assert_eq!([one, two, three], [pages, free, place]);
            }
            Request::Ready { stream, directions } => {
                used = 1;
                // "Files are always ready", and "a direction for which the stream is not made is
                // never ready".
                assert_eq!(one, directions & self.streams[stream].how & 3);
            }
            Request::Unknown(_) | Request::Spoiled(_) | Request::Listen => {
                unreachable!("they never work")
            }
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
        // "The time of both folders changes, and not that of what is renamed."
        self.touch(parent(new));
    }
}
