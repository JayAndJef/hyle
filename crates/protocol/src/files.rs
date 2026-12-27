//! Protocol 6: files and folders. The file server serves it, together with
//! [streams](crate::streams).
//!
//! `docs/spec/files.md` specifies it.

mod entry;
mod how;
mod path;

use core::num::{NonZeroU16, NonZeroU64};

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
pub const VERSION: NonZeroU64 = NonZeroU64::new(2).unwrap();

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

/// How many Pages the buffer has at least.
pub const BUFFER_PAGES: u64 = 16;

/// How many Pages it has if fewer than [`LARGE_BUFFERS`] programs have such a large one.
pub const LARGE_BUFFER_PAGES: u64 = 64;

/// How many programs can have a large buffer at the same time.
pub const LARGE_BUFFERS: usize = 16;

/// The first position that is too high for every file.
pub const POSITION_END: u64 = 1 << 48;

/// The most zeros that one write can put between the end of a file and its position.
pub const MAX_GAP: u64 = 1 << 20;

/// How many Pages the server has for files if nobody says otherwise.
pub const DEFAULT_LIMIT: u64 = 4_096;

/// How many programs the server can serve at once.
pub const MAX_CLIENTS: usize = 128;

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
/// let mut message = Request::Open { path: 10, how }.encode();
/// assert_eq!((message.label, message.words), (0x6_0010, [10, 10, 0, 0]));
///
/// // Making a file only to read it.
/// message.words[1] = 9;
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
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Open { path, how } => (OPEN, [path, how.number(), 0, 0]),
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
                let how = How::from_number(how).ok_or(wrong(Argument::Word2))?;
                Self::Open { path, how }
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
            Self::MakeFolder | Self::Remove | Self::Rename | Self::AdmitTo | Self::SetFolder => {
                [0; 4]
            }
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
                let [bytes, more] = message.results()?;
                let more = match more {
                    0 => false,
                    1 => true,
                    _ => return Err(Failure::Malformed),
                };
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
        }
    }
}
