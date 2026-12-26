//! Protocol 11: restarts the computer and switches it off. The power server serves it.
//!
//! `docs/spec/power.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

use crate::common::{DESCRIBE, Description};
use crate::error::{Error, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(11).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(2).unwrap();

/// The name of the service.
pub const SERVICE: &str = "power";

/// The number of [`Request::Restart`].
pub const RESTART: u16 = 16;

/// The number of [`Request::SwitchOff`].
pub const SWITCH_OFF: u16 = 17;

/// The port with which the server restarts the computer. Those for switching off depend on the
/// computer.
pub const PORT: u64 = 0xcf9;

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use protocol::TypedRequest;
/// use protocol::power::Request;
///
/// let message = Request::Restart.encode();
/// assert_eq!((message.label, message.words), (0xb_0010, [0; 4]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Restarts the computer.
    Restart,
    /// Switches the computer off.
    SwitchOff,
}

/// What the server answers on success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let operation = match self {
            Self::Describe => DESCRIBE,
            Self::Restart => RESTART,
            Self::SwitchOff => SWITCH_OFF,
        };
        Message::request(NUMBER, operation, [0; 4])
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let request = match message.operation(NUMBER)? {
            DESCRIBE => Self::Describe,
            RESTART => Self::Restart,
            SWITCH_OFF => Self::SwitchOff,
            _ => return Err(Error::UnknownOperation),
        };
        let [] = message.arguments()?;
        Ok(request)
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        let Self::Describe { version } = *self;
        Description {
            protocol: NUMBER,
            version,
        }
        .encode()
    }

    /// [`Request::Restart`] and [`Request::SwitchOff`] never succeed with an answer, so each one
    /// that reports success is [`Failure::Malformed`].
    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Restart | Request::SwitchOff => {
                let [] = message.results()?;
                Err(Failure::Malformed)
            }
        }
    }
}
