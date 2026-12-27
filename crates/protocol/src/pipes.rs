//! Protocol 14: makes pipes. The server `pipes` serves it, next to protocol 5, which does the
//! rest.
//!
//! `docs/spec/pipes.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Error, Failure, own_error};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(14).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(1).unwrap();

/// The name of the service.
pub const SERVICE: &str = "pipes";

/// The number of [`Request::Make`].
pub const MAKE: u16 = 16;

/// Nobody can ever read what is written. The answer to
/// [`streams::Request::Write`](crate::streams::Request::Write).
pub const NO_READER: Error = own_error(100);

/// The memory of the server is used up.
pub const FULL: Error = own_error(101);

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = 16;

/// How many programs the server can serve at once.
pub const MAX_CLIENTS: usize = 256;

/// How many bytes a pipe holds.
pub const PIPE_SIZE: usize = 65_536;

/// The most pipes at the same time.
pub const MAX_PIPES: usize = 128;

/// The most programs that can wait in `read` and `write` together.
pub const MAX_WAITING: usize = 30;

/// The code with which a program ends when nobody can read what it prints.
pub const NO_READER_CODE: u64 = 141;

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use protocol::TypedRequest;
/// use protocol::pipes::Request;
///
/// let message = Request::Make.encode();
/// assert_eq!((message.label, message.words), (0xe_0010, [0; 4]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer of the caller.
    Buffer,
    /// Makes a pipe.
    Make,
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
    /// A new pipe, of which the caller is the only user.
    Make {
        /// The number of the stream for reading.
        reading: u64,
        /// The number of the stream for writing.
        writing: u64,
    },
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let operation = match self {
            Self::Describe => DESCRIBE,
            Self::Buffer => BUFFER,
            Self::Make => MAKE,
        };
        Message::request(NUMBER, operation, [0; 4])
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let request = match message.operation(NUMBER)? {
            DESCRIBE => Self::Describe,
            BUFFER => Self::Buffer,
            MAKE => Self::Make,
            _ => return Err(Error::UnknownOperation),
        };
        let [] = message.arguments()?;
        Ok(request)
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
            Self::Make { reading, writing } => Message::success([reading, writing, 0, 0]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Make => {
                let [reading, writing] = message.results()?;
                Ok(Self::Make { reading, writing })
            }
        }
    }
}
