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
pub const VERSION: NonZeroU64 = NonZeroU64::new(1).unwrap();

/// The name of the service.
pub const SERVICE: &str = "keyboard";

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 16;

/// The number of [`Request::NextKey`].
pub const NEXT_KEY: u16 = 17;

/// How many keys the server keeps that nobody has asked for.
pub const MAX_KEYS: usize = 64;

/// The first port that the server needs.
pub const FIRST_PORT: u64 = 0x60;

/// How many ports it needs from there on.
pub const PORT_COUNT: u64 = 5;

/// The interrupt that it needs.
pub const INTERRUPT: u64 = 1;

/// Everything that a client can ask.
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
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let operation = message.operation(NUMBER)?;
        if !matches!(operation, DESCRIBE | LISTEN | NEXT_KEY) {
            return Err(Error::UnknownOperation);
        }
        let [] = message.arguments()?;
        match operation {
            LISTEN => {
                let notification = message.capability;
                let notification =
                    notification.ok_or(Error::InvalidArgument(Argument::Capability))?;
                Ok(Self::Listen { notification })
            }
            NEXT_KEY => Ok(Self::NextKey),
            _ => Ok(Self::Describe),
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
            Self::Listen => Message::success([0; 4]),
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
        }
    }
}
