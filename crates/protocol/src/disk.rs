//! Protocol 13: reads and writes the blocks of a disk. The servers `disk` and `nvme` serve it.
//!
//! `docs/spec/disk.md` specifies it. The buffer has [`PLACES`] places with [`MAX_BLOCKS`] blocks
//! each. A client begins a request at one of them, and finishes it later.

use core::num::{NonZeroU16, NonZeroU64};

use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Error, Failure, own_error};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(13).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(2).unwrap();

/// The name of the service.
pub const SERVICE: &str = "disk";

/// The number of [`Request::Size`].
pub const SIZE: u16 = 16;

/// The number of [`Request::Flush`]. In version 1, 17 and 18 read and wrote blocks at once.
pub const FLUSH: u16 = 19;

/// The number of [`Request::BeginRead`].
pub const BEGIN_READ: u16 = 20;

/// The number of [`Request::BeginWrite`].
pub const BEGIN_WRITE: u16 = 21;

/// The number of [`Request::Finish`].
pub const FINISH: u16 = 22;

/// The disk reports an error, or does not answer.
pub const DISK_FAILED: Error = own_error(100);

/// The disk cannot be written.
pub const READ_ONLY: Error = own_error(101);

/// How many bytes a block has.
pub const BLOCK_SIZE: u64 = 4_096;

/// The most blocks in one request, and how many Pages a place in the buffer has.
pub const MAX_BLOCKS: u64 = 16;

/// How many places the buffer has, and so how many requests can be in progress at once. Place `p`
/// begins at the byte `p * MAX_BLOCKS * BLOCK_SIZE`.
pub const PLACES: u64 = 8;

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = PLACES * MAX_BLOCKS;

/// Everything that a client can ask.
///
/// Decoding does not check blocks and places, because a missing buffer counts before them. So the
/// server has to do that.
///
/// # Examples
/// ```
/// use protocol::TypedRequest;
/// use protocol::disk::Request;
///
/// let request = Request::BeginWrite { first: 9_000, count: 16, place: 1 };
/// let message = request.encode();
/// assert_eq!((message.label, message.words), (0xd_0015, [9_000, 16, 1, 0]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer of the caller.
    Buffer,
    /// Asks how large the disk is.
    Size,
    /// Waits until everything written is stored.
    Flush,
    /// Begins to read blocks. They are in the buffer after [`Request::Finish`].
    BeginRead {
        /// The number of the first one.
        first: u64,
        /// How many, up to [`MAX_BLOCKS`].
        count: u64,
        /// The place in the buffer, below [`PLACES`].
        place: u64,
    },
    /// Begins to write blocks. The server has copied them out of the buffer when it answers.
    BeginWrite {
        /// The number of the first one.
        first: u64,
        /// How many, up to [`MAX_BLOCKS`].
        count: u64,
        /// The place in the buffer, below [`PLACES`].
        place: u64,
    },
    /// Waits until the request at this place has ended, and frees the place.
    Finish {
        /// The place in the buffer, below [`PLACES`].
        place: u64,
    },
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
    /// Everything is stored.
    Flush,
    /// The request has begun. This says nothing about its success.
    BeginRead,
    /// The same.
    BeginWrite,
    /// The request has succeeded. After a read, its blocks are in the buffer.
    Finish,
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Size => (SIZE, [0; 4]),
            Self::Flush => (FLUSH, [0; 4]),
            Self::BeginRead {
                first,
                count,
                place,
            } => (BEGIN_READ, [first, count, place, 0]),
            Self::BeginWrite {
                first,
                count,
                place,
            } => (BEGIN_WRITE, [first, count, place, 0]),
            Self::Finish { place } => (FINISH, [place, 0, 0, 0]),
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let none = |request| message.arguments().map(|[]| request);
        match message.operation(NUMBER)? {
            DESCRIBE => none(Self::Describe),
            BUFFER => none(Self::Buffer),
            SIZE => none(Self::Size),
            FLUSH => none(Self::Flush),
            BEGIN_READ => message
                .arguments()
                .map(|[first, count, place]| Self::BeginRead {
                    first,
                    count,
                    place,
                }),
            BEGIN_WRITE => message
                .arguments()
                .map(|[first, count, place]| Self::BeginWrite {
                    first,
                    count,
                    place,
                }),
            FINISH => message.arguments().map(|[place]| Self::Finish { place }),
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
            Self::Flush | Self::BeginRead | Self::BeginWrite | Self::Finish => {
                Message::success([0; 4])
            }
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
            Request::Flush => done(Self::Flush),
            Request::BeginRead { .. } => done(Self::BeginRead),
            Request::BeginWrite { .. } => done(Self::BeginWrite),
            Request::Finish { .. } => done(Self::Finish),
        }
    }
}
