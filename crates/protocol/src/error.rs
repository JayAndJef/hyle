//! Why a request failed.

use crate::message::Message;

/// The part of a request that is wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Argument {
    /// A word that the request does not use was not 0.
    Unused,
    /// The argument that starts in word 1.
    Word1,
    /// The argument that starts in word 2.
    Word2,
    /// The argument that starts in word 3.
    Word3,
    /// The argument that starts in word 4.
    Word4,
    /// The capability.
    Capability,
}

impl Argument {
    /// Returns the number that word 1 of the answer holds.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::Unused => 0,
            Self::Word1 => 1,
            Self::Word2 => 2,
            Self::Word3 => 3,
            Self::Word4 => 4,
            Self::Capability => 5,
        }
    }

    /// Undoes [`Argument::number`]. Returns `None` for numbers above 5.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        Some(match number {
            0 => Self::Unused,
            1 => Self::Word1,
            2 => Self::Word2,
            3 => Self::Word3,
            4 => Self::Word4,
            5 => Self::Capability,
            _ => return None,
        })
    }
}

/// The number of an error that [`Error`] has no name for: any number but 0, which means
/// success, and 1 to 9.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorNumber(u64);

impl ErrorNumber {
    /// The first number for errors that only one protocol has.
    pub const FIRST_OWN: u64 = 100;

    /// Returns `None` for 0 to 9.
    #[must_use]
    pub const fn new(number: u64) -> Option<Self> {
        match number {
            0..=9 => None,
            _ => Some(Self(number)),
        }
    }

    /// Returns the number itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Why a server refused a request.
///
/// # Examples
/// ```
/// use protocol::{Argument, Error, ErrorNumber, Message};
///
/// let error = Error::InvalidArgument(Argument::Word4);
/// let answer = Message { label: 2, words: [4, 0, 0, 0], capability: None };
/// assert_eq!(error.encode(), answer);
/// assert_eq!(Error::decode(&answer), Some(error));
///
/// // A protocol gives names to its own errors like this.
/// const TOO_LARGE: Error = Error::Other(ErrorNumber::new(100).unwrap());
/// assert_eq!(TOO_LARGE.number(), 100);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The server does not speak this protocol, or the protocol has no such operation.
    UnknownOperation,
    /// An argument can never be right, or is above the limit for one request.
    InvalidArgument(Argument),
    /// What the request names does not exist.
    NotFound,
    /// The client may not do this, or not yet.
    NotAllowed,
    /// There is something with this name or at this address already.
    AlreadyExists,
    /// The client has used up what it may have, or the server what it can keep for all
    /// clients. The same request can work later.
    LimitReached,
    /// The computer has no free RAM left for this.
    OutOfMemory,
    /// The server has ended, or has given up this request.
    Gone,
    /// The server would have to let the client wait, and the request never waits.
    NotYet,
    /// An error that only one protocol has, or one that this program does not know.
    Other(ErrorNumber),
}

impl Error {
    /// Returns the number that is the label of the answer.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::UnknownOperation => 1,
            Self::InvalidArgument(_) => 2,
            Self::NotFound => 3,
            Self::NotAllowed => 4,
            Self::AlreadyExists => 5,
            Self::LimitReached => 6,
            Self::OutOfMemory => 7,
            Self::Gone => 8,
            Self::NotYet => 9,
            Self::Other(number) => number.get(),
        }
    }

    /// Turns the error into an answer.
    #[must_use]
    pub const fn encode(self) -> Message {
        let word = match self {
            Self::InvalidArgument(argument) => argument.number(),
            _ => 0,
        };
        Message {
            label: self.number(),
            words: [word, 0, 0, 0],
            capability: None,
        }
    }

    /// Undoes [`Error::encode`]. Returns `None` if the answer reports success, or if its
    /// words are not those that belong to the error.
    #[must_use]
    pub fn decode(message: &Message) -> Option<Self> {
        let [word, 0, 0, 0] = message.words else {
            return None;
        };
        let error = match message.label {
            1 => Self::UnknownOperation,
            2 => return Argument::from_number(word).map(Self::InvalidArgument),
            3 => Self::NotFound,
            4 => Self::NotAllowed,
            5 => Self::AlreadyExists,
            6 => Self::LimitReached,
            7 => Self::OutOfMemory,
            8 => Self::Gone,
            9 => Self::NotYet,
            number => Self::Other(ErrorNumber::new(number)?),
        };
        (word == 0).then_some(error)
    }
}

/// Why a client got no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The server has answered with an error, or has ended.
    Error(Error),
    /// The answer breaks the protocol, so the client cannot use it. The server may have
    /// carried out the request.
    Malformed,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

/// Returns an error that only one protocol has. `number` is 100 or more.
pub(crate) const fn own_error(number: u64) -> Error {
    match ErrorNumber::new(number) {
        Some(number) => Error::Other(number),
        // Only the errors that all servers share have such a number.
        None => Error::UnknownOperation,
    }
}
