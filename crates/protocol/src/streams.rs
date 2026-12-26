//! Protocol 5: reads and writes bytes in pieces. The file server, the terminals, the pipes and
//! the network serve it, next to a protocol of their own.
//!
//! `docs/spec/streams.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

use crate::badge::ProgramNumber;
use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(5).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(2).unwrap();

/// The number of [`Request::Read`].
pub const READ: u16 = 16;

/// The number of [`Request::Write`].
pub const WRITE: u16 = 17;

/// The number of [`Request::Close`].
pub const CLOSE: u16 = 18;

/// The number of [`Request::Admit`].
pub const ADMIT: u16 = 19;

/// The number of [`Request::TakeBack`].
pub const TAKE_BACK: u16 = 20;

/// The number of [`Request::Kind`].
pub const KIND: u16 = 21;

/// How many Pages the buffer has at least.
pub const BUFFER_PAGES: u64 = 16;

/// The most streams of one server that a program can use.
pub const MAX_STREAMS: usize = 32;

/// The most admissions of one program that can wait at one server.
pub const MAX_ADMISSIONS: usize = 64;

/// Everything that a client can ask.
///
/// Decoding does not check a number of bytes, because a missing buffer counts before it. So
/// the server has to do that.
///
/// # Examples
/// ```
/// use protocol::streams::Request;
/// use protocol::{Argument, Error, ProgramNumber, TypedRequest};
///
/// let program = ProgramNumber::new(31).unwrap();
/// let mut message = Request::Admit { stream: 5, program }.encode();
/// assert_eq!((message.label, message.words), (0x5_0013, [5, 31, 0, 0]));
///
/// message.words[1] = 0;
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
    /// Asks for the next bytes. Can wait.
    Read {
        /// The number of the stream.
        stream: u64,
        /// How many bytes at most.
        most: u64,
    },
    /// Adds the bytes at the start of the buffer. Can wait.
    Write {
        /// The number of the stream.
        stream: u64,
        /// How many bytes.
        count: u64,
    },
    /// Gives up a stream.
    Close {
        /// Its number.
        stream: u64,
    },
    /// Lets another program use a stream.
    Admit {
        /// The number of the stream.
        stream: u64,
        /// The program. The server has to refuse the caller itself.
        program: ProgramNumber,
    },
    /// Ends all admissions of the caller that this program has not used yet.
    TakeBack {
        /// The program. Any number will do.
        program: u64,
    },
    /// Asks what is behind a stream.
    Kind {
        /// Its number.
        stream: u64,
    },
}

/// What is behind a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A file, with the number that `look_up` returns for it.
    File(NonZeroU64),
    /// A terminal.
    Terminal,
    /// A pipe.
    Pipe,
    /// A connection to another computer.
    Connection,
    /// Something that this version does not know.
    Other {
        /// Its number, from 5 on.
        kind: u64,
        /// What the server says about it.
        detail: u64,
    },
}

impl Kind {
    /// Returns the numbers for words 1 and 3.
    const fn words(self) -> (u64, u64) {
        match self {
            Self::File(number) => (1, number.get()),
            Self::Terminal => (2, 0),
            Self::Pipe => (3, 0),
            Self::Connection => (4, 0),
            Self::Other { kind, detail } => (kind, detail),
        }
    }

    /// Undoes [`Kind::words`].
    fn from_words(kind: u64, detail: u64) -> Option<Self> {
        match (kind, detail) {
            (0, _) => None,
            (1, number) => NonZeroU64::new(number).map(Self::File),
            (2, 0) => Some(Self::Terminal),
            (3, 0) => Some(Self::Pipe),
            (4, 0) => Some(Self::Connection),
            (2..=4, _) => None,
            _ => Some(Self::Other { kind, detail }),
        }
    }
}

/// What a stream is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Only reading.
    Read,
    /// Only writing.
    Write,
    /// Both.
    Both,
}

impl Direction {
    /// Returns the number that goes into a message.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::Read => 1,
            Self::Write => 2,
            Self::Both => 3,
        }
    }

    /// Undoes [`Direction::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        Some(match number {
            1 => Self::Read,
            2 => Self::Write,
            3 => Self::Both,
            _ => return None,
        })
    }

    /// Reports whether a program can read from the stream.
    #[must_use]
    pub const fn can_read(self) -> bool {
        matches!(self, Self::Read | Self::Both)
    }

    /// Reports whether a program can write to the stream.
    #[must_use]
    pub const fn can_write(self) -> bool {
        matches!(self, Self::Write | Self::Both)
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
    /// The bytes are at the start of the buffer.
    Read {
        /// How many there are. 0 means the end.
        count: u64,
    },
    /// The server has taken bytes.
    Write {
        /// How many, at least 1.
        count: u64,
    },
    /// The caller cannot use the stream any more.
    Close,
    /// The program can use the stream from its next request on.
    Admit,
    /// No admission is left.
    TakeBack,
    /// What the stream is.
    Kind {
        /// What is behind it.
        kind: Kind,
        /// What it is for.
        direction: Direction,
    },
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Read { stream, most } => (READ, [stream, most, 0, 0]),
            Self::Write { stream, count } => (WRITE, [stream, count, 0, 0]),
            Self::Close { stream } => (CLOSE, [stream, 0, 0, 0]),
            Self::Admit { stream, program } => (ADMIT, [stream, program.get(), 0, 0]),
            Self::TakeBack { program } => (TAKE_BACK, [program, 0, 0, 0]),
            Self::Kind { stream } => (KIND, [stream, 0, 0, 0]),
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        Ok(match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Self::Describe
            }
            BUFFER => {
                let [] = message.arguments()?;
                Self::Buffer
            }
            READ => {
                let [stream, most] = message.arguments()?;
                Self::Read { stream, most }
            }
            WRITE => {
                let [stream, count] = message.arguments()?;
                Self::Write { stream, count }
            }
            CLOSE => {
                let [stream] = message.arguments()?;
                Self::Close { stream }
            }
            ADMIT => {
                let [stream, program] = message.arguments()?;
                let program =
                    ProgramNumber::new(program).ok_or(Error::InvalidArgument(Argument::Word2))?;
                Self::Admit { stream, program }
            }
            TAKE_BACK => {
                let [program] = message.arguments()?;
                Self::TakeBack { program }
            }
            KIND => {
                let [stream] = message.arguments()?;
                Self::Kind { stream }
            }
            _ => return Err(Error::UnknownOperation),
        })
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match *self {
            Self::Describe { version } => Description {
                protocol: NUMBER,
                version,
            }
            .encode(),
            Self::Buffer(buffer) => buffer.encode(),
            Self::Read { count } | Self::Write { count } => Message::success([count, 0, 0, 0]),
            Self::Close | Self::Admit | Self::TakeBack => Message::success([0; 4]),
            Self::Kind { kind, direction } => {
                let (kind, detail) = kind.words();
                Message::success([kind, direction.number(), detail, 0])
            }
        }
    }

    /// An answer with more bytes than the client has asked for is [`Failure::Malformed`], and
    /// so is one to [`Request::Write`] with none.
    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        let done = |answer| message.results().map(|[]| answer);
        match *request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Read { most, .. } => {
                let [count] = message.results()?;
                let is_right = count <= most;
                is_right
                    .then_some(Self::Read { count })
                    .ok_or(Failure::Malformed)
            }
            Request::Write { count: most, .. } => {
                let [count] = message.results()?;
                let is_right = (1..=most).contains(&count);
                is_right
                    .then_some(Self::Write { count })
                    .ok_or(Failure::Malformed)
            }
            Request::Close { .. } => done(Self::Close),
            Request::Admit { .. } => done(Self::Admit),
            Request::TakeBack { .. } => done(Self::TakeBack),
            Request::Kind { .. } => {
                let [kind, direction, detail] = message.results()?;
                let kind = Kind::from_words(kind, detail).ok_or(Failure::Malformed)?;
                let direction = Direction::from_number(direction).ok_or(Failure::Malformed)?;
                Ok(Self::Kind { kind, direction })
            }
        }
    }
}
