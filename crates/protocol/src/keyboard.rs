//! Protocol 9: keys that somebody presses. The keyboard server serves it.
//!
//! `docs/spec/keyboard.md` specifies it.

mod key;

use core::num::{NonZeroU16, NonZeroU64};

use abi::SlotName;

pub use key::{Key, KeyCode, Special};

use crate::common::{DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(9).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(2).unwrap();

/// The name of the service.
pub const SERVICE: &str = "keyboard";

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 16;

/// The number of [`Request::NextKey`].
pub const NEXT_KEY: u16 = 17;

/// The number of [`Request::Key`].
pub const KEY: u16 = 18;

/// How many keys the server keeps that nobody has asked for.
pub const MAX_KEYS: usize = 64;

/// How many programs can call [`Request::Key`] at the same time.
pub const MAX_CALLERS: usize = 8;

/// The first port that the server needs.
pub const FIRST_PORT: u64 = 0x60;

/// How many ports it needs from there on.
pub const PORT_COUNT: u64 = 5;

/// The interrupt that it needs.
pub const INTERRUPT: u64 = 1;

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use protocol::TypedRequest;
/// use protocol::keyboard::Request;
///
/// // Somebody presses the key that has `a` on an American keyboard.
/// let request = Request::Key { usage: 0x04, is_down: true };
/// let message = request.encode();
/// assert_eq!((message.label, message.words), (0x9_0012, [4, 1, 0, 0]));
/// assert_eq!(Request::decode(&message), Ok(request));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Says where the client hears of keys.
    Listen {
        /// The slot of a capability for a Notification with the Write right.
        notification: SlotName,
    },
    /// Asks for the next key.
    NextKey,
    /// Says that a key on a keyboard of the caller was pressed or let go.
    Key {
        /// The number of the key in the "HID Usage Tables" for USB, page 7.
        usage: u8,
        /// Whether it was pressed. If it is held down already, it counts as a repetition.
        is_down: bool,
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
    /// The client hears of keys from now on.
    Listen,
    /// The key that was pressed first.
    NextKey {
        /// The key, or `None` if there is no other.
        key: Option<Key>,
    },
    /// The server knows about it, also if this key means nothing to it.
    Key,
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        match *self {
            Self::Describe => Message::request(NUMBER, DESCRIBE, [0; 4]),
            Self::Listen { notification } => {
                Message::request(NUMBER, LISTEN, [0; 4]).with_capability(notification)
            }
            Self::NextKey => Message::request(NUMBER, NEXT_KEY, [0; 4]),
            Self::Key { usage, is_down } => {
                Message::request(NUMBER, KEY, [usage.into(), is_down.into(), 0, 0])
            }
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let operation = message.operation(NUMBER)?;
        match operation {
            DESCRIBE => {
                let [] = message.arguments()?;
                Ok(Self::Describe)
            }
            LISTEN => {
                let [] = message.arguments()?;
                let notification = message.capability;
                let notification =
                    notification.ok_or(Error::InvalidArgument(Argument::Capability))?;
                Ok(Self::Listen { notification })
            }
            NEXT_KEY => {
                let [] = message.arguments()?;
                Ok(Self::NextKey)
            }
            KEY => {
                let [usage, is_down] = message.arguments()?;
                let usage = u8::try_from(usage);
                let usage = usage.map_err(|_| Error::InvalidArgument(Argument::Word1))?;
                let is_down = match is_down {
                    0 => false,
                    1 => true,
                    _ => return Err(Error::InvalidArgument(Argument::Word2)),
                };
                Ok(Self::Key { usage, is_down })
            }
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
            Self::Listen | Self::Key => Message::success([0; 4]),
            Self::NextKey { key } => Message::success([Key::encode(key), 0, 0, 0]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Listen { .. } => {
                let [] = message.results()?;
                Ok(Self::Listen)
            }
            Request::NextKey => {
                let [key] = message.results()?;
                let key = Key::decode(key).ok_or(Failure::Malformed)?;
                Ok(Self::NextKey { key })
            }
            Request::Key { .. } => {
                let [] = message.results()?;
                Ok(Self::Key)
            }
        }
    }
}
