//! What a server is, and the loop that connects it with the kernel.
//!
//! A server is a `struct` that implements [`Server`]. It makes no system call, so a test
//! can use it on any system, with the [stand-in](crate::stand_in) for the kernel. The
//! [`Loop`] carries out the rules that hold for every server. `docs/design/runtime.md`
//! explains both.

use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

use abi::SlotName;
use protocol::{
    Argument, Badge, Error, Message, ProgramNumber, ThreadNumber, TypedAnswer, TypedRequest,
};

use crate::calls::{Receiver, ServerCalls};
use crate::kernel::Received;

/// A program that answers requests.
///
/// The [stand-in](crate::stand_in) has an example with its test.
pub trait Server {
    /// What clients can ask. [`Either`](crate::either::Either) joins two protocols.
    type Request: TypedRequest;

    /// Carries out a request. Its arguments are valid, as far as that can be seen without
    /// knowing the state of the server.
    ///
    /// **A capability in the request is there only until this returns.** All requests use the
    /// same slot for it. So a server that keeps the request, or wants to use the capability
    /// later, moves it with [`Call::take_capability`]. If it remembered the slot instead, it
    /// could later pass on the capability of another client.
    ///
    /// # Errors
    /// Whatever the page of the protocol says. The client gets the error as its answer.
    fn request(
        &mut self,
        request: Self::Request,
        call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<AnswerTo<Self::Request>>, Error>;

    /// Somebody has signalled. `bits` are those of the Notification, and several signals
    /// can have led to one call.
    fn signal(&mut self, bits: u64, context: &mut Context<'_, Self::Request>) {
        let _ = (bits, context);
    }

    /// The loop has answered the kept request of this program with [`Error::Gone`], because
    /// another message from the program has come. The server can forget the request. Its
    /// [`Kept`] does nothing any more.
    fn given_up(&mut self, client: ProgramNumber) {
        let _ = client;
    }

    /// A Thread has caused a fault. Only the root program hears of that. For all others, a
    /// message with such a badge is wrong, and this answers it with [`Error::NotAllowed`].
    ///
    /// A fault does not end the kept request of the same program.
    fn fault(&mut self, fault: Fault, context: &mut Context<'_, Self::Request>) -> AfterFault {
        let _ = (fault, context);
        AfterFault::Stop
    }
}

/// The answers to requests of the type `R`.
pub type AnswerTo<R> = <R as TypedRequest>::Answer;

/// What a server does with a request that it does not refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome<A> {
    /// It answers now.
    Answer(A),
    /// It answers later, with the [`Kept`] that it has from [`Call::keep`]. If it has not
    /// called that, this is the same as [`Outcome::NoAnswer`].
    Kept,
    /// Nobody waits for the answer any more, for example because the server has ended the
    /// client. If somebody does wait all the same, that one gets [`Error::Gone`]. Otherwise
    /// it would wait for ever, and its Reply would be lost.
    NoAnswer,
}

/// A fault of a Thread, as `docs/spec/messages.md` describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    /// The program to which the Thread belongs.
    pub program: ProgramNumber,
    /// The number of the Thread in it.
    pub thread: ThreadNumber,
    /// The number of the fault, as the processor defines it. 14 is a page fault.
    pub number: u64,
    /// For a page fault, the address that the Thread wanted to use. Otherwise 0.
    pub address: u64,
    /// The error code of the processor, or 0.
    pub code: u64,
    /// Where the Thread would continue.
    pub instruction: u64,
}

/// What happens to a Thread after its fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterFault {
    /// It continues, with the registers that it had.
    Continue,
    /// It is Stopped.
    Stop,
    /// The Thread does not wait any more, for example because the root program has destroyed
    /// it. If it does wait all the same, it is Stopped.
    NoAnswer,
}

impl AfterFault {
    /// Turns the decision into an answer for the kernel, which looks only at whether the
    /// label is 0.
    pub(crate) const fn encode(self) -> Message {
        match self {
            Self::Continue => Message::success([0; 4]),
            Self::Stop => Error::NotAllowed.encode(),
            Self::NoAnswer => Error::Gone.encode(),
        }
    }
}

/// The permission to answer a request later, once. [`Context::answer`] uses it up.
///
/// It names one request and not only a client. So a late answer never reaches a client that
/// is waiting for something else by now.
#[derive(Debug, PartialEq, Eq)]
#[must_use = "the client waits for its answer"]
pub struct Kept {
    /// The index of the Reply to which the client is connected.
    reply: usize,
    /// Which of the requests this is that were kept with this Reply.
    count: u64,
}

/// What a loop knows about a Reply of the server.
#[derive(Clone, Copy, Debug)]
pub struct ReplyState {
    /// Its slot.
    slot: SlotName,
    /// Whose request is kept with it. Without one, the Reply is free, or belongs to the
    /// message that is being handled.
    client: Option<ProgramNumber>,
    /// How many requests have been kept with it, which tells them apart.
    count: u64,
}

impl ReplyState {
    /// Starts with a Reply that is free, in this slot.
    #[must_use]
    pub const fn new(slot: SlotName) -> Self {
        Self {
            slot,
            client: None,
            count: 0,
        }
    }
}

/// All Replies of a server. A request always gets the first one that is free. So those with
/// a kept request are at the front, and nobody has to search behind them.
struct Replies<'a> {
    /// What is known about each.
    states: &'a mut [ReplyState],
    /// How many Replies at the front there are, behind which all are free. The one of the
    /// message that is being handled can lie behind them too.
    front: &'a mut usize,
}

impl Replies<'_> {
    /// Returns the first Reply that is free.
    fn first_free(&mut self) -> Option<usize> {
        // The last ones may have become free since the last message.
        while self
            .front
            .checked_sub(1)
            .is_some_and(|last| !self.is_kept(last))
        {
            *self.front -= 1;
        }
        self.states.iter().position(|state| state.client.is_none())
    }

    /// Returns whether a request is kept with this Reply.
    fn is_kept(&self, index: usize) -> bool {
        let state = self.states.get(index);
        state.is_some_and(|state| state.client.is_some())
    }

    /// Notes that a request is kept. Returns which one it is with this Reply, or `None` if no
    /// other Reply is free.
    fn keep(&mut self, index: usize, client: ProgramNumber) -> Option<u64> {
        // Most of those at the end are free.
        let mut others = self.states.iter().enumerate().rev();
        others.find(|(other, state)| *other != index && state.client.is_none())?;
        let state = self.states.get_mut(index)?;
        state.client = Some(client);
        state.count = state.count.wrapping_add(1);
        *self.front = (*self.front).max(index + 1);
        Some(state.count)
    }

    /// Frees a Reply, whether or not a request is kept with it. Returns its slot.
    fn free(&mut self, index: usize) -> Option<SlotName> {
        let state = self.states.get_mut(index)?;
        state.client = None;
        Some(state.slot)
    }

    /// Returns the Reply with the kept request of this client.
    fn of(&self, client: ProgramNumber) -> Option<usize> {
        let mut kept = self.states.iter().take(*self.front);
        kept.position(|state| state.client == Some(client))
    }
}

/// What a server can do at any time.
pub struct Context<'a, R> {
    /// What carries it out.
    calls: &'a mut dyn ServerCalls,
    /// All Replies.
    replies: Replies<'a>,
    /// Says which answers fit.
    requests: PhantomData<fn(R)>,
}

impl<R: TypedRequest> Context<'_, R> {
    /// Answers a request that the server has kept.
    ///
    /// Returns whether the client has got it. If nobody waits for the answer any more, nothing
    /// happens. If the capability for the answer has disappeared, the client gets
    /// [`Error::Gone`]. A server that hands out something only once, such as a line that
    /// somebody has typed, can then give it to another client.
    pub fn answer(&mut self, kept: Kept, answer: Result<R::Answer, Error>) -> bool {
        let Kept { reply, count } = kept;
        let state = self.replies.states.get(reply);
        let is_right = state.is_some_and(|state| state.count == count && state.client.is_some());
        // Checked first: the Reply can belong to another request by now, and must stay so.
        is_right
            && self
                .replies
                .free(reply)
                .is_some_and(|slot| send(self.calls, slot, encode(answer)))
    }

    /// Signals a client that has asked for that. Returns whether it worked. If not, the
    /// client has taken its Notification back, and the slot is empty now.
    #[must_use = "after a failure, nobody is there to be signalled any more"]
    pub fn signal(&mut self, notification: SlotName) -> bool {
        let worked = self.calls.signal(notification).is_ok();
        if !worked {
            self.calls.delete(notification);
        }
        worked
    }

    /// Deletes a capability that the server does not need any more.
    pub fn delete(&mut self, slot: SlotName) {
        self.calls.delete(slot);
    }

    /// Answers the kept request of this client with [`Error::Gone`]. Returns whether there
    /// was one.
    fn give_up(&mut self, client: ProgramNumber) -> bool {
        let kept = self.replies.of(client);
        let Some(slot) = kept.and_then(|reply| self.replies.free(reply)) else {
            return false;
        };
        send(self.calls, slot, Error::Gone.encode());
        true
    }
}

/// What a server can do while it handles a request, in addition to all that a [`Context`]
/// allows.
pub struct Call<'a, R> {
    /// What it can do at any time.
    context: Context<'a, R>,
    /// Who asks.
    client: ProgramNumber,
    /// The index of the Reply that belongs to the request.
    reply: usize,
    /// Where the capability of the request is, until the server takes it.
    arrived: Option<SlotName>,
}

impl<'a, R> Deref for Call<'a, R> {
    type Target = Context<'a, R>;

    fn deref(&self) -> &Self::Target {
        &self.context
    }
}

impl<R> DerefMut for Call<'_, R> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.context
    }
}

impl<R: TypedRequest> Call<'_, R> {
    /// Returns the program that asks. The number comes from the kernel, so nobody can fake
    /// it.
    #[must_use]
    pub const fn client(&self) -> ProgramNumber {
        self.client
    }

    /// Keeps the request, so that the server can answer it later. The server then returns
    /// [`Outcome::Kept`]. If it returns something else, the client gets that at once, and
    /// the [`Kept`] does nothing.
    ///
    /// The server must not lose the [`Kept`]. Without it, only another message of the same
    /// program frees the Reply, and that never comes if the program has ended. So the server
    /// must also ask to be told when the client ends, before it keeps anything, and answer
    /// the request then.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if no other Reply is free. Without one, the server could not
    /// even refuse the next request.
    pub fn keep(&mut self) -> Result<Kept, Error> {
        let (reply, client) = (self.reply, self.client);
        let count = self.context.replies.keep(reply, client);
        let count = count.ok_or(Error::LimitReached)?;
        Ok(Kept { reply, count })
    }

    /// Answers the request now, and returns whether the client has got it, as
    /// [`Context::answer`] does. The server then returns [`Outcome::NoAnswer`].
    ///
    /// Unlike [`keep`](Self::keep), this needs no other Reply. So it works also while as many
    /// requests are kept as possible.
    pub fn answer_now(&mut self, answer: Result<R::Answer, Error>) -> bool {
        let slot = self.context.replies.free(self.reply);
        slot.is_some_and(|slot| send(self.context.calls, slot, encode(answer)))
    }

    /// Moves the capability of the request to the slot `to`, and deletes what was there. A
    /// capability that the server does not take is deleted after the request.
    ///
    /// # Errors
    /// [`Error::InvalidArgument`] with [`Argument::Capability`] if none has arrived, or if
    /// the client has already taken it back.
    pub fn take_capability(&mut self, to: SlotName) -> Result<(), Error> {
        let from = self.arrived.ok_or(NO_CAPABILITY)?;
        self.calls.delete(to);
        self.calls
            .move_capability(from, to)
            .map_err(|_| NO_CAPABILITY)?;
        self.arrived = None;
        Ok(())
    }

    /// Does the same with a Notification at which the client wants to be signalled, and
    /// signals it once. That is the signal at the start which the protocol demands. It also
    /// shows whether this is a Notification that the server can signal.
    ///
    /// # Errors
    /// As for [`take_capability`](Self::take_capability), and also if the server cannot
    /// signal it. Then the capability that was in `to` stays there.
    ///
    /// Only a Thread with a higher priority than the server could take the new one back
    /// between the signal and the move. Then both are gone, and `to` is empty.
    pub fn take_notification(&mut self, to: SlotName) -> Result<(), Error> {
        let from = self.arrived.ok_or(NO_CAPABILITY)?;
        self.try_notification_at(from)?;
        self.take_capability(to)
    }

    /// Signals the Notification that has arrived, and leaves it where it is. A server that will
    /// refuse the request for another reason calls this first, because a wrong capability counts
    /// before most others.
    ///
    /// # Errors
    /// [`Error::InvalidArgument`] with [`Argument::Capability`] if none has arrived, or if the
    /// server cannot signal it.
    pub fn try_notification(&mut self) -> Result<(), Error> {
        self.try_notification_at(self.arrived.ok_or(NO_CAPABILITY)?)
    }

    /// Signals the Notification in this slot.
    fn try_notification_at(&mut self, slot: SlotName) -> Result<(), Error> {
        self.calls.signal(slot).map_err(|_| NO_CAPABILITY)
    }
}

/// The capability of a request is missing or wrong.
const NO_CAPABILITY: Error = Error::InvalidArgument(Argument::Capability);

/// Turns the decision of a server into a message.
fn encode<A: TypedAnswer>(answer: Result<A, Error>) -> Message {
    answer.map_or_else(Error::encode, |answer| answer.encode())
}

/// Answers whoever is connected to a Reply. The client always gets an answer, if there still
/// is one: if this one cannot be sent, because its capability has disappeared, it is
/// [`Error::Gone`]. Returns whether somebody has got this answer.
fn send(calls: &mut dyn ServerCalls, reply: SlotName, answer: Message) -> bool {
    match calls.reply(reply, answer) {
        Ok(()) => true,
        // Without a caller, nobody misses the answer.
        Err(abi::Error::NoCaller) => false,
        Err(_) => {
            let _ = calls.reply(reply, Error::Gone.encode());
            false
        }
    }
}

/// The slots of a server.
#[derive(Clone, Copy, Debug)]
pub struct Slots<const REPLIES: usize> {
    /// The Endpoint, with the Read right.
    pub endpoint: SlotName,
    /// The Replies, all different. One always stays free, so the server can keep one request
    /// less than it has Replies. With a single one, it cannot keep any.
    pub replies: [SlotName; REPLIES],
    /// The Notification whose signals the server gets, with the Read right.
    pub notification: Option<SlotName>,
    /// An empty slot for capabilities that arrive. A server whose requests carry none leaves
    /// it out. Then the kernel does not deliver any.
    pub target: Option<SlotName>,
}

/// Receives messages and signals for a [`Server`], passes them on, and sends its answers.
///
/// # Examples
/// ```no_run
/// use abi::SlotName;
/// use runtime::calls::SystemCalls;
/// use runtime::example::ExampleServer;
/// use runtime::server::{Loop, Slots};
///
/// let slots = Slots {
///     endpoint: SlotName::own(10),
///     replies: [SlotName::own(11)],
///     notification: None,
///     target: None,
/// };
/// let mut server = ExampleServer::<100>::new();
/// let error = Loop::new(slots).run(&mut server, &mut SystemCalls);
/// panic!("the Endpoint is gone: {error:?}");
/// ```
#[derive(Debug)]
pub struct Loop<const REPLIES: usize> {
    /// All Replies.
    replies: [ReplyState; REPLIES],
    /// Everything else.
    core: Core,
}

impl<const REPLIES: usize> Loop<REPLIES> {
    /// A server without a Reply does not compile.
    #[must_use]
    pub fn new(slots: Slots<REPLIES>) -> Self {
        const { assert!(REPLIES > 0, "a server needs a Reply to answer") };
        let Slots {
            endpoint,
            replies,
            notification,
            target,
        } = slots;
        Self {
            replies: replies.map(ReplyState::new),
            core: Core::new(endpoint, notification, target),
        }
    }

    /// Serves until the server cannot receive any more, and returns the error of the kernel.
    /// All answers have been sent then, apart from those to kept requests.
    ///
    /// Called again, it goes on where it has stopped.
    pub fn run<S: Server>(&mut self, server: &mut S, calls: &mut impl ServerCalls) -> abi::Error {
        self.core.run(&mut self.replies, server, calls)
    }
}

/// The same as [`Loop`], for a server that knows only when it starts how many Replies it
/// needs. It keeps what it knows about them in memory from its caller.
///
/// # Examples
/// ```no_run
/// use abi::SlotName;
/// use runtime::calls::SystemCalls;
/// use runtime::example::ExampleServer;
/// use runtime::server::{LargeLoop, ReplyState};
///
/// let mut replies = [ReplyState::new(SlotName::own(11)); 1];
/// let mut server = ExampleServer::<100>::new();
/// let server_loop = LargeLoop::new(SlotName::own(10), &mut replies, None, None);
/// let error = server_loop
///     .expect("a Reply")
///     .run(&mut server, &mut SystemCalls);
/// panic!("the Endpoint is gone: {error:?}");
/// ```
#[derive(Debug)]
pub struct LargeLoop<'a> {
    /// All Replies.
    replies: &'a mut [ReplyState],
    /// Everything else.
    core: Core,
}

impl<'a> LargeLoop<'a> {
    /// The arguments have the same meaning as the fields of [`Slots`]. Returns `None` without
    /// a Reply.
    #[must_use]
    pub fn new(
        endpoint: SlotName,
        replies: &'a mut [ReplyState],
        notification: Option<SlotName>,
        target: Option<SlotName>,
    ) -> Option<Self> {
        (!replies.is_empty()).then(|| Self {
            replies,
            core: Core::new(endpoint, notification, target),
        })
    }

    /// Does the same as [`Loop::run`].
    pub fn run<S: Server>(&mut self, server: &mut S, calls: &mut impl ServerCalls) -> abi::Error {
        self.core.run(self.replies, server, calls)
    }
}

/// What both loops have in common: everything but the space for the Replies.
#[derive(Debug)]
struct Core {
    /// What the server names each time it waits, apart from the Reply.
    endpoint: SlotName,
    /// As above.
    notification: Option<SlotName>,
    /// As above.
    target: Option<SlotName>,
    /// The number for [`Replies::front`].
    front: usize,
    /// The answer to the last message, with the index of its Reply. It is sent with the next
    /// call.
    answer: Option<(usize, Message)>,
    /// The capability of the last message, if the server has not taken it.
    arrived: Option<SlotName>,
}

impl Core {
    /// Starts before the first message.
    const fn new(
        endpoint: SlotName,
        notification: Option<SlotName>,
        target: Option<SlotName>,
    ) -> Self {
        Self {
            endpoint,
            notification,
            target,
            front: 0,
            answer: None,
            arrived: None,
        }
    }

    /// Carries out [`Loop::run`] with these Replies, which are the same ones each time.
    fn run<S: Server>(
        &mut self,
        replies: &mut [ReplyState],
        server: &mut S,
        calls: &mut impl ServerCalls,
    ) -> abi::Error {
        loop {
            match self.receive(replies, calls) {
                Ok((reply, received)) => self.handle(replies, server, calls, reply, received),
                Err(error) => return error,
            }
        }
    }

    /// Sends the last answer and waits. Returns the index of the Reply that belongs to the
    /// message.
    ///
    /// # Errors
    /// Whatever the kernel returns.
    fn receive(
        &mut self,
        states: &mut [ReplyState],
        calls: &mut dyn ServerCalls,
    ) -> Result<(usize, Received), abi::Error> {
        let answer = self.answer.take();
        let arrived = self.arrived.take();
        let mut replies = Replies {
            states,
            front: &mut self.front,
        };
        // Both exist, because `keep` leaves one free.
        let index = match answer {
            Some((index, _)) => index,
            None => replies.first_free().ok_or(abi::Error::ReplyInUse)?,
        };
        let state = states.get(index).ok_or(abi::Error::ReplyInUse)?;
        let reply = state.slot;
        let receiver = Receiver {
            endpoint: self.endpoint,
            reply,
            target: self.target,
            notification: self.notification,
        };

        let result = match answer {
            // The usual case needs only one call.
            Some((_, answer)) if arrived.is_none() && answer.capability.is_none() => {
                let result = calls.reply_recv(receiver, answer);
                if result.is_err_and(|error| error != abi::Error::Cancelled) {
                    // The kernel has refused both parts, but the client still waits.
                    send(calls, reply, answer);
                }
                result
            }
            // `reply_recv` would not say which of the two parts has failed. And the answer
            // may pass on the capability that has arrived, which must then be deleted before
            // the next one comes.
            _ => {
                if let Some((_, answer)) = answer {
                    send(calls, reply, answer);
                }
                if let Some(slot) = arrived {
                    calls.delete(slot);
                }
                calls.recv(receiver)
            }
        };
        result.map(|received| (index, received))
    }

    /// Passes a message or a signal to the server, and stores the answer.
    fn handle<S: Server>(
        &mut self,
        states: &mut [ReplyState],
        server: &mut S,
        calls: &mut dyn ServerCalls,
        reply: usize,
        received: Received,
    ) {
        let mut context = Context {
            calls,
            replies: Replies {
                states,
                front: &mut self.front,
            },
            requests: PhantomData,
        };
        if received.is_signal {
            server.signal(received.badge, &mut context);
            return;
        }
        self.arrived = self.target.filter(|_| received.has_capability);
        let message = Message {
            label: received.label,
            words: received.words,
            capability: self.arrived,
        };
        let answer = match Badge::from_raw(received.badge) {
            Some(Badge::Request(client)) => {
                // A program has one Thread, so nobody waits for the older request any more.
                if context.give_up(client) {
                    server.given_up(client);
                }
                let mut call = Call {
                    context,
                    client,
                    reply,
                    arrived: self.arrived,
                };
                let outcome = S::Request::decode(&message)
                    .and_then(|request| server.request(request, &mut call));
                self.arrived = call.arrived;
                context = call.context;
                match outcome {
                    Ok(Outcome::Answer(answer)) => answer.encode(),
                    Ok(Outcome::Kept) if context.replies.is_kept(reply) => return,
                    Ok(Outcome::Kept | Outcome::NoAnswer) => Error::Gone.encode(),
                    Err(error) => error.encode(),
                }
            }
            Some(Badge::Fault { program, thread }) if message.label == abi::FAULT => {
                let [number, address, code, instruction] = message.words;
                let fault = Fault {
                    program,
                    thread,
                    number,
                    address,
                    code,
                    instruction,
                };
                server.fault(fault, &mut context).encode()
            }
            // The root program gives nobody such a badge, or lets nobody send with it.
            _ => Error::NotAllowed.encode(),
        };
        // The server can have kept the request and then refused it.
        context.replies.free(reply);
        self.answer = Some((reply, answer));
    }
}
