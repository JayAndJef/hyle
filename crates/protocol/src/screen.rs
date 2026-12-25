//! Protocol 8: characters on the screen, and keys for the visible terminal. The screen server
//! serves it.
//!
//! `docs/spec/screen.md` specifies it.

mod cell;

use core::num::{NonZeroU16, NonZeroU64};

use abi::SlotName;

pub use cell::Cell;

use crate::badge::ProgramNumber;
use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::keyboard::Key;
use crate::message::{Message, TypedAnswer, TypedRequest};
use crate::terminal::{Size, TerminalNumber};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(8).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(1).unwrap();

/// The name of the service.
pub const SERVICE: &str = "screen";

/// The number of [`Request::Give`].
pub const GIVE: u16 = 16;

/// The number of [`Request::Size`].
pub const SIZE: u16 = 17;

/// The number of [`Request::Draw`].
pub const DRAW: u16 = 18;

/// The number of [`Request::Cursor`].
pub const CURSOR: u16 = 19;

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 20;

/// The number of [`Request::NextKey`].
pub const NEXT_KEY: u16 = 21;

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = 16;

/// The most cells in one request, which fill the buffer.
pub const MAX_CELLS: u64 = 8_192;

/// How many keys the server keeps for each terminal.
pub const MAX_KEYS: usize = 64;

/// Everything that a client can ask.
///
/// Decoding does not check a row, a column or a number of cells. Only the server knows the
/// size of the grid.
///
/// # Examples
/// ```
/// use protocol::screen::Request;
/// use protocol::{Argument, Error, TypedRequest};
///
/// let mut message = Request::Cursor { row: 3, column: 5, is_visible: true }.encode();
/// assert_eq!((message.label, message.words), (0x8_0013, [3, 5, 1, 0]));
///
/// message.words[2] = 2;
/// assert_eq!(
///     Request::decode(&message),
///     Err(Error::InvalidArgument(Argument::Word3)),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer of the caller.
    Buffer,
    /// Says which program draws a terminal.
    Give {
        /// The terminal.
        terminal: TerminalNumber,
        /// The program.
        program: ProgramNumber,
    },
    /// Asks how many characters fit on the screen.
    Size,
    /// Changes cells. They are at the start of the buffer.
    Draw {
        /// The row of the first one.
        row: u64,
        /// Its column.
        column: u64,
        /// How many there are.
        count: u64,
    },
    /// Places the cursor.
    Cursor {
        /// Its row.
        row: u64,
        /// Its column.
        column: u64,
        /// Whether anybody sees it.
        is_visible: bool,
    },
    /// Says where the caller hears of keys.
    Listen {
        /// The slot of a capability for a Notification with the Write right.
        notification: SlotName,
    },
    /// Asks for the next key.
    NextKey,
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
    /// The program draws the terminal from now on.
    Give,
    /// How many characters fit on the screen.
    Size(Size),
    /// The cells have changed.
    Draw,
    /// The cursor has its new place.
    Cursor,
    /// The caller hears of keys from now on.
    Listen,
    /// The key that was pressed first.
    NextKey {
        /// The key, or `None` if there is no other.
        key: Option<Key>,
    },
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Give { terminal, program } => (GIVE, [terminal.get(), program.get(), 0, 0]),
            Self::Size => (SIZE, [0; 4]),
            Self::Draw { row, column, count } => (DRAW, [row, column, count, 0]),
            Self::Cursor {
                row,
                column,
                is_visible,
            } => (CURSOR, [row, column, u64::from(is_visible), 0]),
            Self::Listen { notification } => {
                return Message::request(NUMBER, LISTEN, [0; 4]).with_capability(notification);
            }
            Self::NextKey => (NEXT_KEY, [0; 4]),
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
            GIVE => {
                let [terminal, program] = message.arguments()?;
                Self::Give {
                    terminal: TerminalNumber::new(terminal).ok_or(wrong(Argument::Word1))?,
                    program: ProgramNumber::new(program).ok_or(wrong(Argument::Word2))?,
                }
            }
            SIZE => {
                let [] = message.arguments()?;
                Self::Size
            }
            DRAW => {
                let [row, column, count] = message.arguments()?;
                Self::Draw { row, column, count }
            }
            CURSOR => {
                let [row, column, is_visible] = message.arguments()?;
                let is_visible = match is_visible {
                    0 => false,
                    1 => true,
                    _ => return Err(wrong(Argument::Word3)),
                };
                Self::Cursor {
                    row,
                    column,
                    is_visible,
                }
            }
            LISTEN => {
                let [] = message.arguments()?;
                let notification = message.capability.ok_or(wrong(Argument::Capability))?;
                Self::Listen { notification }
            }
            NEXT_KEY => {
                let [] = message.arguments()?;
                Self::NextKey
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
            Self::Size(Size { columns, rows }) => [columns, rows, 0, 0],
            Self::NextKey { key } => [Key::encode(key), 0, 0, 0],
            Self::Give | Self::Draw | Self::Cursor | Self::Listen => [0; 4],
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
            Request::Give { .. } => done(Self::Give),
            Request::Size => {
                let [columns, rows] = message.results()?;
                let size = Size::new(columns, rows).ok_or(Failure::Malformed)?;
                Ok(Self::Size(size))
            }
            Request::Draw { .. } => done(Self::Draw),
            Request::Cursor { .. } => done(Self::Cursor),
            Request::Listen { .. } => done(Self::Listen),
            Request::NextKey => {
                let [key] = message.results()?;
                let key = Key::decode(key).ok_or(Failure::Malformed)?;
                Ok(Self::NextKey { key })
            }
        }
    }
}
