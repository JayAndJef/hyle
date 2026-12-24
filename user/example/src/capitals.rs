//! The second protocol of the example server, which turns small letters into capitals.
//!
//! It exists to show how a protocol uses the buffer. A real protocol has a page in
//! `docs/spec`, a number of its own, and its module in the crate `protocol`. This one has
//! none of that, and uses the highest number there is.
//!
//! | Number | Operation | Request | Answer |
//! |---|---|---|---|
//! | 0 | `describe` | | The protocol and its version |
//! | 1 | `buffer` | | The number of the buffer, and its size in Pages |
//! | 16 | `convert` | Word 1: how many bytes, from the start of the buffer | Word 1: how many of them have changed |
//!
//! Errors of `convert`, in order: the client has not asked for the buffer yet: `NotAllowed`.
//! The buffer has fewer bytes: `InvalidArgument` with 1 in word 1.

use core::num::{NonZeroU16, NonZeroU64};

use protocol::common::{BUFFER, Buffer, DESCRIBE, Description, FIRST_OWN};
use protocol::memory::Pages;
use protocol::{Error, Failure, Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::MAX;

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(1).unwrap();

/// The number of [`Request::Convert`].
pub const CONVERT: u16 = FIRST_OWN;

/// The size of the buffer, which is 64 KiB.
pub const PAGES: Pages = Pages::new(16).unwrap();

/// Everything that a client can ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer.
    Buffer,
    /// Turns the small letters from `a` to `z` in the buffer into capitals.
    Convert {
        /// How many bytes to look at, from the start of the buffer.
        length: u64,
    },
}

/// What the server answers on success, with one variant for each [`Request`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version.
        version: NonZeroU64,
    },
    /// The client can map the buffer.
    Buffer(Buffer),
    /// The buffer has only capitals now.
    Convert {
        /// How many letters were small before.
        changed: u64,
    },
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, word) = match *self {
            Self::Describe => (DESCRIBE, 0),
            Self::Buffer => (BUFFER, 0),
            Self::Convert { length } => (CONVERT, length),
        };
        Message::request(NUMBER, operation, [word, 0, 0, 0])
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match message.operation(NUMBER)? {
            DESCRIBE => message.arguments().map(|[]| Self::Describe),
            BUFFER => message.arguments().map(|[]| Self::Buffer),
            CONVERT => message.arguments().map(|[length]| Self::Convert { length }),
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
            Self::Convert { changed } => Message::success([changed, 0, 0, 0]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match *request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Convert { length } => {
                let [changed] = message.results()?;
                // A client trusts nothing in an answer.
                if changed > length {
                    return Err(Failure::Malformed);
                }
                Ok(Self::Convert { changed })
            }
        }
    }
}
