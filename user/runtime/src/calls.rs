//! The few system calls that clients and servers need, as traits.
//!
//! Everything above them is ordinary code, which a test on another system can run with
//! calls of its own.

use abi::{Error, SlotName};
use protocol::Message;

use crate::kernel::{self, Received};

/// What a server names each time it waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receiver {
    /// The Endpoint, with the Read right.
    pub endpoint: SlotName,
    /// The Reply for the next message. No Thread is connected to it.
    pub reply: SlotName,
    /// The empty slot for a capability that comes with the message. Without one, the
    /// message arrives without its capability.
    pub target: Option<SlotName>,
    /// The Notification whose signals end the wait too.
    pub notification: Option<SlotName>,
}

/// The calls that [`Loop`](crate::server::Loop) needs.
///
/// Each one takes everything that the kernel must know. So nobody can forget to name the
/// Notification again, although the kernel overwrites its register.
pub trait ServerCalls {
    /// Waits for a message or a signal.
    ///
    /// # Errors
    /// As the specification of `recv` says.
    fn recv(&mut self, receiver: Receiver) -> Result<Received, Error>;

    /// Answers the caller that is connected to the Reply, if there is one, and waits.
    ///
    /// # Errors
    /// As the specification of `reply_recv` says. After [`Error::Cancelled`], the answer
    /// has been sent. After all others, it has not.
    fn reply_recv(&mut self, receiver: Receiver, answer: Message) -> Result<Received, Error>;

    /// Answers the caller that is connected to a Reply.
    ///
    /// # Errors
    /// As the specification of `reply` says. Nothing has been sent then.
    fn reply(&mut self, reply: SlotName, answer: Message) -> Result<(), Error>;

    /// Signals a Notification.
    ///
    /// # Errors
    /// As the specification of `signal` says.
    fn signal(&mut self, notification: SlotName) -> Result<(), Error>;

    /// Moves a capability to an empty slot.
    ///
    /// # Errors
    /// As the specification of `move` says.
    fn move_capability(&mut self, from: SlotName, to: SlotName) -> Result<(), Error>;

    /// Empties a slot, if it exists.
    fn delete(&mut self, slot: SlotName);
}

/// The calls with which a client looks after its slots.
pub trait SlotCalls {
    /// Returns whether a slot holds no capability.
    fn is_empty(&mut self, slot: SlotName) -> bool;

    /// Empties a slot, if it exists.
    fn delete(&mut self, slot: SlotName);
}

/// The calls that [`Connection`](crate::client::Connection) needs.
pub trait ClientCalls: SlotCalls {
    /// Sends a message and waits for the answer. `target` is the empty slot for a
    /// capability that comes with it.
    ///
    /// # Errors
    /// As the specification of `call` says.
    fn call(
        &mut self,
        endpoint: SlotName,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, Error>;
}

/// The calls of the real kernel.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemCalls;

/// Returns the number for a slot that need not be named.
fn raw(slot: Option<SlotName>) -> u64 {
    slot.map_or(0, SlotName::raw)
}

/// Turns a message into the form that the system calls use.
fn message(message: Message) -> kernel::Message {
    kernel::Message {
        label: message.label,
        words: message.words,
        capability: raw(message.capability),
    }
}

impl ServerCalls for SystemCalls {
    fn recv(&mut self, receiver: Receiver) -> Result<Received, Error> {
        let Receiver {
            endpoint,
            reply,
            target,
            notification,
        } = receiver;
        kernel::recv_or_signal(endpoint, reply.raw(), raw(target), raw(notification))
    }

    fn reply_recv(&mut self, receiver: Receiver, answer: Message) -> Result<Received, Error> {
        let Receiver {
            endpoint,
            reply,
            target,
            notification,
        } = receiver;
        let answer = message(answer);
        kernel::reply_recv_or_signal(endpoint, reply, answer, raw(target), raw(notification))
    }

    fn reply(&mut self, reply: SlotName, answer: Message) -> Result<(), Error> {
        kernel::reply(reply, message(answer))
    }

    fn signal(&mut self, notification: SlotName) -> Result<(), Error> {
        kernel::signal(notification)
    }

    fn move_capability(&mut self, from: SlotName, to: SlotName) -> Result<(), Error> {
        kernel::move_cap(from, to)
    }

    fn delete(&mut self, slot: SlotName) {
        // It fails only if there is no such slot.
        let _ = kernel::delete(slot);
    }
}

impl ClientCalls for SystemCalls {
    fn call(
        &mut self,
        endpoint: SlotName,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, Error> {
        kernel::call_endpoint(endpoint, message(request), raw(target))
    }
}

impl SlotCalls for SystemCalls {
    fn is_empty(&mut self, slot: SlotName) -> bool {
        // No call only looks at a slot. This one never changes anything: it fails with
        // `SlotInUse` if the slot holds a capability.
        kernel::move_cap(slot, slot) == Err(Error::EmptySlot)
    }

    fn delete(&mut self, slot: SlotName) {
        // It fails only if there is no such slot.
        let _ = kernel::delete(slot);
    }
}
