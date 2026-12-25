//! Protocol 7: what a terminal can do besides [streams](crate::streams).
//!
//! `docs/spec/terminal.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

use abi::SlotName;

use crate::badge::ProgramNumber;
use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::keyboard::Key;
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(7).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(1).unwrap();

/// The number of [`Request::Control`].
pub const CONTROL: u16 = 16;

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 17;

/// The number of [`Request::SetKeys`].
pub const SET_KEYS: u16 = 18;

/// The number of [`Request::NextKey`].
pub const NEXT_KEY: u16 = 19;

/// The number of [`Request::NextStop`].
pub const NEXT_STOP: u16 = 20;

/// The number of [`Request::Size`].
pub const SIZE: u16 = 21;

/// The stream for what is typed.
pub const INPUT: u64 = 1;

/// The stream for printing.
pub const OUTPUT: u64 = 2;

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = 16;

/// The most bytes in a line that is typed.
pub const MAX_LINE: usize = 1_024;

/// The most programs that can wait for a line.
pub const MAX_WAITING: usize = 8;

/// How many keys a terminal keeps that nobody has read.
pub const MAX_KEYS: usize = 4_096;

/// How many lines a terminal keeps for scrolling back.
pub const MAX_LINES_BACK: usize = 1_000;

/// How many programs a terminal can serve at once.
pub const MAX_CLIENTS: usize = 64;

/// Which of the four terminals.
///
/// # Examples
/// ```
/// use protocol::terminal::TerminalNumber;
///
/// let number = TerminalNumber::new(4).unwrap();
/// assert_eq!((number.get(), number.index(), number.service()), (4, 3, "terminal/4"));
/// assert_eq!(TerminalNumber::new(0), None);
/// assert_eq!(TerminalNumber::new(5), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TerminalNumber {
    /// Alt+1 shows it, and it is visible at first.
    One,
    /// Alt+2 shows it.
    Two,
    /// Alt+3 shows it.
    Three,
    /// Alt+4 shows it.
    Four,
}

impl TerminalNumber {
    /// All of them, in order.
    pub const ALL: [Self; 4] = [Self::One, Self::Two, Self::Three, Self::Four];

    /// Returns `None` for all numbers but 1 to 4.
    #[must_use]
    pub const fn new(number: u64) -> Option<Self> {
        Some(match number {
            1 => Self::One,
            2 => Self::Two,
            3 => Self::Three,
            4 => Self::Four,
            _ => return None,
        })
    }

    /// Returns the number itself, from 1 on.
    #[must_use]
    pub const fn get(self) -> u64 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Three => 3,
            Self::Four => 4,
        }
    }

    /// Returns the position in a list, from 0 on.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::One => 0,
            Self::Two => 1,
            Self::Three => 2,
            Self::Four => 3,
        }
    }

    /// Returns the name of the service.
    #[must_use]
    pub const fn service(self) -> &'static str {
        match self {
            Self::One => "terminal/1",
            Self::Two => "terminal/2",
            Self::Three => "terminal/3",
            Self::Four => "terminal/4",
        }
    }
}

/// How the terminal reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Way {
    /// By lines, which the person can correct. The normal way.
    #[default]
    Lines,
    /// By keys, all for one program.
    Keys,
}

/// Which keys somebody has pressed to stop the running program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stop {
    /// Ctrl+C.
    CtrlC,
    /// Ctrl+\, which also works while a program reads by keys.
    CtrlBackslash,
}

/// How many characters fit on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Size {
    /// How many in a row.
    pub columns: u64,
    /// How many rows.
    pub rows: u64,
}

impl Size {
    /// Reads the size from an answer. Returns `None` if there is not a single cell.
    pub(crate) const fn new(columns: u64, rows: u64) -> Option<Self> {
        if columns > 0 && rows > 0 {
            Some(Self { columns, rows })
        } else {
            None
        }
    }
}

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use protocol::terminal::{Request, Way};
/// use protocol::{Argument, Error, TypedRequest};
///
/// let mut message = Request::SetKeys { way: Way::Keys }.encode();
/// assert_eq!((message.label, message.words), (0x7_0012, [1, 0, 0, 0]));
///
/// message.words[0] = 2;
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
    /// Names the controller.
    Control {
        /// The program.
        program: ProgramNumber,
    },
    /// Says where the caller hears of keys, or that a program is to stop.
    Listen {
        /// The slot of a capability for a Notification with the Write right.
        notification: SlotName,
    },
    /// Changes the way of reading.
    SetKeys {
        /// The new way.
        way: Way,
    },
    /// Asks for the next key.
    NextKey,
    /// Asks whether somebody wants to stop the running program.
    NextStop,
    /// Asks how much fits on the screen.
    Size,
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
    /// The program is the controller.
    Control,
    /// The caller gets signals from now on.
    Listen,
    /// The terminal reads in the other way.
    SetKeys,
    /// The key that was pressed first.
    NextKey {
        /// The key, or `None` if there is no other.
        key: Option<Key>,
    },
    /// What was pressed last to stop a program.
    NextStop {
        /// Which keys, or `None` if none were since the last request.
        stop: Option<Stop>,
    },
    /// How much fits on the screen.
    Size(Size),
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Control { program } => (CONTROL, [program.get(), 0, 0, 0]),
            Self::Listen { notification } => {
                return Message::request(NUMBER, LISTEN, [0; 4]).with_capability(notification);
            }
            Self::SetKeys { way } => (SET_KEYS, [u64::from(way == Way::Keys), 0, 0, 0]),
            Self::NextKey => (NEXT_KEY, [0; 4]),
            Self::NextStop => (NEXT_STOP, [0; 4]),
            Self::Size => (SIZE, [0; 4]),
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
            CONTROL => {
                let [program] = message.arguments()?;
                let program = ProgramNumber::new(program);
                let program = program.ok_or(Error::InvalidArgument(Argument::Word1))?;
                Self::Control { program }
            }
            LISTEN => {
                let [] = message.arguments()?;
                let notification = message.capability;
                let notification =
                    notification.ok_or(Error::InvalidArgument(Argument::Capability))?;
                Self::Listen { notification }
            }
            SET_KEYS => {
                let [way] = message.arguments()?;
                let way = match way {
                    0 => Way::Lines,
                    1 => Way::Keys,
                    _ => return Err(Error::InvalidArgument(Argument::Word1)),
                };
                Self::SetKeys { way }
            }
            NEXT_KEY => {
                let [] = message.arguments()?;
                Self::NextKey
            }
            NEXT_STOP => {
                let [] = message.arguments()?;
                Self::NextStop
            }
            SIZE => {
                let [] = message.arguments()?;
                Self::Size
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
            Self::Control | Self::Listen | Self::SetKeys => [0; 4],
            Self::NextKey { key } => [Key::encode(key), 0, 0, 0],
            Self::NextStop { stop } => {
                let stop = match stop {
                    None => 0,
                    Some(Stop::CtrlC) => 1,
                    Some(Stop::CtrlBackslash) => 2,
                };
                [stop, 0, 0, 0]
            }
            Self::Size(Size { columns, rows }) => [columns, rows, 0, 0],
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
            Request::Control { .. } => done(Self::Control),
            Request::Listen { .. } => done(Self::Listen),
            Request::SetKeys { .. } => done(Self::SetKeys),
            Request::NextKey => {
                let [key] = message.results()?;
                let key = Key::decode(key).ok_or(Failure::Malformed)?;
                Ok(Self::NextKey { key })
            }
            Request::NextStop => {
                let [stop] = message.results()?;
                let stop = match stop {
                    0 => None,
                    1 => Some(Stop::CtrlC),
                    2 => Some(Stop::CtrlBackslash),
                    _ => return Err(Failure::Malformed),
                };
                Ok(Self::NextStop { stop })
            }
            Request::Size => {
                let [columns, rows] = message.results()?;
                let size = Size::new(columns, rows).ok_or(Failure::Malformed)?;
                Ok(Self::Size(size))
            }
        }
    }
}
