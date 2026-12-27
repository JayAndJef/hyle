//! Protocol 6: files and folders. The file server serves it, together with
//! [streams](crate::streams).
//!
//! `docs/spec/files.md` specifies it.

mod details;
mod entry;
mod how;
mod path;

use core::num::{NonZeroU16, NonZeroU64};

pub use details::{Details, LONG_HEADER, LongEntries, LongEntry, Moment, Place, Thing};
pub use entry::{Entries, Entry, EntryKind, HEADER as ENTRY_HEADER};
pub use how::{Create, How, Rights};
pub use path::{MAX_FROM_TOP, MAX_NAME, MAX_PATH, check_name, check_path};

use crate::badge::ProgramNumber;
use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Argument, Error, Failure, own_error};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(6).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(3).unwrap();

/// The name of the service.
pub const SERVICE: &str = "files";

/// The number of [`Request::Open`].
pub const OPEN: u16 = 16;

/// The number of [`Request::List`].
pub const LIST: u16 = 17;

/// The number of [`Request::MakeFolder`].
pub const MAKE_FOLDER: u16 = 18;

/// The number of [`Request::Remove`].
pub const REMOVE: u16 = 19;

/// The number of [`Request::Rename`].
pub const RENAME: u16 = 20;

/// The number of [`Request::LookUp`].
pub const LOOK_UP: u16 = 21;

/// The number of [`Request::MoveTo`].
pub const MOVE_TO: u16 = 22;

/// The number of [`Request::AdmitTo`].
pub const ADMIT_TO: u16 = 23;

/// The number of [`Request::SetFolder`].
pub const SET_FOLDER: u16 = 24;

/// The number of [`Request::Folder`].
pub const FOLDER: u16 = 25;

/// The number of [`Request::Space`].
pub const SPACE: u16 = 26;

/// The number of [`Request::Seek`].
pub const SEEK: u16 = 27;

/// The number of [`Request::ReadAt`].
pub const READ_AT: u16 = 28;

/// The number of [`Request::WriteAt`].
pub const WRITE_AT: u16 = 29;

/// The number of [`Request::SetSize`].
pub const SET_SIZE: u16 = 30;

/// The number of [`Request::LookAt`].
pub const LOOK_AT: u16 = 31;

/// The number of [`Request::SetTime`].
pub const SET_TIME: u16 = 32;

/// The number of [`Request::MakeLink`].
pub const MAKE_LINK: u16 = 33;

/// The number of [`Request::ReadLink`].
pub const READ_LINK: u16 = 34;

/// The number of [`Request::Entries`].
pub const ENTRIES: u16 = 35;

/// The number of [`Request::SpaceAt`].
pub const SPACE_AT: u16 = 36;

/// A path leads through a file, or a request for folders names one.
pub const NOT_A_FOLDER: Error = own_error(100);

/// A request for files names a folder.
pub const IS_A_FOLDER: Error = own_error(101);

/// The folder is not empty.
pub const NOT_EMPTY: Error = own_error(102);

/// The server has no room left.
pub const FULL: Error = own_error(103);

/// The position is more than [`MAX_GAP`] bytes behind the end of the file.
pub const TOO_FAR: Error = own_error(104);

/// From the top of the tree on, the path has more than [`MAX_FROM_TOP`] bytes.
pub const PATH_TOO_LONG: Error = own_error(105);

/// The disk does not work.
pub const DISK_FAILED: Error = own_error(106);

/// The old and the new path are at places between which nothing can be renamed, such as a stick
/// and the disk.
pub const OTHER_PLACE: Error = own_error(107);

/// The request is for a link, and the path names something else.
pub const NOT_A_LINK: Error = own_error(108);

/// The path leads through more than [`MAX_LINKS`] links.
pub const TOO_MANY_LINKS: Error = own_error(109);

/// Through how many links a path can lead.
pub const MAX_LINKS: usize = 40;

/// The most names on a way, together with those in the targets of links. `.` and `..` count too.
/// More is [`TOO_MANY_LINKS`]. A path without links cannot have so many.
pub const MAX_NAMES: usize = 1_024;

/// How many Pages the buffer has in most cases.
pub const BUFFER_PAGES: u64 = 16;

/// How many Pages it has if fewer than [`LARGE_BUFFERS`] programs have such a large one.
pub const LARGE_BUFFER_PAGES: u64 = 64;

/// How many programs can have a large buffer at the same time.
pub const LARGE_BUFFERS: usize = 16;

/// How many Pages it has if [`FULL_BUFFERS`] programs have a buffer already.
pub const SMALL_BUFFER_PAGES: u64 = 4;

/// How many programs can have a buffer before the others get a small one.
pub const FULL_BUFFERS: usize = 64;

/// The first position that is too high for every file.
pub const POSITION_END: u64 = 1 << 48;

/// The most zeros that one write can put between the end of a file and its position.
pub const MAX_GAP: u64 = 1 << 20;

/// How many Pages the server has for files in RAM, and for `/tmp`, if nobody says otherwise.
pub const DEFAULT_LIMIT: u64 = 4_096;

/// How many programs the server can serve at once.
pub const MAX_CLIENTS: usize = 256;

/// Everything that a client can ask.
///
/// A `path` is the length of a path in the buffer. Decoding does not check it, because a
/// missing buffer counts before a wrong length. So the server has to do that, with
/// [`check_path`].
///
/// # Examples
/// ```
/// use protocol::files::{Create, How, Request};
/// use protocol::{Argument, Error, TypedRequest};
///
/// // Writing, and making the file if it does not exist.
/// let how = How::Write {
///     also_read: false,
///     append: false,
///     create: Create::IfMissing,
///     empty: false,
/// };
/// let mut message = Request::Open { path: 10, how, follow: true }.encode();
/// assert_eq!((message.label, message.words), (0x6_0010, [10, 10, 0, 0]));
///
/// // Making a file empty only to read it.
/// message.words[1] = 17;
/// assert_eq!(
///     Request::decode(&message),
///     Err(Error::InvalidArgument(Argument::Word2)),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer of the caller.
    Buffer,
    /// Opens a file as a stream.
    Open {
        /// The length of the path.
        path: u64,
        /// What for.
        how: How,
        /// Whether to go on at the target if the path ends with a link.
        follow: bool,
    },
    /// Asks what is in a folder.
    List {
        /// The length of the path.
        path: u64,
        /// The length of the name behind which the list begins, or 0.
        after: u64,
    },
    /// Makes a folder.
    MakeFolder {
        /// The length of the path.
        path: u64,
    },
    /// Removes a file or an empty folder.
    Remove {
        /// The length of the path.
        path: u64,
        /// Which of the two it must be.
        kind: EntryKind,
    },
    /// Gives a file or folder another path.
    Rename {
        /// The length of the old path.
        old: u64,
        /// The length of the new path.
        new: u64,
    },
    /// Asks what a path leads to.
    LookUp {
        /// The length of the path.
        path: u64,
    },
    /// Changes the position in a stream.
    MoveTo {
        /// The number of the stream.
        stream: u64,
        /// The position, below [`POSITION_END`].
        position: Position,
    },
    /// Says what another program sees.
    AdmitTo {
        /// The program. The server has to refuse the caller itself.
        program: ProgramNumber,
        /// The length of the path of its top folder.
        top: u64,
        /// The length of the path of its current folder.
        current: u64,
        /// What it may do there.
        rights: Rights,
    },
    /// Changes the current folder of the caller.
    SetFolder {
        /// The length of the path.
        path: u64,
    },
    /// Asks for the current folder of the caller.
    Folder,
    /// Asks how much room there is.
    Space,
    /// Changes the position in a stream relative to something.
    Seek {
        /// The number of the stream.
        stream: u64,
        /// How far.
        by: i64,
        /// From where.
        from: Origin,
    },
    /// Reads at a place, and leaves the position as it is. Decoding does not check the place,
    /// because other mistakes count before it.
    ReadAt {
        /// The number of the stream.
        stream: u64,
        /// How many bytes at most.
        most: u64,
        /// The place, which must be a valid [`Position`].
        place: u64,
    },
    /// Writes at a place, and leaves the position as it is. The place is as for
    /// [`ReadAt`](Self::ReadAt).
    WriteAt {
        /// The number of the stream.
        stream: u64,
        /// How many bytes.
        count: u64,
        /// The place, which must be a valid [`Position`].
        place: u64,
    },
    /// Makes a file shorter or longer.
    SetSize {
        /// The number of the stream.
        stream: u64,
        /// The new size.
        size: Position,
    },
    /// Asks for all about a file, folder or link.
    LookAt {
        /// Which one.
        what: What,
    },
    /// Changes the time of the last change.
    SetTime {
        /// Of what.
        what: What,
        /// The new time.
        time: Moment,
    },
    /// Makes a link.
    MakeLink {
        /// The length of the target.
        target: u64,
        /// The length of the path.
        path: u64,
    },
    /// Asks where a link leads.
    ReadLink {
        /// The length of the path.
        path: u64,
    },
    /// Asks what is in a folder, with links and numbers.
    Entries {
        /// The length of the path.
        path: u64,
        /// The length of the name behind which the list begins, or 0.
        after: u64,
    },
    /// Asks how much room there is at a place.
    SpaceAt {
        /// The length of the path.
        path: u64,
    },
}

/// From where [`Request::Seek`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// From the start of the file.
    Start,
    /// From the position.
    Position,
    /// From the end of the file.
    End,
}

/// What [`Request::LookAt`] and [`Request::SetTime`] are about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum What {
    /// What a path leads to.
    Path {
        /// The length of the path.
        length: NonZeroU64,
        /// Whether to go on at the target if the path ends with a link.
        follow: bool,
    },
    /// The file to which a stream leads.
    Stream(NonZeroU64),
}

impl What {
    /// Returns the first two words of the request.
    const fn words(self) -> [u64; 2] {
        match self {
            Self::Path { length, .. } => [length.get(), 0],
            Self::Stream(stream) => [0, stream.get()],
        }
    }

    /// Returns whether a link itself is meant.
    const fn is_link(self) -> bool {
        matches!(self, Self::Path { follow: false, .. })
    }

    /// Undoes [`What::words`].
    fn from_words([path, stream]: [u64; 2], follow: bool) -> Result<Self, Error> {
        match (NonZeroU64::new(path), NonZeroU64::new(stream)) {
            (Some(length), None) => Ok(Self::Path { length, follow }),
            (None, Some(stream)) => Ok(Self::Stream(stream)),
            _ => Err(Error::InvalidArgument(Argument::Word2)),
        }
    }
}

/// A position in a file, below [`POSITION_END`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position(u64);

impl Position {
    /// Returns `None` from [`POSITION_END`] on.
    #[must_use]
    pub const fn new(position: u64) -> Option<Self> {
        if position < POSITION_END {
            Some(Self(position))
        } else {
            None
        }
    }

    /// Returns the number itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// What the server answers on success, with one variant for each [`Request`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
    /// The buffer of the caller.
    Buffer(Buffer),
    /// The file is open.
    Open {
        /// The number of the new stream.
        stream: u64,
        /// The size of the file.
        size: u64,
    },
    /// [`Entries`] are at the start of the buffer.
    List {
        /// How many bytes they have together.
        bytes: u64,
        /// Whether others follow.
        more: bool,
    },
    /// There is a new folder.
    MakeFolder,
    /// The file or folder is gone.
    Remove,
    /// The file or folder has its new path.
    Rename,
    /// What the path leads to.
    LookUp {
        /// Whether it is a file or a folder.
        kind: EntryKind,
        /// The size of a file, or 0.
        size: u64,
        /// The time of the last change, in seconds since 1970.
        time: u64,
        /// The number that nothing else in the tree has at the moment.
        number: NonZeroU64,
    },
    /// The stream goes on at the new position.
    MoveTo {
        /// The size of the file.
        size: u64,
    },
    /// The program sees this from its next request on.
    AdmitTo,
    /// The caller has another current folder.
    SetFolder,
    /// The path is at the start of the buffer.
    Folder {
        /// Its length.
        path: u64,
    },
    /// How much room there is.
    Space {
        /// How many Pages the server has for files.
        pages: u64,
        /// How many of them are free.
        free: u64,
    },
    /// The stream goes on at the new position.
    Seek {
        /// The position.
        position: u64,
        /// The size of the file.
        size: u64,
    },
    /// The bytes are at the start of the buffer.
    ReadAt {
        /// How many. 0 is the end of the file.
        count: u64,
    },
    /// The bytes are in the file.
    WriteAt {
        /// How many of them, from the first one on.
        count: u64,
    },
    /// The file has its new size.
    SetSize,
    /// [`Details`] are at the start of the buffer.
    LookAt,
    /// The time has changed.
    SetTime,
    /// There is a new link.
    MakeLink,
    /// The target is at the start of the buffer.
    ReadLink {
        /// Its length.
        target: u64,
    },
    /// [`LongEntries`] are at the start of the buffer.
    Entries {
        /// How many bytes they have together.
        bytes: u64,
        /// Whether others follow.
        more: bool,
    },
    /// How much room there is.
    SpaceAt {
        /// How many Pages this place has for files.
        pages: u64,
        /// How many of them are free.
        free: u64,
        /// The place.
        place: Place,
    },
}

/// The bit of [`Request::Open`] for a link that is not to be followed.
const NO_FOLLOW: u64 = 1 << 6;

/// The bit of [`Request::SetTime`] for the time of a link itself, next to the billionths.
const LINK_ITSELF: u64 = 1 << 32;

/// The number of bytes in the answer to [`Request::LookAt`].
const DETAILS: u64 = 48;
const _: () = assert!(Details::SIZE == 48, "`DETAILS` must fit");

/// Reads the word that says whether others follow.
const fn more(word: u64) -> Result<bool, Failure> {
    match word {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Failure::Malformed),
    }
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Open { path, how, follow } => {
                let link = if follow { 0 } else { NO_FOLLOW };
                (OPEN, [path, how.number() | link, 0, 0])
            }
            Self::List { path, after } => (LIST, [path, after, 0, 0]),
            Self::MakeFolder { path } => (MAKE_FOLDER, [path, 0, 0, 0]),
            Self::Remove { path, kind } => (REMOVE, [path, kind.number(), 0, 0]),
            Self::Rename { old, new } => (RENAME, [old, new, 0, 0]),
            Self::LookUp { path } => (LOOK_UP, [path, 0, 0, 0]),
            Self::MoveTo { stream, position } => (MOVE_TO, [stream, position.get(), 0, 0]),
            Self::AdmitTo {
                program,
                top,
                current,
                rights,
            } => (ADMIT_TO, [program.get(), top, current, rights.number()]),
            Self::SetFolder { path } => (SET_FOLDER, [path, 0, 0, 0]),
            Self::Folder => (FOLDER, [0; 4]),
            Self::Space => (SPACE, [0; 4]),
            Self::Seek { stream, by, from } => {
                let from = match from {
                    Origin::Start => 0,
                    Origin::Position => 1,
                    Origin::End => 2,
                };
                (SEEK, [stream, by.cast_unsigned(), from, 0])
            }
            Self::ReadAt {
                stream,
                most,
                place,
            } => (READ_AT, [stream, most, place, 0]),
            Self::WriteAt {
                stream,
                count,
                place,
            } => (WRITE_AT, [stream, count, place, 0]),
            Self::SetSize { stream, size } => (SET_SIZE, [stream, size.get(), 0, 0]),
            Self::LookAt { what } => {
                let [path, stream] = what.words();
                (LOOK_AT, [path, stream, u64::from(what.is_link()), 0])
            }
            Self::SetTime { what, time } => {
                let [path, stream] = what.words();
                let link = if what.is_link() { LINK_ITSELF } else { 0 };
                let nanoseconds = u64::from(time.nanoseconds()) | link;
                (SET_TIME, [path, stream, time.seconds(), nanoseconds])
            }
            Self::MakeLink { target, path } => (MAKE_LINK, [target, path, 0, 0]),
            Self::ReadLink { path } => (READ_LINK, [path, 0, 0, 0]),
            Self::Entries { path, after } => (ENTRIES, [path, after, 0, 0]),
            Self::SpaceAt { path } => (SPACE_AT, [path, 0, 0, 0]),
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let wrong = Error::InvalidArgument;
        Ok(match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Self::Describe
            }
            BUFFER => {
                let [] = message.arguments()?;
                Self::Buffer
            }
            OPEN => {
                let [path, how] = message.arguments()?;
                let follow = how & NO_FOLLOW == 0;
                let how = How::from_number(how & !NO_FOLLOW).ok_or(wrong(Argument::Word2))?;
                Self::Open { path, how, follow }
            }
            LIST => {
                let [path, after] = message.arguments()?;
                Self::List { path, after }
            }
            MAKE_FOLDER => {
                let [path] = message.arguments()?;
                Self::MakeFolder { path }
            }
            REMOVE => {
                let [path, kind] = message.arguments()?;
                let kind = EntryKind::from_number(kind).ok_or(wrong(Argument::Word2))?;
                Self::Remove { path, kind }
            }
            RENAME => {
                let [old, new] = message.arguments()?;
                Self::Rename { old, new }
            }
            LOOK_UP => {
                let [path] = message.arguments()?;
                Self::LookUp { path }
            }
            MOVE_TO => {
                let [stream, position] = message.arguments()?;
                let position = Position::new(position).ok_or(wrong(Argument::Word2))?;
                Self::MoveTo { stream, position }
            }
            ADMIT_TO => {
                let [program, top, current, rights] = message.arguments()?;
                Self::AdmitTo {
                    program: ProgramNumber::new(program).ok_or(wrong(Argument::Word1))?,
                    top,
                    current,
                    rights: Rights::from_number(rights).ok_or(wrong(Argument::Word4))?,
                }
            }
            SET_FOLDER => {
                let [path] = message.arguments()?;
                Self::SetFolder { path }
            }
            FOLDER => {
                let [] = message.arguments()?;
                Self::Folder
            }
            SPACE => {
                let [] = message.arguments()?;
                Self::Space
            }
            SEEK => {
                let [stream, by, from] = message.arguments()?;
                let from = match from {
                    0 => Origin::Start,
                    1 => Origin::Position,
                    2 => Origin::End,
                    _ => return Err(wrong(Argument::Word3)),
                };
                Self::Seek {
                    stream,
                    by: by.cast_signed(),
                    from,
                }
            }
            READ_AT => {
                let [stream, most, place] = message.arguments()?;
                Self::ReadAt {
                    stream,
                    most,
                    place,
                }
            }
            WRITE_AT => {
                let [stream, count, place] = message.arguments()?;
                Self::WriteAt {
                    stream,
                    count,
                    place,
                }
            }
            SET_SIZE => {
                let [stream, size] = message.arguments()?;
                let size = Position::new(size).ok_or(wrong(Argument::Word2))?;
                Self::SetSize { stream, size }
            }
            LOOK_AT => {
                let [path, stream, link] = message.arguments()?;
                let follow = match link {
                    0 => true,
                    1 => false,
                    _ => return Err(wrong(Argument::Word3)),
                };
                let what = What::from_words([path, stream], follow)?;
                Self::LookAt { what }
            }
            SET_TIME => {
                let [path, stream, seconds, rest] = message.arguments()?;
                let follow = rest & LINK_ITSELF == 0;
                let what = What::from_words([path, stream], follow)?;
                if seconds >= Moment::SECONDS_END {
                    return Err(wrong(Argument::Word3));
                }
                let is_wrong_link = !follow && matches!(what, What::Stream(_));
                let nanoseconds = u32::try_from(rest & !LINK_ITSELF).ok();
                let time = nanoseconds.and_then(|rest| Moment::new(seconds, rest));
                let time = time.filter(|_| !is_wrong_link);
                let time = time.ok_or(wrong(Argument::Word4))?;
                Self::SetTime { what, time }
            }
            MAKE_LINK => {
                let [target, path] = message.arguments()?;
                Self::MakeLink { target, path }
            }
            READ_LINK => {
                let [path] = message.arguments()?;
                Self::ReadLink { path }
            }
            ENTRIES => {
                let [path, after] = message.arguments()?;
                Self::Entries { path, after }
            }
            SPACE_AT => {
                let [path] = message.arguments()?;
                Self::SpaceAt { path }
            }
            _ => return Err(Error::UnknownOperation),
        })
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        let words = match *self {
            Self::Describe { version } => {
                return Description {
                    protocol: NUMBER,
                    version,
                }
                .encode();
            }
            Self::Buffer(buffer) => return buffer.encode(),
            Self::Open { stream, size } => [stream, size, 0, 0],
            Self::List { bytes, more } => [bytes, u64::from(more), 0, 0],
            Self::LookUp {
                kind,
                size,
                time,
                number,
            } => [kind.number(), size, time, number.get()],
            Self::MoveTo { size } => [size, 0, 0, 0],
            Self::Folder { path } => [path, 0, 0, 0],
            Self::Space { pages, free } => [pages, free, 0, 0],
            Self::Seek { position, size } => [position, size, 0, 0],
            Self::ReadAt { count } | Self::WriteAt { count } => [count, 0, 0, 0],
            Self::LookAt => [DETAILS, 0, 0, 0],
            Self::ReadLink { target } => [target, 0, 0, 0],
            Self::Entries { bytes, more } => [bytes, u64::from(more), 0, 0],
            Self::SpaceAt { pages, free, place } => [pages, free, u64::from(place.number()), 0],
            Self::MakeFolder
            | Self::Remove
            | Self::Rename
            | Self::AdmitTo
            | Self::SetFolder
            | Self::SetSize
            | Self::SetTime
            | Self::MakeLink => [0; 4],
        };
        Message::success(words)
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        let done = |answer| message.results().map(|[]| answer);
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Open { .. } => {
                let [stream, size] = message.results()?;
                Ok(Self::Open { stream, size })
            }
            Request::List { .. } => {
                let [bytes, others] = message.results()?;
                let more = more(others)?;
                Ok(Self::List { bytes, more })
            }
            Request::MakeFolder { .. } => done(Self::MakeFolder),
            Request::Remove { .. } => done(Self::Remove),
            Request::Rename { .. } => done(Self::Rename),
            Request::LookUp { .. } => {
                let [kind, size, time, number] = message.results()?;
                Ok(Self::LookUp {
                    kind: EntryKind::from_number(kind).ok_or(Failure::Malformed)?,
                    size,
                    time,
                    number: NonZeroU64::new(number).ok_or(Failure::Malformed)?,
                })
            }
            Request::MoveTo { .. } => {
                let [size] = message.results()?;
                Ok(Self::MoveTo { size })
            }
            Request::AdmitTo { .. } => done(Self::AdmitTo),
            Request::SetFolder { .. } => done(Self::SetFolder),
            Request::Folder => {
                let [path] = message.results()?;
                Ok(Self::Folder { path })
            }
            Request::Space => {
                let [pages, free] = message.results()?;
                let is_right = free <= pages;
                is_right
                    .then_some(Self::Space { pages, free })
                    .ok_or(Failure::Malformed)
            }
            Request::Seek { .. } => {
                let [position, size] = message.results()?;
                Position::new(position).ok_or(Failure::Malformed)?;
                Ok(Self::Seek { position, size })
            }
            Request::ReadAt { most, .. } => {
                let [count] = message.results()?;
                let is_right = count <= *most;
                is_right
                    .then_some(Self::ReadAt { count })
                    .ok_or(Failure::Malformed)
            }
            Request::WriteAt { count: all, .. } => {
                let [count] = message.results()?;
                let is_right = (1..=*all).contains(&count);
                is_right
                    .then_some(Self::WriteAt { count })
                    .ok_or(Failure::Malformed)
            }
            Request::SetSize { .. } => done(Self::SetSize),
            Request::LookAt { .. } => {
                let [size] = message.results()?;
                let is_right = size == DETAILS;
                is_right.then_some(Self::LookAt).ok_or(Failure::Malformed)
            }
            Request::SetTime { .. } => done(Self::SetTime),
            Request::MakeLink { .. } => done(Self::MakeLink),
            Request::ReadLink { .. } => {
                let [target] = message.results()?;
                Ok(Self::ReadLink { target })
            }
            Request::Entries { .. } => {
                let [bytes, others] = message.results()?;
                let more = more(others)?;
                Ok(Self::Entries { bytes, more })
            }
            Request::SpaceAt { .. } => {
                let [pages, free, place] = message.results()?;
                let place = u32::try_from(place).ok().and_then(Place::from_number);
                let place = place.filter(|_| free <= pages);
                let place = place.ok_or(Failure::Malformed)?;
                Ok(Self::SpaceAt { pages, free, place })
            }
        }
    }
}
