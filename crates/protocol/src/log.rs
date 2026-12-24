//! Protocol 4: writes text to the serial port. The log server serves it.
//!
//! `docs/spec/log-server.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

pub use crate::text::Text;

use crate::common::{DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(4).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(1).unwrap();

/// The number of [`Request::Write`].
pub const WRITE: u16 = 16;

/// The name of the service.
pub const SERVICE: &str = "log";

/// The first port of the serial port. The server needs [`PORT_COUNT`] from here on.
pub const FIRST_PORT: u64 = 0x3f8;

/// How many ports the serial port has.
pub const PORT_COUNT: u64 = 8;

/// The most characters in one line, without the number of the program.
pub const MAX_LINE: usize = 120;

/// The most programs whose unfinished lines the server keeps.
pub const MAX_UNFINISHED: usize = 64;

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use protocol::log::{Request, Text};
/// use protocol::{Argument, Error, TypedRequest};
///
/// let request = Request::Write { text: Text::new("hello\n").unwrap() };
/// let mut message = request.encode();
/// assert_eq!((message.label, message.words), (0x4_0010, [0x0a6f_6c6c_6568, 0, 0, 0]));
///
/// message.words[0] = 0;
/// assert_eq!(
///     Request::decode(&message),
///     Err(Error::InvalidArgument(Argument::Word1)),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Adds text to the line of this program.
    Write {
        /// The text.
        text: Text,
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
    /// The server has the text. If a line has ended, it is on the serial port.
    Write,
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        match self {
            Self::Describe => Message::request(NUMBER, DESCRIBE, [0; 4]),
            Self::Write { text } => Message::request(NUMBER, WRITE, text.words()),
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Ok(Self::Describe)
            }
            WRITE => {
                let text = Text::from_words(message.arguments()?)
                    .ok_or(Error::InvalidArgument(Argument::Word1))?;
                Ok(Self::Write { text })
            }
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match self {
            Self::Describe { version } => Description {
                protocol: NUMBER,
                version: *version,
            }
            .encode(),
            Self::Write => Message::success([0; 4]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Write { .. } => {
                let [] = message.results()?;
                Ok(Self::Write)
            }
        }
    }
}
