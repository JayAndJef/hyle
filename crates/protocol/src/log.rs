//! Protocol 4: writes text to the serial port, and reads old lines. The log server serves it.
//!
//! `docs/spec/log-server.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

pub use crate::text::Text;

use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::memory::PAGE_SIZE;
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(4).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(2).unwrap();

/// The number of [`Request::Write`].
pub const WRITE: u16 = 16;

/// The number of [`Request::Read`].
pub const READ: u16 = 17;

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

/// How many bytes of finished lines the server keeps.
pub const KEPT: usize = 65_536;

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = 1;

/// The most programs that can have a buffer at the same time.
pub const MAX_BUFFERS: usize = 8;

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
    /// Asks for the buffer of the caller.
    Buffer,
    /// Adds text to the line of this program.
    Write {
        /// The text.
        text: Text,
    },
    /// Copies old lines into the buffer.
    Read {
        /// The place of the first byte, counted since the server has started. The answer is
        /// [`Error::InvalidArgument`] if it is after the end, which only the server knows.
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
    /// The server has the text. If a line has ended, it is on the serial port.
    Write,
    /// The lines are at the start of the buffer.
    ///
    /// Decoding refuses what the page rules out: a place before the one in the request, more
    /// bytes than the buffer holds or than there are, and no bytes before the end of the text.
    /// So a client that goes on behind the last byte always comes to an end.
    Read {
        /// The place of the first byte. It is later than in the request if that one is not kept
        /// any more.
        start: u64,
        /// How many bytes there are.
        length: u64,
        /// The end of the text.
        end: u64,
    },
}

/// Reads the answer to [`Request::Read`] with this place.
fn decode_read(place: u64, message: &Message) -> Result<Answer, Failure> {
    let [start, length, end] = message.results()?;
    let behind = start.checked_add(length).ok_or(Failure::Malformed)?;
    let is_possible = start >= place
        && length <= BUFFER_PAGES.saturating_mul(PAGE_SIZE)
        && behind <= end
        && (length > 0 || start == end);
    if is_possible {
        Ok(Answer::Read { start, length, end })
    } else {
        Err(Failure::Malformed)
    }
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        match self {
            Self::Describe => Message::request(NUMBER, DESCRIBE, [0; 4]),
            Self::Buffer => Message::request(NUMBER, BUFFER, [0; 4]),
            Self::Write { text } => Message::request(NUMBER, WRITE, text.words()),
            Self::Read { place } => Message::request(NUMBER, READ, [*place, 0, 0, 0]),
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Ok(Self::Describe)
            }
            BUFFER => {
                let [] = message.arguments()?;
                Ok(Self::Buffer)
            }
            WRITE => {
                let text = Text::from_words(message.arguments()?)
                    .ok_or(Error::InvalidArgument(Argument::Word1))?;
                Ok(Self::Write { text })
            }
            READ => {
                let [place] = message.arguments()?;
                Ok(Self::Read { place })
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
            Self::Buffer(buffer) => buffer.encode(),
            Self::Write => Message::success([0; 4]),
            Self::Read { start, length, end } => Message::success([*start, *length, *end, 0]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Write { .. } => {
                let [] = message.results()?;
                Ok(Self::Write)
            }
            Request::Read { place } => decode_read(*place, message),
        }
    }
}
