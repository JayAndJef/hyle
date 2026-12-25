//! Asking a server.

use core::num::NonZeroU16;

use abi::SlotName;
use protocol::common::{self, BUFFER};
use protocol::memory::Access;
use protocol::{
    Argument, Error, Failure, Label, Message, ProgramNumber, TypedAnswer, TypedRequest,
};

use crate::calls::{ClientCalls, SlotCalls, SystemCalls};
use crate::kernel::Received;
use crate::root::{Mapping, Root, RootCalls};

/// A capability with which this program can ask a server.
///
/// [`Root::connect`] makes one. A copy of the value names the same slot, and not a second
/// capability.
///
/// # Examples
/// ```no_run
/// use abi::SlotName;
/// use protocol::example::{Answer, Request};
/// use runtime::client::Connection;
///
/// let server = Connection::new(SlotName::own(7));
/// let answer = server.ask(&Request::Add { left: 20, right: 22 });
/// assert_eq!(answer, Ok(Answer::Add { sum: 42 }));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection<C = SystemCalls> {
    /// What sends the requests.
    calls: C,
    /// The slot with the capability for the server's Endpoint.
    endpoint: SlotName,
    /// The number of the server, if the root program has said it.
    server: Option<ProgramNumber>,
}

impl Connection {
    /// `endpoint` is the slot with the capability for the server's Endpoint.
    #[must_use]
    pub const fn new(endpoint: SlotName) -> Self {
        Self::with_calls(SystemCalls, endpoint, None)
    }
}

impl<C> Connection<C> {
    /// Does the same with other calls, for a test.
    #[must_use]
    pub const fn with_calls(calls: C, endpoint: SlotName, server: Option<ProgramNumber>) -> Self {
        Self {
            calls,
            endpoint,
            server,
        }
    }

    /// Returns the number of the server, with which [`Root::watch`] tells when it ends. It
    /// is `None` for the root program, which has no number, and for a connection that
    /// [`Connection::new`] has made.
    #[must_use]
    pub const fn server(&self) -> Option<ProgramNumber> {
        self.server
    }

    /// Returns the slot with the capability.
    #[must_use]
    pub const fn slot(&self) -> SlotName {
        self.endpoint
    }
}

impl<C: ClientCalls + Copy> Connection<C> {
    /// Sends a request and waits for the answer. The request can carry a capability.
    ///
    /// # Errors
    /// As for [`ask`].
    pub fn ask<R: TypedRequest>(&self, request: &R) -> Result<R::Answer, Failure> {
        ask(&mut { self.calls }, self.endpoint, request, None)
    }

    /// Does the same for a request whose answer brings a capability. It goes into the
    /// empty slot `target`. If the answer does not name it, the slot is empty afterwards.
    ///
    /// # Errors
    /// As for [`ask`].
    pub fn ask_for_capability<R: TypedRequest>(
        &self,
        request: &R,
        target: SlotName,
    ) -> Result<R::Answer, Failure> {
        ask(&mut { self.calls }, self.endpoint, request, Some(target))
    }

    /// Asks for the buffer that this server has for this program, and maps it. `protocol`
    /// is the number of any protocol of the server that has a buffer.
    ///
    /// The size comes from the root program, and not from the server. After
    /// [`Error::Gone`], [unmap](Root::unmap) the buffer, connect again, and open a new one.
    ///
    /// # Errors
    /// - Those of the server: [`Error::UnknownOperation`] if the protocol has no buffer,
    ///   and [`Error::LimitReached`] if the server can give out no more.
    /// - Those of [`Root::map_shared`]: [`Error::AlreadyExists`] if this program has mapped
    ///   the buffer already, and [`Error::NotFound`] also if the server has ended since.
    /// - [`Failure::Malformed`] if the server does not let this program write to it.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::Name;
    /// use runtime::root::Root;
    /// use runtime::slots::FreeSlots;
    /// # const FILES: core::num::NonZeroU16 = core::num::NonZeroU16::MAX;
    ///
    /// let root = Root::new();
    /// let mut slots = FreeSlots::new();
    /// let server = root.connect(Name::new("files").unwrap(), &mut slots)?;
    /// let buffer = server.open_buffer(&root, FILES)?;
    /// assert_eq!(buffer.write(0, b"for the server"), Ok(()));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn open_buffer<R: RootCalls>(
        &self,
        root: &Root<R>,
        protocol: NonZeroU16,
    ) -> Result<Mapping, Failure> {
        let BufferAnswer(buffer) = self.ask(&BufferRequest(protocol))?;
        let mapping = root.map_shared(buffer.number, None)?;
        if mapping.access() == Access::ReadWrite {
            Ok(mapping)
        } else {
            root.unmap(mapping)?;
            Err(Failure::Malformed)
        }
    }
}

/// The request for the buffer, which is the same for the protocol with any number.
struct BufferRequest(NonZeroU16);

/// The answer to it.
struct BufferAnswer(common::Buffer);

impl TypedRequest for BufferRequest {
    type Answer = BufferAnswer;

    fn encode(&self) -> Message {
        Message::request(self.0, BUFFER, [0; 4])
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match Label::from_raw(message.label) {
            Some(label) if label.operation == BUFFER => {
                let [] = message.arguments()?;
                Ok(Self(label.protocol))
            }
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for BufferAnswer {
    type Request = BufferRequest;

    fn encode(&self) -> Message {
        self.0.encode()
    }

    fn decode(_: &BufferRequest, message: &Message) -> Result<Self, Failure> {
        common::Buffer::decode(message).map(Self)
    }
}

/// Sends a request to the server behind `endpoint` and waits for the answer. This is what
/// [`Connection`] does with [`SystemCalls`].
///
/// # Errors
/// - [`Failure::Error`] with what the server has answered.
/// - [`Error::Gone`] also if the server has ended. It may have carried out the request.
/// - [`Error::InvalidArgument`] with [`Argument::Capability`] also if the slot of the
///   capability to send is empty, or holds one of a kind that cannot be copied.
/// - [`Error::NotAllowed`] also if `endpoint` is not a capability with which this program
///   can send this request. For example, it lacks the Extra right. The same goes for a
///   slot that does not exist.
/// - [`Failure::Malformed`] if the answer breaks the protocol.
pub fn ask<R: TypedRequest>(
    calls: &mut impl ClientCalls,
    endpoint: SlotName,
    request: &R,
    target: Option<SlotName>,
) -> Result<R::Answer, Failure> {
    let result = calls.call(endpoint, request.encode(), target);
    understand(calls, request, result, target)
}

/// Turns what `call` has returned into an answer to `request`.
///
/// # Errors
/// As for [`ask`].
pub(crate) fn understand<R: TypedRequest>(
    calls: &mut impl SlotCalls,
    request: &R,
    result: Result<Received, abi::Error>,
    target: Option<SlotName>,
) -> Result<R::Answer, Failure> {
    let received = result.map_err(|error| meaning(calls, error, request.encode().capability))?;
    let arrived = target.filter(|_| received.has_capability);
    let answer = R::Answer::decode(
        request,
        &Message {
            label: received.label,
            words: received.words,
            capability: arrived,
        },
    );
    // An answer that uses the capability also encodes it. Any other one is deleted, or the
    // slot would not be empty for the next request.
    let is_used = answer
        .as_ref()
        .is_ok_and(|answer| answer.encode().capability.is_some());
    if let Some(slot) = arrived.filter(|_| !is_used) {
        calls.delete(slot);
    }
    answer
}

/// Returns what an error of `call` means for a request with this capability.
fn meaning(calls: &mut impl SlotCalls, error: abi::Error, capability: Option<SlotName>) -> Error {
    match (error, capability) {
        (abi::Error::Cancelled | abi::Error::NoReply, _) => Error::Gone,
        (abi::Error::CannotCopy, _) => Error::InvalidArgument(Argument::Capability),
        // The slot of the server or that of the capability is empty.
        (abi::Error::EmptySlot, Some(slot)) if calls.is_empty(slot) => {
            Error::InvalidArgument(Argument::Capability)
        }
        (abi::Error::EmptySlot, _) => Error::Gone,
        _ => Error::NotAllowed,
    }
}
