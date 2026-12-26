//! Protocol 16: the files on a USB stick, for the file server. It begins a job, hears a signal
//! when that is finished, and fetches the result.
//!
//! `docs/spec/stick.md` specifies it. The buffer has a path at its start, a second path or a name
//! from [`SECOND`] on, and data from [`DATA`] on.

use core::num::{NonZeroU16, NonZeroU64};

use abi::SlotName;

use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::files::{EntryKind, How};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(16).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::MIN;

/// The name of the service.
pub const SERVICE: &str = "stick";

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 16;

/// The number of [`Request::State`].
pub const STATE: u16 = 17;

/// The number of [`Request::Result`].
pub const RESULT: u16 = 18;

/// The number of [`Request::LookUp`].
pub const LOOK_UP: u16 = 32;

/// The number of [`Request::List`].
pub const LIST: u16 = 33;

/// The number of [`Request::MakeFolder`].
pub const MAKE_FOLDER: u16 = 34;

/// The number of [`Request::Remove`].
pub const REMOVE: u16 = 35;

/// The number of [`Request::Rename`].
pub const RENAME: u16 = 36;

/// The number of [`Request::Read`].
pub const READ: u16 = 37;

/// The number of [`Request::Write`].
pub const WRITE: u16 = 38;

/// The number of [`Request::Open`].
pub const OPEN: u16 = 39;

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = 18;

/// Where a second path or a name begins in the buffer.
pub const SECOND: usize = 4_096;

/// Where data and the entries of a folder begin in the buffer.
pub const DATA: usize = 8_192;

/// The most bytes in a path.
pub const MAX_PATH: u64 = 4_096;

/// The most bytes that one job reads or writes.
pub const MAX_BYTES: u64 = 65_536;

/// The position in [`Request::Write`] that means the end of the file.
pub const END: u64 = u64::MAX;

/// Everything that a client can ask. Those with the field `stick` are the jobs.
///
/// Every `stick` is the number from [`Answer::State`], and every `path` the length of a path in
/// the buffer. Decoding does not check lengths and numbers of bytes, because a missing buffer
/// counts before them. So the server has to do that.
///
/// # Examples
/// ```
/// use protocol::TypedRequest;
/// use protocol::stick::Request;
///
/// // Step 5 of the example in the specification.
/// let write = Request::Write { stick: 1, path: 5, position: 0, bytes: 5 };
/// let message = write.encode();
/// assert_eq!((message.label, message.words), (0x10_0026, [1, 5, 0, 5]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer of the caller.
    Buffer,
    /// Asks for a signal when a job is finished.
    Listen {
        /// The slot of a capability for a Notification with the Write right.
        notification: SlotName,
    },
    /// Asks whether there is a stick.
    State,
    /// Fetches the result of the job.
    Result,
    /// Begins to look for what is at a path.
    LookUp {
        /// The number of the stick.
        stick: u64,
        /// The length of the path.
        path: u64,
    },
    /// Begins to list a folder.
    List {
        /// The number of the stick.
        stick: u64,
        /// The length of the path.
        path: u64,
        /// The length of the name behind which the list begins, or 0. It is at [`SECOND`].
        after: u64,
    },
    /// Begins to make a folder.
    MakeFolder {
        /// The number of the stick.
        stick: u64,
        /// The length of the path.
        path: u64,
    },
    /// Begins to remove a file or an empty folder.
    Remove {
        /// The number of the stick.
        stick: u64,
        /// The length of the path.
        path: u64,
        /// Which of the two it must be.
        kind: EntryKind,
    },
    /// Begins to give a file or folder another path.
    Rename {
        /// The number of the stick.
        stick: u64,
        /// The length of the old path.
        path: u64,
        /// The length of the new path. It is at [`SECOND`].
        new: u64,
    },
    /// Begins to read from a file.
    Read {
        /// The number of the stick.
        stick: u64,
        /// The length of the path.
        path: u64,
        /// Where to begin in the file.
        position: u64,
        /// How many bytes at most, from 1 to [`MAX_BYTES`].
        bytes: u64,
    },
    /// Begins to write to a file. The bytes are at [`DATA`].
    Write {
        /// The number of the stick.
        stick: u64,
        /// The length of the path.
        path: u64,
        /// Where to begin in the file, or [`END`].
        position: u64,
        /// How many bytes, from 1 to [`MAX_BYTES`].
        bytes: u64,
    },
    /// Begins to look for a file, and makes it or makes it empty if `how` says so.
    Open {
        /// The number of the stick.
        stick: u64,
        /// The length of the path.
        path: u64,
        /// What for.
        how: How,
    },
}

/// The three values in the answer to [`Request::Result`]. What they mean depends on the job.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Outcome {
    /// The first value, in word 2.
    pub first: u64,
    /// The second value, in word 3.
    pub second: u64,
    /// The third value, in word 4.
    pub third: u64,
}

/// What the server answers on success, with one variant for each [`Request`].
///
/// # Examples
/// ```
/// use protocol::stick::{Answer, Outcome, Request};
/// use protocol::{Message, TypedAnswer};
///
/// // Steps 6 and 8 of the example in the specification.
/// let early = Message::success([0; 4]);
/// assert_eq!(Answer::decode(&Request::Result, &early), Ok(Answer::Result(None)));
///
/// let finished = Message::success([1, 5, 5, 0]);
/// let outcome = Outcome { first: 5, second: 5, third: 0 };
/// assert_eq!(Answer::decode(&Request::Result, &finished), Ok(Answer::Result(Some(outcome))));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
    /// The buffer of the caller.
    Buffer(Buffer),
    /// The caller hears when a job is finished.
    Listen,
    /// Whether there is a stick.
    State {
        /// The number of the stick, or 0 if there is none.
        stick: u64,
        /// Whether it can be written. Without a stick, this is `false`.
        is_writable: bool,
    },
    /// The result of the job, or `None` as long as it is not finished.
    Result(Option<Outcome>),
    /// The job has begun. This says nothing about its success.
    LookUp,
    /// The same.
    List,
    /// The same.
    MakeFolder,
    /// The same.
    Remove,
    /// The same.
    Rename,
    /// The same.
    Read,
    /// The same.
    Write,
    /// The same.
    Open,
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Listen { notification } => {
                return Message::request(NUMBER, LISTEN, [0; 4]).with_capability(notification);
            }
            Self::State => (STATE, [0; 4]),
            Self::Result => (RESULT, [0; 4]),
            Self::LookUp { stick, path } => (LOOK_UP, [stick, path, 0, 0]),
            Self::List { stick, path, after } => (LIST, [stick, path, after, 0]),
            Self::MakeFolder { stick, path } => (MAKE_FOLDER, [stick, path, 0, 0]),
            Self::Remove { stick, path, kind } => (REMOVE, [stick, path, kind.number(), 0]),
            Self::Rename { stick, path, new } => (RENAME, [stick, path, new, 0]),
            Self::Read {
                stick,
                path,
                position,
                bytes,
            } => (READ, [stick, path, position, bytes]),
            Self::Write {
                stick,
                path,
                position,
                bytes,
            } => (WRITE, [stick, path, position, bytes]),
            Self::Open { stick, path, how } => (OPEN, [stick, path, how.number(), 0]),
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let none = |request| message.arguments().map(|[]| request);
        let wrong = Error::InvalidArgument;
        match message.operation(NUMBER)? {
            DESCRIBE => none(Self::Describe),
            BUFFER => none(Self::Buffer),
            LISTEN => {
                let [] = message.arguments()?;
                let notification = message.capability;
                let notification = notification.ok_or(wrong(Argument::Capability))?;
                Ok(Self::Listen { notification })
            }
            STATE => none(Self::State),
            RESULT => none(Self::Result),
            LOOK_UP => {
                let [stick, path] = message.arguments()?;
                Ok(Self::LookUp { stick, path })
            }
            LIST => {
                let [stick, path, after] = message.arguments()?;
                Ok(Self::List { stick, path, after })
            }
            MAKE_FOLDER => {
                let [stick, path] = message.arguments()?;
                Ok(Self::MakeFolder { stick, path })
            }
            REMOVE => {
                let [stick, path, kind] = message.arguments()?;
                let kind = EntryKind::from_number(kind).ok_or(wrong(Argument::Word3))?;
                Ok(Self::Remove { stick, path, kind })
            }
            RENAME => {
                let [stick, path, new] = message.arguments()?;
                Ok(Self::Rename { stick, path, new })
            }
            READ => {
                let [stick, path, position, bytes] = message.arguments()?;
                Ok(Self::Read {
                    stick,
                    path,
                    position,
                    bytes,
                })
            }
            WRITE => {
                let [stick, path, position, bytes] = message.arguments()?;
                Ok(Self::Write {
                    stick,
                    path,
                    position,
                    bytes,
                })
            }
            OPEN => {
                let [stick, path, how] = message.arguments()?;
                let how = How::from_number(how).ok_or(wrong(Argument::Word3))?;
                Ok(Self::Open { stick, path, how })
            }
            _ => Err(Error::UnknownOperation),
        }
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
            Self::State { stick, is_writable } => [stick, u64::from(is_writable), 0, 0],
            Self::Result(Some(outcome)) => [1, outcome.first, outcome.second, outcome.third],
            Self::Listen
            | Self::Result(None)
            | Self::LookUp
            | Self::List
            | Self::MakeFolder
            | Self::Remove
            | Self::Rename
            | Self::Read
            | Self::Write
            | Self::Open => [0; 4],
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
            Request::Listen { .. } => done(Self::Listen),
            Request::State => match message.results()? {
                [stick, 0] => Ok(Self::State {
                    stick,
                    is_writable: false,
                }),
                [stick, 1] if stick != 0 => Ok(Self::State {
                    stick,
                    is_writable: true,
                }),
                _ => Err(Failure::Malformed),
            },
            Request::Result => match message.results()? {
                [0, 0, 0, 0] => Ok(Self::Result(None)),
                [1, first, second, third] => Ok(Self::Result(Some(Outcome {
                    first,
                    second,
                    third,
                }))),
                _ => Err(Failure::Malformed),
            },
            Request::LookUp { .. } => done(Self::LookUp),
            Request::List { .. } => done(Self::List),
            Request::MakeFolder { .. } => done(Self::MakeFolder),
            Request::Remove { .. } => done(Self::Remove),
            Request::Rename { .. } => done(Self::Rename),
            Request::Read { .. } => done(Self::Read),
            Request::Write { .. } => done(Self::Write),
            Request::Open { .. } => done(Self::Open),
        }
    }
}
