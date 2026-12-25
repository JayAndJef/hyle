//! Messages, their labels, and the traits for requests and answers.

use core::num::NonZeroU16;

use abi::SlotName;

use crate::error::{Argument, Error, Failure};

/// The label of a request: which protocol, and which of its operations.
///
/// # Examples
/// ```
/// use protocol::Label;
///
/// // Operation 16 of protocol 1.
/// let label = Label::from_raw(0x1_0010).unwrap();
/// assert_eq!((label.protocol.get(), label.operation), (1, 16));
/// assert_eq!(label.raw(), 0x1_0010);
///
/// // The label of a fault is never one of a request.
/// assert_eq!(Label::from_raw(abi::FAULT), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label {
    /// The number of the protocol. There is no protocol 0.
    pub protocol: NonZeroU16,
    /// The number of the operation.
    pub operation: u16,
}

impl Label {
    /// Splits a label. Returns `None` for one that no request can have: below 65,536,
    /// or from 2^32 on.
    #[must_use]
    pub fn from_raw(raw: u64) -> Option<Self> {
        let protocol = u16::try_from(raw >> 16).ok()?;
        Some(Self {
            protocol: NonZeroU16::new(protocol)?,
            operation: u16::try_from(raw & 0xffff).ok()?,
        })
    }

    /// Returns the number to put into a message.
    #[must_use]
    pub fn raw(self) -> u64 {
        (u64::from(self.protocol.get()) << 16) | u64::from(self.operation)
    }
}

/// What one Thread passes to another: a request or an answer, as the kernel sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    /// A [`Label`] for a request. For an answer 0, or the number of the error.
    pub label: u64,
    /// The four words. Word 1 comes first.
    pub words: [u64; 4],
    /// The slot of the capability: the one to send, or the one in which it has arrived.
    ///
    /// A capability can also arrive when nobody has asked for one. Decoding ignores it,
    /// as the protocol says, and the receiver has to delete it.
    pub capability: Option<SlotName>,
}

impl Message {
    /// Makes a request without a capability.
    #[must_use]
    pub fn request(protocol: NonZeroU16, operation: u16, words: [u64; 4]) -> Self {
        let label = Label {
            protocol,
            operation,
        };
        Self {
            label: label.raw(),
            words,
            capability: None,
        }
    }

    /// Makes an answer that reports success, without a capability.
    #[must_use]
    pub const fn success(words: [u64; 4]) -> Self {
        Self {
            label: 0,
            words,
            capability: None,
        }
    }

    /// Adds a capability to send along.
    #[must_use]
    pub const fn with_capability(mut self, slot: SlotName) -> Self {
        self.capability = Some(slot);
        self
    }

    /// Returns which operation of `protocol` this message asks for.
    ///
    /// # Errors
    /// [`Error::UnknownOperation`] if this is not a request of this protocol.
    pub fn operation(&self, protocol: NonZeroU16) -> Result<u16, Error> {
        match Label::from_raw(self.label) {
            Some(label) if label.protocol == protocol => Ok(label.operation),
            _ => Err(Error::UnknownOperation),
        }
    }

    /// Returns the first `N` words of a request, which are those that it uses. `N` is at
    /// most 4, or the program does not compile.
    ///
    /// # Errors
    /// [`Error::InvalidArgument`] with [`Argument::Unused`] if another word is not 0.
    ///
    /// # Examples
    /// ```
    /// use protocol::{Argument, Error, Message};
    ///
    /// let message = Message { label: 0x3_0010, words: [20, 22, 0, 0], capability: None };
    /// let [left, right] = message.arguments()?;
    /// assert_eq!((left, right), (20, 22));
    /// assert_eq!(
    ///     message.arguments::<1>(),
    ///     Err(Error::InvalidArgument(Argument::Unused)),
    /// );
    /// # Ok::<(), Error>(())
    /// ```
    pub fn arguments<const N: usize>(&self) -> Result<[u64; N], Error> {
        self.first_words()
            .ok_or(Error::InvalidArgument(Argument::Unused))
    }

    /// Returns the first `N` words of an answer, which are its results. `N` is at most 4,
    /// or the program does not compile.
    ///
    /// # Errors
    /// - [`Failure::Error`] if the answer reports an error.
    /// - [`Failure::Malformed`] if another word is not 0, or if the answer reports an
    ///   error in a way that the protocol does not allow.
    pub fn results<const N: usize>(&self) -> Result<[u64; N], Failure> {
        if self.label == 0 {
            self.first_words().ok_or(Failure::Malformed)
        } else {
            Err(Error::decode(self).map_or(Failure::Malformed, Failure::Error))
        }
    }

    /// Returns the first `N` words, or `None` if another one is not 0.
    fn first_words<const N: usize>(&self) -> Option<[u64; N]> {
        const { assert!(N <= 4, "a message has four words") };
        let (used, unused) = self.words.split_first_chunk::<N>()?;
        unused.iter().all(|word| *word == 0).then_some(*used)
    }
}

/// The requests of one protocol. See [`example::Request`](crate::example::Request) for
/// one to copy.
pub trait TypedRequest: Sized {
    /// The answers of the same protocol.
    type Answer: TypedAnswer<Request = Self>;

    /// Turns the request into a message.
    #[must_use]
    fn encode(&self) -> Message;

    /// Undoes [`encode`](Self::encode). Checks everything that can be checked without
    /// knowing the state of the server.
    ///
    /// # Errors
    /// The first that applies, in this order:
    /// - [`Error::UnknownOperation`] if the protocol has no such operation.
    /// - [`Error::InvalidArgument`] with the first argument that can never be right.
    ///   A word that is not used and not 0 counts before all others.
    fn decode(message: &Message) -> Result<Self, Error>;
}

/// The answers of one protocol that report success. See
/// [`example::Answer`](crate::example::Answer) for one to copy.
pub trait TypedAnswer: Sized {
    /// The requests of the same protocol.
    type Request;

    /// Turns the answer into a message.
    #[must_use]
    fn encode(&self) -> Message;

    /// Undoes [`encode`](Self::encode). An answer does not say to which request it
    /// belongs, so the client passes the one that it has sent.
    ///
    /// # Errors
    /// - [`Failure::Error`] if the server has refused the request.
    /// - [`Failure::Malformed`] if the server breaks the protocol.
    fn decode(request: &Self::Request, message: &Message) -> Result<Self, Failure>;
}

/// Answers one message: decodes it, passes the request to `handle`, and encodes what
/// that returns. A message that is not a valid request gets its error as the answer, and
/// `handle` does not run.
///
/// A server that answers a request later cannot use this for it, because `handle` has to
/// return the answer. It uses [`TypedRequest::decode`], [`TypedAnswer::encode`] and
/// [`Error::encode`] itself.
///
/// # Examples
/// ```
/// use protocol::example::Request;
/// use protocol::{Error, Message, serve};
///
/// // Protocol 3 has no operation 99.
/// let message = Message { label: 0x3_0063, words: [0; 4], capability: None };
/// let answer = serve(&message, |_: Request| Err(Error::NotAllowed));
/// assert_eq!(answer, Error::UnknownOperation.encode());
/// ```
#[must_use]
pub fn serve<R: TypedRequest>(
    message: &Message,
    handle: impl FnOnce(R) -> Result<R::Answer, Error>,
) -> Message {
    match R::decode(message).and_then(handle) {
        Ok(answer) => answer.encode(),
        Err(error) => error.encode(),
    }
}
