//! Protocol 13: reads and writes the blocks of a disk. The server `disk` serves it.
//!
//! `docs/spec/disk.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Error, Failure, own_error};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(13).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(1).unwrap();

/// The name of the service.
pub const SERVICE: &str = "disk";

/// The number of [`Request::Size`].
pub const SIZE: u16 = 16;

/// The number of [`Request::Read`].
pub const READ: u16 = 17;

/// The number of [`Request::Write`].
pub const WRITE: u16 = 18;

/// The number of [`Request::Flush`].
pub const FLUSH: u16 = 19;

/// The disk reports an error, or does not answer.
pub const DISK_FAILED: Error = own_error(100);

/// The disk cannot be written.
pub const READ_ONLY: Error = own_error(101);

/// How many bytes a block has.
pub const BLOCK_SIZE: u64 = 4_096;

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = 16;

/// The most blocks in one request.
pub const MAX_BLOCKS: u64 = 16;

/// Everything that a client can ask.
///
/// Decoding does not check the blocks, because a missing buffer counts before them. So the
/// server has to do that.
///
/// # Examples
/// ```
/// use protocol::TypedRequest;
/// use protocol::disk::Request;
///
/// let message = Request::Write { first: 9_000, count: 1 }.encode();
/// assert_eq!((message.label, message.words), (0xd_0012, [9_000, 1, 0, 0]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer of the caller.
    Buffer,
    /// Asks how large the disk is.
    Size,
    /// Reads blocks into the buffer.
    Read {
        /// The number of the first one.
        first: u64,
        /// How many.
        count: u64,
    },
    /// Writes blocks from the buffer.
    Write {
        /// The number of the first one.
        first: u64,
        /// How many.
        count: u64,
    },
    /// Waits until everything written is stored.
    Flush,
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
    /// How large the disk is.
    Size {
        /// How many blocks it has.
        blocks: u64,
        /// Whether it can be written.
        is_writable: bool,
    },
    /// The blocks are in the buffer.
    Read,
    /// The disk has taken the blocks.
    Write,
    /// Everything is stored.
    Flush,
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Size => (SIZE, [0; 4]),
            Self::Read { first, count } => (READ, [first, count, 0, 0]),
            Self::Write { first, count } => (WRITE, [first, count, 0, 0]),
            Self::Flush => (FLUSH, [0; 4]),
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let none = |request| message.arguments().map(|[]| request);
        match message.operation(NUMBER)? {
            DESCRIBE => none(Self::Describe),
            BUFFER => none(Self::Buffer),
            SIZE => none(Self::Size),
            READ => {
                let [first, count] = message.arguments()?;
                Ok(Self::Read { first, count })
            }
            WRITE => {
                let [first, count] = message.arguments()?;
                Ok(Self::Write { first, count })
            }
            FLUSH => none(Self::Flush),
            _ => Err(Error::UnknownOperation),
        }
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
            Self::Size {
                blocks,
                is_writable,
            } => Message::success([blocks, u64::from(is_writable), 0, 0]),
            Self::Read | Self::Write | Self::Flush => Message::success([0; 4]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        let done = |answer| message.results().map(|[]| answer);
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Size => {
                let [blocks, is_writable] = message.results()?;
                let is_writable = match is_writable {
                    0 => false,
                    1 => true,
                    _ => return Err(Failure::Malformed),
                };
                Ok(Self::Size {
                    blocks,
                    is_writable,
                })
            }
            Request::Read { .. } => done(Self::Read),
            Request::Write { .. } => done(Self::Write),
            Request::Flush => done(Self::Flush),
        }
    }
}
