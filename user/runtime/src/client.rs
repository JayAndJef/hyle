//! Asking a server.

use abi::SlotName;
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest};

use crate::calls::{ClientCalls, SlotCalls, SystemCalls};
use crate::kernel::Received;

/// A capability with which this program can ask a server.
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
pub struct Connection {
    /// The slot with the capability for the server's Endpoint.
    endpoint: SlotName,
}

impl Connection {
    /// `endpoint` is the slot with the capability for the server's Endpoint.
    #[must_use]
    pub const fn new(endpoint: SlotName) -> Self {
        Self { endpoint }
    }

    /// Sends a request and waits for the answer. The request can carry a capability.
    ///
    /// # Errors
    /// As for [`ask`].
    pub fn ask<R: TypedRequest>(&self, request: &R) -> Result<R::Answer, Failure> {
        ask(&mut SystemCalls, self.endpoint, request, None)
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
        ask(&mut SystemCalls, self.endpoint, request, Some(target))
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
