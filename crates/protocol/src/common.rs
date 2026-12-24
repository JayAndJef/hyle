//! The operations that every protocol has, and their answers.
//!
//! Each protocol lists them in its own `enum` of requests, as
//! [`example::Request`](crate::example::Request) does. One without a buffer leaves out
//! [`BUFFER`], so that the answer is `UnknownOperation`.

use core::num::{NonZeroU16, NonZeroU64};

use crate::error::Failure;
use crate::message::Message;

/// Asks which version of the protocol the server speaks. The answer is a
/// [`Description`].
pub const DESCRIBE: u16 = 0;

/// Asks for the buffer of this client. The answer is a [`Buffer`].
pub const BUFFER: u16 = 1;

/// The first number for a protocol's own operations. Those between are kept for later.
pub const FIRST_OWN: u16 = 16;

/// The answer to [`DESCRIBE`].
///
/// # Examples
/// ```
/// use protocol::common::Description;
/// use protocol::example::{NUMBER, VERSION};
///
/// let description = Description { protocol: NUMBER, version: VERSION };
/// let message = description.encode();
/// assert_eq!((message.label, message.words), (0, [3, 1, 0, 0]));
/// assert_eq!(Description::decode(NUMBER, &message), Ok(description));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    /// The number of the protocol.
    pub protocol: NonZeroU16,
    /// The version that the server speaks. The first one is 1.
    pub version: NonZeroU64,
}

impl Description {
    /// Turns the answer into a message.
    #[must_use]
    pub fn encode(self) -> Message {
        let protocol = u64::from(self.protocol.get());
        Message::success([protocol, self.version.get(), 0, 0])
    }

    /// Undoes [`Description::encode`], for a client that has asked about `protocol`.
    ///
    /// # Errors
    /// - [`Failure::Error`] if the server has refused the request.
    /// - [`Failure::Malformed`] if the answer names another protocol or version 0, or
    ///   breaks the protocol in another way.
    pub fn decode(protocol: NonZeroU16, message: &Message) -> Result<Self, Failure> {
        let [number, version] = message.results()?;
        match NonZeroU64::new(version) {
            Some(version) if number == u64::from(protocol.get()) => Ok(Self { protocol, version }),
            _ => Err(Failure::Malformed),
        }
    }
}

/// The answer to [`BUFFER`].
///
/// # Examples
/// ```
/// use protocol::common::Buffer;
///
/// let buffer = Buffer { number: 7, pages: 4 };
/// let message = buffer.encode();
/// assert_eq!((message.label, message.words), (0, [7, 4, 0, 0]));
/// assert_eq!(Buffer::decode(&message), Ok(buffer));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
    /// The number with which the client can map the buffer.
    pub number: u64,
    /// Its size in Pages, as the server says. A client must not rely on it, but use the
    /// size that it learns from the root program when it maps the buffer.
    pub pages: u64,
}

impl Buffer {
    /// Turns the answer into a message.
    #[must_use]
    pub const fn encode(self) -> Message {
        Message::success([self.number, self.pages, 0, 0])
    }

    /// Undoes [`Buffer::encode`].
    ///
    /// # Errors
    /// - [`Failure::Error`] if the server has refused the request.
    /// - [`Failure::Malformed`] if the answer breaks the protocol.
    pub fn decode(message: &Message) -> Result<Self, Failure> {
        let [number, pages] = message.results()?;
        Ok(Self { number, pages })
    }
}
