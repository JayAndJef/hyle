//! Protocol 19: gives out numbers that nobody can guess. The server `random` serves it.
//!
//! `docs/spec/random.md` specifies it. It has no buffer, and no errors of its own.

use core::num::{NonZeroU16, NonZeroU64};

use crate::common::{DESCRIBE, Description};
use crate::error::{Error, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(19).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::MIN;

/// The name of the service.
pub const SERVICE: &str = "random";

/// The number of [`Request::Draw`].
pub const DRAW: u16 = 16;

/// The code with which the server ends if the processor has no good source.
pub const NO_SOURCE_CODE: u64 = 2;

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use protocol::TypedRequest;
/// use protocol::random::Request;
///
/// let message = Request::Draw.encode();
/// assert_eq!((message.label, message.words), (0x13_0010, [0; 4]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for 32 random bytes.
    Draw,
}

/// What the server answers on success, with one variant for each [`Request`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
    /// Numbers that nobody else gets.
    Draw {
        /// 64 random bits in each.
        words: [u64; 4],
    },
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let operation = match self {
            Self::Describe => DESCRIBE,
            Self::Draw => DRAW,
        };
        Message::request(NUMBER, operation, [0; 4])
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let request = match message.operation(NUMBER)? {
            DESCRIBE => Self::Describe,
            DRAW => Self::Draw,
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
            Self::Draw { words } => Message::success(words),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Draw => {
                let words = message.results()?;
                Ok(Self::Draw { words })
            }
        }
    }
}
