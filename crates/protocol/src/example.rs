//! Protocol 3, the example in the guide: adds numbers and remembers some.
//!
//! `docs/spec/example-server.md` specifies it. Other protocols copy the form of this
//! module.

use core::num::{NonZeroU16, NonZeroU64};

use crate::common::{DESCRIBE, Description};
use crate::error::{Argument, Error, ErrorNumber, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};
use crate::name::Name;

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(3).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(1).unwrap();

/// The number of [`Request::Add`].
pub const ADD: u16 = 16;

/// The number of [`Request::Remember`].
pub const REMEMBER: u16 = 17;

/// The number of [`Request::Recall`].
pub const RECALL: u16 = 18;

/// The sum does not fit into 64 bits.
pub const SUM_TOO_LARGE: Error = Error::Other(ErrorNumber::new(100).unwrap());

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use protocol::example::Request;
/// use protocol::{Argument, Error, Name, TypedRequest};
///
/// let name = Name::new("answer").unwrap();
/// let mut message = Request::Remember { name, number: 42 }.encode();
/// assert_eq!(message.label, 0x3_0011);
/// assert_eq!(message.words, [0x7265_7773_6e61, 0, 0, 42]);
///
/// // Without its first word, the name is not valid.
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
    /// Adds two numbers.
    Add {
        /// The first number.
        left: u64,
        /// The second number.
        right: u64,
    },
    /// Keeps a number under a name.
    Remember {
        /// The name. Each program has names of its own.
        name: Name,
        /// The number. It replaces the one that the name had before.
        number: u64,
    },
    /// Asks for the number under a name.
    Recall {
        /// The name.
        name: Name,
    },
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Add { left, right } => (ADD, [*left, *right, 0, 0]),
            Self::Remember { name, number } => {
                let [first, second, third] = name.words();
                (REMEMBER, [first, second, third, *number])
            }
            Self::Recall { name } => {
                let [first, second, third] = name.words();
                (RECALL, [first, second, third, 0])
            }
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Ok(Self::Describe)
            }
            ADD => {
                let [left, right] = message.arguments()?;
                Ok(Self::Add { left, right })
            }
            REMEMBER => {
                let [first, second, third, number] = message.arguments()?;
                let name = Name::from_words([first, second, third])
                    .ok_or(Error::InvalidArgument(Argument::Word1))?;
                Ok(Self::Remember { name, number })
            }
            RECALL => {
                let name = Name::from_words(message.arguments()?)
                    .ok_or(Error::InvalidArgument(Argument::Word1))?;
                Ok(Self::Recall { name })
            }
            _ => Err(Error::UnknownOperation),
        }
    }
}

/// What the server answers on success, with one variant for each [`Request`].
///
/// # Examples
/// ```
/// use protocol::example::{Answer, Request};
/// use protocol::{Error, Failure, Name, TypedAnswer};
///
/// let request = Request::Recall { name: Name::new("answer").unwrap() };
/// let answer = Answer::Recall { number: 42 };
/// assert_eq!(Answer::decode(&request, &answer.encode()), Ok(answer));
/// assert_eq!(
///     Answer::decode(&request, &Error::NotFound.encode()),
///     Err(Failure::Error(Error::NotFound)),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
    /// The numbers are added.
    Add {
        /// Their sum.
        sum: u64,
    },
    /// The server keeps the number.
    Remember,
    /// The name has a number.
    Recall {
        /// That number.
        number: u64,
    },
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
            Self::Add { sum } => Message::success([*sum, 0, 0, 0]),
            Self::Remember => Message::success([0; 4]),
            Self::Recall { number } => Message::success([*number, 0, 0, 0]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Add { .. } => {
                let [sum] = message.results()?;
                Ok(Self::Add { sum })
            }
            Request::Remember { .. } => {
                let [] = message.results()?;
                Ok(Self::Remember)
            }
            Request::Recall { .. } => {
                let [number] = message.results()?;
                Ok(Self::Recall { number })
            }
        }
    }
}
