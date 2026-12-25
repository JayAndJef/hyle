//! A stand-in for the kernel, to test servers on any system.
//!
//! It runs the server in the real [`Loop`], so a test sees what a client in locOS would
//! see. Only the calls below the loop are different: they work with lists instead of
//! Threads, and return as soon as nothing is left to do. A server that keeps a request can
//! therefore be tested in one Thread.
//!
//! Capabilities are plain numbers here. A number is the slot in which *every* client has
//! that capability. The server has slots of its own, as in locOS.
//!
//! A server that asks the root program needs a second stand-in, whose server is the
//! [root program on paper](root). A [`Network`] joins several servers, for programs that talk to
//! more than one.
//!
//! What it does not imitate: priorities, waiting senders, rights, and a client that names
//! no slot for a capability in its answer.
//!
//! # Examples
//! The smallest server, and a test for it.
//! ```
//! use protocol::example::{Answer, Request, SUM_TOO_LARGE, VERSION};
//! use protocol::{Error, Failure};
//! use runtime::server::{Call, Outcome, Server};
//! use runtime::stand_in::StandIn;
//!
//! struct Adder;
//!
//! impl Server for Adder {
//!     type Request = Request;
//!
//!     fn request(
//!         &mut self,
//!         request: Request,
//!         _call: &mut Call<'_, Request>,
//!     ) -> Result<Outcome<Answer>, Error> {
//!         let answer = match request {
//!             Request::Describe => Answer::Describe { version: VERSION },
//!             Request::Add { left, right } => {
//!                 let sum = left.checked_add(right).ok_or(SUM_TOO_LARGE)?;
//!                 Answer::Add { sum }
//!             }
//!             Request::Remember { .. } => return Err(Error::LimitReached),
//!             Request::Recall { .. } => return Err(Error::NotFound),
//!         };
//!         Ok(Outcome::Answer(answer))
//!     }
//! }
//!
//! let stand_in = StandIn::new(Adder);
//! let client = stand_in.client(12);
//! let sum = client.ask(Request::Add { left: 20, right: 22 });
//! assert_eq!(sum, Ok(Answer::Add { sum: 42 }));
//! let sum = client.ask(Request::Add { left: 1, right: u64::MAX });
//! assert_eq!(sum, Err(Failure::Error(SUM_TOO_LARGE)));
//! ```
#![expect(clippy::panic, reason = "a test fails by panicking")]

mod network;
pub mod root;

pub use network::{Network, Node, Reachable};

use std::cell::{RefCell, RefMut};
use std::collections::VecDeque;
use std::collections::btree_map::{BTreeMap, Entry};
use std::vec::Vec;

use abi::SlotName;
use protocol::{Badge, Failure, Message, ProgramNumber, TypedRequest};

use crate::calls::{ClientCalls, Receiver, ServerCalls, SlotCalls};
use crate::client::understand;
use crate::kernel::Received;
use crate::server::{AfterFault, Fault, Loop, Server, Slots};

/// The CapTable in which the loop has its own slots. No server names a slot there.
const TABLE: u32 = u32::MAX;
/// The slot of the Endpoint.
const ENDPOINT: SlotName = SlotName::new(TABLE, 1);
/// The slot of the Notification.
const NOTIFICATION: SlotName = SlotName::new(TABLE, 2);
/// The slot for capabilities that arrive.
const TARGET: SlotName = SlotName::new(TABLE, 3);
/// The slot of the first Reply. The others follow.
const REPLY: SlotName = SlotName::new(TABLE, 4);

/// The number of the first capability. It is high, so that a test notices if it takes one
/// for a slot of the server.
const FIRST_CAPABILITY: u32 = 1_000_000;

/// A server, and what the kernel would know about it and its clients.
#[derive(Debug)]
pub struct StandIn<S, const REPLIES: usize = 8> {
    /// Clients share the stand-in, so each function borrows this only for itself.
    state: RefCell<State<S, REPLIES>>,
}

/// What a [`StandIn`] holds.
#[derive(Debug)]
struct State<S, const REPLIES: usize> {
    /// The server.
    server: S,
    /// The loop that it runs in.
    server_loop: Loop<REPLIES>,
    /// The calls below the loop.
    kernel: Kernel,
}

impl<S: Server, const REPLIES: usize> State<S, REPLIES> {
    /// Lets the server run until it waits and nothing comes.
    fn run(&mut self) {
        let error = self.server_loop.run(&mut self.server, &mut self.kernel);
        assert_eq!(
            error,
            abi::Error::Cancelled,
            "the server cannot receive any more"
        );
    }

    /// Passes a message to the server. Returns its position in the list of messages.
    fn deliver(&mut self, badge: u64, message: Message, waits: bool) -> usize {
        let position = self.kernel.send(badge, message, waits);
        self.run();
        position
    }
}

impl<S: Server> StandIn<S, 8> {
    /// Starts a server with 8 Replies, so it can keep 7 requests.
    #[must_use]
    pub fn new(server: S) -> Self {
        Self::with_replies(server)
    }
}

impl<S: Server, const REPLIES: usize> StandIn<S, REPLIES> {
    /// Starts a server with another number of Replies, as in
    /// `StandIn::<_, 2>::with_replies(server)`.
    #[must_use]
    pub fn with_replies(server: S) -> Self {
        let mut slots = (REPLY.raw()..).map(SlotName::from_raw);
        let replies = [(); REPLIES].map(|()| slots.next().unwrap_or(REPLY));
        let slots = Slots {
            endpoint: ENDPOINT,
            replies,
            notification: Some(NOTIFICATION),
            target: Some(TARGET),
        };
        let kernel = Kernel {
            replies: replies.map(|reply| (reply.raw(), None)).into(),
            ..Kernel::default()
        };
        let state = State {
            server,
            server_loop: Loop::new(slots),
            kernel,
        };
        Self {
            state: RefCell::new(state),
        }
    }

    /// Returns the program with this number as a client. It exists without being started.
    ///
    /// # Panics
    /// If no program can have this number: 0, or 2^48 or more.
    #[must_use]
    pub fn client(&self, number: u64) -> Client<'_, S, REPLIES> {
        let Some(number) = ProgramNumber::new(number) else {
            panic!("no program has the number {number}");
        };
        Client {
            stand_in: self,
            number,
        }
    }

    /// Returns the server, to look at it or to change it between two requests.
    pub fn server(&self) -> RefMut<'_, S> {
        RefMut::map(self.state.borrow_mut(), |state| &mut state.server)
    }

    /// Sets these bits in the Notification of the server. With 0, nothing happens.
    pub fn signal(&self, bits: u64) {
        let mut state = self.state.borrow_mut();
        state.kernel.bits |= bits;
        state.run();
    }

    /// Reports a fault, as the kernel does to the root program. Returns what the server has
    /// decided.
    ///
    /// # Panics
    /// If the server has not answered, which the loop does not allow.
    pub fn fault(&self, fault: Fault) -> AfterFault {
        let Fault {
            program,
            thread,
            number,
            address,
            code,
            instruction,
        } = fault;
        let message = Message {
            label: abi::FAULT,
            words: [number, address, code, instruction],
            capability: None,
        };
        let answer = self.message(Badge::Fault { program, thread }.raw(), message);
        let Some(answer) = answer else {
            panic!("a fault must be answered at once");
        };
        let decisions = [AfterFault::Continue, AfterFault::NoAnswer];
        decisions
            .into_iter()
            .find(|decision| decision.encode() == answer)
            .unwrap_or(AfterFault::Stop)
    }

    /// Passes any message with any badge, also one that no client of the runtime would send.
    /// Returns the answer, or `None` if the server keeps the message.
    ///
    /// # Panics
    /// If the message has a capability that does not exist.
    pub fn message(&self, badge: u64, message: Message) -> Option<Message> {
        let mut state = self.state.borrow_mut();
        let position = state.deliver(badge, message, true);
        match state.kernel.progress(position) {
            Progress::Answered(answer) => Some(answer),
            Progress::NotSent => panic!("the capability of the message does not exist"),
            _ => None,
        }
    }

    /// Makes a Notification, and returns the slot in which every client has it.
    pub fn notification(&self) -> SlotName {
        self.state.borrow_mut().kernel.create(true)
    }

    /// Makes a capability for something else, and returns the slot in which every client has
    /// it.
    pub fn capability(&self) -> SlotName {
        self.state.borrow_mut().kernel.create(false)
    }

    /// Puts a capability into a slot of the server, which the server can then give away.
    ///
    /// # Panics
    /// If the capability does not exist, or the slot is not empty.
    pub fn give(&self, capability: SlotName, slot: SlotName) {
        let kernel = &mut self.state.borrow_mut().kernel;
        assert!(kernel.exists(capability), "there is no such capability");
        let old = kernel.slots.insert(slot.raw(), capability);
        assert_eq!(old, None, "the slot is not empty");
    }

    /// Takes a capability away from the server and from all clients, as its owner can.
    pub fn revoke(&self, capability: SlotName) {
        let kernel = &mut self.state.borrow_mut().kernel;
        kernel.capabilities.remove(&capability.raw());
        kernel.slots.retain(|_, held| *held != capability);
        kernel.arrived.retain(|_, held| *held != capability);
    }

    /// Returns how often the server has signalled this Notification.
    ///
    /// # Panics
    /// If it is no Notification, or not any more.
    #[must_use]
    pub fn signals(&self, notification: SlotName) -> u64 {
        let state = self.state.borrow();
        let Some(Some(count)) = state.kernel.capabilities.get(&notification.raw()) else {
            panic!("{notification:?} is no Notification");
        };
        *count
    }

    /// Returns in how many of its slots the server holds this capability.
    #[must_use]
    pub fn held(&self, capability: SlotName) -> usize {
        let state = self.state.borrow();
        let slots = state.kernel.slots.values();
        slots.filter(|held| **held == capability).count()
    }
}

/// A program that uses the server of a [`StandIn`].
#[derive(Debug)]
pub struct Client<'a, S, const REPLIES: usize = 8> {
    /// Where the server is.
    stand_in: &'a StandIn<S, REPLIES>,
    /// The number of the program.
    number: ProgramNumber,
}

impl<S, const REPLIES: usize> Clone for Client<'_, S, REPLIES> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S, const REPLIES: usize> Copy for Client<'_, S, REPLIES> {}

impl<'a, S: Server, const REPLIES: usize> Client<'a, S, REPLIES> {
    /// Sends a request. It can be of any protocol, and the server need not speak it.
    pub fn begin<R: TypedRequest>(&self, request: R) -> Pending<'a, S, R, REPLIES> {
        let mut state = self.stand_in.state.borrow_mut();
        let position = state.deliver(self.number.get(), request.encode(), true);
        Pending {
            stand_in: self.stand_in,
            position,
            request,
        }
    }

    /// Sends a request that the server answers at once, and returns the answer.
    ///
    /// # Errors
    /// As for [`ask`](crate::client::ask).
    ///
    /// # Panics
    /// If the server keeps the request. A real client would wait then. Use
    /// [`begin`](Self::begin) for such requests.
    pub fn ask<R: TypedRequest>(&self, request: R) -> Result<R::Answer, Failure> {
        let Some(result) = self.begin(request).result() else {
            panic!("the server keeps the request, and `ask` would wait for ever");
        };
        result
    }

    /// Sends a request with `send` instead of `call`, so that nobody waits for the answer.
    pub fn send<R: TypedRequest>(&self, request: &R) {
        let mut state = self.stand_in.state.borrow_mut();
        state.deliver(self.number.get(), request.encode(), false);
    }

    /// Ends the program. From now on, nobody waits for the answers to its requests. The
    /// server hears nothing of this.
    ///
    /// Another program can still send requests with this number, if it has borrowed the
    /// capability. So the number can be used further.
    pub fn end(&self) {
        let mut state = self.stand_in.state.borrow_mut();
        state.kernel.end(self.number.get());
    }
}

/// With this, a [`Connection`](crate::client::Connection) of a test reaches the server of the
/// stand-in, whatever slot it names. A capability in an answer goes into the slot that the
/// client names for it. It keeps its number too.
///
/// # Panics
/// If the server keeps the request. A real client would wait then.
impl<S: Server, const REPLIES: usize> ClientCalls for Client<'_, S, REPLIES> {
    fn call(
        &mut self,
        _endpoint: SlotName,
        mut request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        let number = self.number.get();
        let mut state = self.stand_in.state.borrow_mut();
        let arrived = &state.kernel.arrived;
        request.capability = request
            .capability
            .map(|slot| *arrived.get(&(number, slot.raw())).unwrap_or(&slot));
        let position = state.deliver(number, request, true);
        let answer = match state.kernel.progress(position) {
            Progress::Answered(answer) => answer,
            Progress::NotSent => return Err(abi::Error::EmptySlot),
            Progress::Nobody => return Err(abi::Error::NoReply),
            Progress::Queued | Progress::Received => {
                panic!("the server keeps the request, and the client would wait for ever")
            }
        };
        let mut has_capability = false;
        if let (Some(target), Some(capability)) = (target, answer.capability) {
            let slots = &mut state.kernel.arrived;
            // As in the kernel, a full slot is no error.
            let slot = slots.entry((number, target.raw()));
            has_capability = matches!(slot, Entry::Vacant(_));
            slot.or_insert(capability);
        }
        Ok(Received {
            badge: 0,
            label: answer.label,
            words: answer.words,
            has_capability,
            is_signal: false,
        })
    }
}

impl<S, const REPLIES: usize> SlotCalls for Client<'_, S, REPLIES> {
    fn is_empty(&mut self, slot: SlotName) -> bool {
        let kernel = &self.stand_in.state.borrow().kernel;
        let has_arrived = kernel
            .arrived
            .contains_key(&(self.number.get(), slot.raw()));
        !has_arrived && !kernel.exists(slot)
    }

    fn delete(&mut self, slot: SlotName) {
        let kernel = &mut self.stand_in.state.borrow_mut().kernel;
        kernel.arrived.remove(&(self.number.get(), slot.raw()));
    }
}

/// A request that a client has sent.
#[derive(Debug)]
pub struct Pending<'a, S, R, const REPLIES: usize = 8> {
    /// Where the server is.
    stand_in: &'a StandIn<S, REPLIES>,
    /// The position in the list of messages.
    position: usize,
    /// The request itself.
    request: R,
}

impl<S, R: TypedRequest, const REPLIES: usize> Pending<'_, S, R, REPLIES> {
    /// Returns the answer or the failure, or `None` as long as the client waits. It stays
    /// `None` if the client has ended before.
    pub fn result(&self) -> Option<Result<R::Answer, Failure>> {
        let mut state = self.stand_in.state.borrow_mut();
        let (result, target) = match state.kernel.progress(self.position) {
            Progress::Answered(answer) => {
                let received = Received {
                    badge: 0,
                    label: answer.label,
                    words: answer.words,
                    has_capability: answer.capability.is_some(),
                    is_signal: false,
                };
                (Ok(received), answer.capability)
            }
            Progress::NotSent => (Err(abi::Error::EmptySlot), None),
            Progress::Queued | Progress::Received | Progress::Nobody => return None,
        };
        let kernel = &mut state.kernel;
        Some(understand(kernel, &self.request, result, target))
    }
}

/// How far a message has come.
#[derive(Clone, Copy, Debug)]
enum Progress {
    /// The capability that it should carry does not exist.
    NotSent,
    /// The server has not received it yet.
    Queued,
    /// The server has it, and the client waits.
    Received,
    /// The client has its answer. The capability is a number, as all clients know it.
    Answered(Message),
    /// Nobody waits for the answer.
    Nobody,
}

/// A message to the server.
#[derive(Clone, Copy, Debug)]
struct Sent {
    /// The badge of the capability that was used.
    badge: u64,
    /// The message.
    message: Message,
    /// Whether the sender waits for the answer.
    waits: bool,
    /// How far it has come.
    progress: Progress,
}

/// The calls below the loop.
#[derive(Debug, Default)]
struct Kernel {
    /// Every message so far.
    messages: Vec<Sent>,
    /// The positions of those that wait at the Endpoint.
    queue: VecDeque<usize>,
    /// The position of the message that each Reply can answer.
    replies: BTreeMap<u64, Option<usize>>,
    /// The bits of the server's Notification.
    bits: u64,
    /// The capabilities in the slots of the server.
    slots: BTreeMap<u64, SlotName>,
    /// The capabilities that have arrived with answers, by the number of the client and its
    /// slot.
    arrived: BTreeMap<(u64, u64), SlotName>,
    /// Every capability that exists, and for a Notification, how often the server has
    /// signalled it.
    capabilities: BTreeMap<u64, Option<u64>>,
    /// How many capabilities there have been.
    created: u32,
}

impl Kernel {
    /// Makes a capability.
    fn create(&mut self, is_notification: bool) -> SlotName {
        let capability = SlotName::own(FIRST_CAPABILITY + self.created);
        self.created += 1;
        self.capabilities
            .insert(capability.raw(), is_notification.then_some(0));
        capability
    }

    /// Returns whether a capability exists.
    fn exists(&self, capability: SlotName) -> bool {
        self.capabilities.contains_key(&capability.raw())
    }

    /// Returns how far the message at this position has come.
    fn progress(&self, position: usize) -> Progress {
        self.messages
            .get(position)
            .map_or(Progress::Nobody, |sent| sent.progress)
    }

    /// Notes how far the message at this position has come.
    fn set_progress(&mut self, position: usize, progress: Progress) {
        if let Some(sent) = self.messages.get_mut(position) {
            sent.progress = progress;
        }
    }

    /// Puts a message into the queue. Returns its position in the list.
    fn send(&mut self, badge: u64, message: Message, waits: bool) -> usize {
        let position = self.messages.len();
        let can_be_sent = message.capability.is_none_or(|slot| self.exists(slot));
        if can_be_sent {
            self.queue.push_back(position);
        }
        self.messages.push(Sent {
            badge,
            message,
            waits,
            progress: if can_be_sent {
                Progress::Queued
            } else {
                Progress::NotSent
            },
        });
        position
    }

    /// Ends all waiting of the client with this badge.
    fn end(&mut self, badge: u64) {
        for sent in self.messages.iter_mut().filter(|sent| sent.badge == badge) {
            if matches!(sent.progress, Progress::Queued | Progress::Received) {
                sent.progress = Progress::Nobody;
            }
        }
        let messages = &self.messages;
        let waits = |position: usize| {
            let sent = messages.get(position);
            sent.is_some_and(|sent| !matches!(sent.progress, Progress::Nobody))
        };
        self.queue.retain(|position| waits(*position));
        for caller in self.replies.values_mut() {
            *caller = caller.filter(|position| waits(*position));
        }
    }
}

impl ServerCalls for Kernel {
    /// If nothing is there, it returns [`abi::Error::Cancelled`] instead of waiting. The
    /// real kernel does so when the Endpoint is gone.
    fn recv(&mut self, receiver: Receiver) -> Result<Received, abi::Error> {
        let Receiver {
            endpoint,
            reply,
            target,
            notification,
        } = receiver;
        if endpoint != ENDPOINT {
            return Err(abi::Error::EmptySlot);
        }
        match self.replies.get(&reply.raw()) {
            None => return Err(abi::Error::EmptySlot),
            Some(Some(_)) => return Err(abi::Error::ReplyInUse),
            Some(None) => {}
        }
        if self.bits != 0 && notification == Some(NOTIFICATION) {
            return Ok(Received {
                badge: std::mem::take(&mut self.bits),
                label: 0,
                words: [0; 4],
                has_capability: false,
                is_signal: true,
            });
        }
        let position = self.queue.pop_front().ok_or(abi::Error::Cancelled)?;
        let Some(sent) = self.messages.get_mut(position) else {
            return Err(abi::Error::Cancelled);
        };
        if sent.waits {
            sent.progress = Progress::Received;
            self.replies.insert(reply.raw(), Some(position));
        } else {
            sent.progress = Progress::Nobody;
        }
        let sent = *sent;
        // As in the kernel, a full slot is no error. The capability does not arrive.
        let mut has_capability = false;
        if let (Some(target), Some(capability)) = (target, sent.message.capability)
            && !self.slots.contains_key(&target.raw())
        {
            self.slots.insert(target.raw(), capability);
            has_capability = true;
        }
        Ok(Received {
            badge: sent.badge,
            label: sent.message.label,
            words: sent.message.words,
            has_capability,
            is_signal: false,
        })
    }

    fn reply_recv(&mut self, receiver: Receiver, answer: Message) -> Result<Received, abi::Error> {
        match self.reply(receiver.reply, answer) {
            Ok(()) | Err(abi::Error::NoCaller) => self.recv(receiver),
            Err(error) => Err(error),
        }
    }

    fn reply(&mut self, reply: SlotName, mut answer: Message) -> Result<(), abi::Error> {
        let caller = self.replies.get_mut(&reply.raw());
        let caller = caller.ok_or(abi::Error::EmptySlot)?;
        if let Some(slot) = answer.capability {
            let capability = self.slots.get(&slot.raw());
            answer.capability = Some(*capability.ok_or(abi::Error::EmptySlot)?);
        }
        let position = caller.take().ok_or(abi::Error::NoCaller)?;
        self.set_progress(position, Progress::Answered(answer));
        Ok(())
    }

    fn signal(&mut self, notification: SlotName) -> Result<(), abi::Error> {
        let capability = self.slots.get(&notification.raw());
        let capability = capability.ok_or(abi::Error::EmptySlot)?;
        match self.capabilities.get_mut(&capability.raw()) {
            Some(Some(count)) => {
                *count += 1;
                Ok(())
            }
            _ => Err(abi::Error::WrongKind),
        }
    }

    fn move_capability(&mut self, from: SlotName, to: SlotName) -> Result<(), abi::Error> {
        let capability = self.slots.get(&from.raw());
        let capability = *capability.ok_or(abi::Error::EmptySlot)?;
        if self.slots.contains_key(&to.raw()) {
            return Err(abi::Error::SlotInUse);
        }
        self.slots.insert(to.raw(), capability);
        self.slots.remove(&from.raw());
        Ok(())
    }

    fn delete(&mut self, slot: SlotName) {
        self.slots.remove(&slot.raw());
    }
}

/// The slots of the clients, and not those of the server.
impl SlotCalls for Kernel {
    fn is_empty(&mut self, slot: SlotName) -> bool {
        !self.exists(slot)
    }

    /// Every client has every capability, so nothing is to be deleted.
    fn delete(&mut self, _slot: SlotName) {}
}
