//! Messages, signals and faults: who waits where, and how a wait ends.
//!
//! `docs/spec/messages.md` specifies them, and `docs/design/messages.md` explains
//! what is kept where. A message stays in the saved registers of its sender. Only
//! what the registers do not hold has fields of its own:
//!
//! | Bytes of a Thread | Hold |
//! |---|---|
//! | 272, 280 | The next and the previous Thread, also in the queues here |
//! | 488 | The Endpoint or Notification where it waits, or the Endpoint through which the message came whose answer it awaits |
//! | 496 | The Reply whose answer it awaits, or with which it waits to receive |
//! | 504 | The badge of its message |
//! | 512 to 543 | The four words of the message about its fault |
//! | 544 | The Notification that it uses while it waits to receive |
//!
//! | Bytes | Of an Endpoint | Of a Notification | Of a Reply |
//! |---|---|---|---|
//! | 0 to 47 | Zero while it lives | Zero while it lives | Zero |
//! | 48 | The first waiting Thread | The first waiting Thread, or its receiver | Its Thread |
//! | 56 | The first caller while it lives | The bits while it lives | The server that works on its [`request`] |
//!
//! Addresses are stored plus 1, and 0 means none. The rules 16 to 18 of the
//! invariants say how all of this fits together.
//!
//! The **callers** of an Endpoint are the Threads that wait for the answer to a message
//! that came through it, also about a fault. They are in a second ring, so that they
//! can be woken when the Endpoint dies. When it starts to die, they move to the end of
//! its queue, because the header of a dying object needs byte 56.
//!
//! The **receiver** of a Notification is a Thread that waits for a message and has
//! named the Notification too, so that a signal also ends its wait. It is in the
//! queue of the Endpoint, and there is at most one. Its state tells it apart from a
//! Thread in the queue of the Notification: `Receiving`, not `AwaitingSignal`.

use abi::{Error, SlotName};

use crate::addr::{PhysAddr, SizeBits};
use crate::cap::{Cap, Rights};
use crate::machine::RegisterFormat;
use crate::mem::Window;
use crate::ops::Core;
use crate::request;
use crate::ring;
use crate::slot::{SlotAddr, decode_address, encode_address};
use crate::thread::{
    NEXT, PREVIOUS, Scheduler, State, load_register, load_state, store_link, store_register,
    store_state,
};

/// Where in a Thread the object is at which it waits, or whose caller it is.
const PLACE: u64 = 488;
/// Where its Reply is.
const REPLY: u64 = 496;
/// Where the badge of its message is.
const BADGE: u64 = 504;
/// Where the words about its fault are.
const WORD_OFFSETS: [u64; 4] = [512, 520, 528, 536];
/// Where the Notification is whose receiver it is.
const NOTIFICATION: u64 = 544;

/// Where an Endpoint or Notification remembers its first waiting Thread, a
/// Notification its receiver, and a Reply its Thread. The header of a dying object has
/// its `position` there, so a Thread can leave a dying object in the same way as a live
/// one.
pub(crate) const WAITING: u64 = 48;
/// Where a Notification has its bits.
const BITS: u64 = 56;
/// Where a live Endpoint remembers its first caller.
const CALLERS: u64 = 56;

/// What a Thread waits for, and what the kernel keeps for it until then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Wait {
    /// What the Thread does. [`State::Stopped`] if it does not wait.
    pub state: State,
    /// The Endpoint or Notification in whose queue it is, or the Endpoint whose caller
    /// it is.
    pub place: Option<PhysAddr>,
    /// The Reply whose answer it awaits, or with which it waits to receive.
    pub reply: Option<PhysAddr>,
    /// The badge that the receiver of its message gets.
    pub badge: u64,
    /// The words of the message about its fault.
    pub words: [u64; 4],
    /// The Notification whose signals also end the wait, if it waits to receive.
    pub notification: Option<PhysAddr>,
}

impl Wait {
    /// It waits for nothing.
    pub(crate) const NONE: Self = Self {
        state: State::Stopped,
        place: None,
        reply: None,
        badge: 0,
        words: [0; 4],
        notification: None,
    };
}

/// Reads what a Thread waits for.
pub(crate) fn load_wait(mem: &Window, thread: PhysAddr) -> Wait {
    let raw = load_raw_wait(mem, thread);
    Wait {
        state: load_state(mem, thread),
        place: decode_address(raw.place, SizeBits::SMALL_OBJECT),
        reply: decode_address(raw.reply, SizeBits::SMALL_OBJECT),
        badge: raw.badge,
        words: raw.words,
        notification: decode_address(raw.notification, SizeBits::SMALL_OBJECT),
    }
}

/// Changes the state of a Thread and what it waits for, but no link.
fn store_wait(mem: &mut Window, thread: PhysAddr, wait: Wait) {
    store_state(mem, thread, wait.state);
    mem.write_word(thread.plus(PLACE), encode_address(wait.place));
    store_reply(mem, thread, wait.reply);
    mem.write_word(thread.plus(BADGE), wait.badge);
    for (offset, word) in WORD_OFFSETS.into_iter().zip(wait.words) {
        mem.write_word(thread.plus(offset), word);
    }
    store_notification(mem, thread, wait.notification);
}

/// Changes which Reply a Thread names, and nothing else.
fn store_reply(mem: &mut Window, thread: PhysAddr, reply: Option<PhysAddr>) {
    mem.write_word(thread.plus(REPLY), encode_address(reply));
}

/// Changes which Notification a Thread names as its receiver, and nothing else.
fn store_notification(mem: &mut Window, thread: PhysAddr, notification: Option<PhysAddr>) {
    mem.write_word(thread.plus(NOTIFICATION), encode_address(notification));
}

/// The fields about waiting, as they are stored. For `check_all`, which must not
/// stop at a wrong value.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawWait {
    /// The address of the object where the Thread waits plus 1, or 0 for none.
    pub place: u64,
    /// The address of its Reply plus 1, or 0 for none.
    pub reply: u64,
    /// The badge of its message.
    pub badge: u64,
    /// The words of the message about its fault.
    pub words: [u64; 4],
    /// The address of the Notification whose receiver it is plus 1, or 0 for none.
    pub notification: u64,
}

/// Reads the fields about waiting.
pub(crate) fn load_raw_wait(mem: &Window, thread: PhysAddr) -> RawWait {
    let mut words = [0; 4];
    for (offset, word) in WORD_OFFSETS.into_iter().zip(&mut words) {
        *word = mem.read_word(thread.plus(offset));
    }
    RawWait {
        place: mem.read_word(thread.plus(PLACE)),
        reply: mem.read_word(thread.plus(REPLY)),
        badge: mem.read_word(thread.plus(BADGE)),
        words,
        notification: mem.read_word(thread.plus(NOTIFICATION)),
    }
}

/// Reads the first Thread that waits at an Endpoint or Notification, the receiver of
/// a Notification, or the Thread of a Reply, as it is stored.
pub(crate) fn load_raw_waiting(mem: &Window, object: PhysAddr) -> u64 {
    mem.read_word(object.plus(WAITING))
}

/// Returns the first Thread that waits at an Endpoint or Notification, the receiver
/// of a Notification, or the Thread of a Reply.
pub(crate) fn load_waiting(mem: &Window, object: PhysAddr) -> Option<PhysAddr> {
    decode_address(load_raw_waiting(mem, object), SizeBits::THREAD)
}

/// Reports whether a Notification has a receiver. Then nobody is in its queue.
pub(crate) fn has_receiver(mem: &Window, notification: PhysAddr) -> bool {
    match load_waiting(mem, notification) {
        Some(thread) => load_state(mem, thread) == State::Receiving,
        None => false,
    }
}

/// Changes what [`load_waiting`] returns, and nothing else.
fn store_waiting(mem: &mut Window, object: PhysAddr, thread: Option<PhysAddr>) {
    mem.write_word(object.plus(WAITING), encode_address(thread));
}

/// Reads the bits of a live Notification.
pub(crate) fn load_bits(mem: &Window, notification: PhysAddr) -> u64 {
    mem.read_word(notification.plus(BITS))
}

/// Changes the bits of a live Notification.
pub(crate) fn store_bits(mem: &mut Window, notification: PhysAddr, bits: u64) {
    mem.write_word(notification.plus(BITS), bits);
}

/// Returns the first caller of a live Endpoint. The others are in the same ring.
pub(crate) fn load_callers(mem: &Window, endpoint: PhysAddr) -> Option<PhysAddr> {
    load_first(mem, endpoint.plus(CALLERS))
}

/// Returns the word that names the first Thread of the ring where a Thread in this
/// state is, at this Endpoint or Notification. Only the callers of a live Endpoint
/// have a ring of their own.
fn ring_of(mem: &Window, object: PhysAddr, state: State) -> PhysAddr {
    let is_caller = matches!(state, State::AwaitingAnswer | State::AwaitingFaultAnswer);
    // The first byte is the kind of capability in a slot. The header of a dying object
    // is not empty.
    let is_live = mem.read_byte(object) == 0;
    if is_caller && is_live {
        object.plus(CALLERS)
    } else {
        object.plus(WAITING)
    }
}

/// Returns the first Thread of a ring. `ring` is the word that names it.
fn load_first(mem: &Window, ring: PhysAddr) -> Option<PhysAddr> {
    decode_address(mem.read_word(ring), SizeBits::THREAD)
}

/// Changes what [`load_first`] returns, and nothing else.
fn store_first(mem: &mut Window, ring: PhysAddr, thread: Option<PhysAddr>) {
    mem.write_word(ring, encode_address(thread));
}

/// Adds a Thread at the end of a queue or list of callers. It must not be in any.
fn join_ring(mem: &mut Window, ring: PhysAddr, thread: PhysAddr) {
    let first = load_first(mem, ring);
    ring::insert(mem, first, thread);
    if first.is_none() {
        store_first(mem, ring, Some(thread));
    }
}

/// Puts the callers of an Endpoint, which is about to die, at the end of its queue.
/// Its last word is free then. This takes the same time for any number of Threads.
pub(crate) fn move_callers(mem: &mut Window, endpoint: PhysAddr) {
    let Some(caller) = load_callers(mem, endpoint) else {
        return;
    };
    if let Some(first) = load_waiting(mem, endpoint) {
        let last = ring::neighbour(mem, first, PREVIOUS);
        let last_caller = ring::neighbour(mem, caller, PREVIOUS);
        store_link(mem, last, NEXT, Some(caller));
        store_link(mem, caller, PREVIOUS, Some(last));
        store_link(mem, last_caller, NEXT, Some(first));
        store_link(mem, first, PREVIOUS, Some(last_caller));
    } else {
        store_waiting(mem, endpoint, Some(caller));
    }
    store_first(mem, endpoint.plus(CALLERS), None);
}

/// Takes a Thread out of the queue or list of callers where it is, and clears its
/// links. The others keep their order.
fn leave_ring(mem: &mut Window, ring: PhysAddr, thread: PhysAddr) {
    let first = load_first(mem, ring);
    let first = ring::remove(mem, first, thread);
    store_first(mem, ring, first);
}

/// Makes a Thread wait, in every place that `wait` names. The current Thread is not
/// current any more then.
///
/// It is Stopped in between, so it is never in a queue while it is Running, and
/// never in two queues. If it works on a request, it goes on with that.
pub(crate) fn start_wait(mem: &mut Window, threads: &mut Scheduler, thread: PhysAddr, wait: Wait) {
    threads.pause(mem, thread);
    store_wait(mem, thread, wait);
    if let Some(reply) = wait.reply {
        store_waiting(mem, reply, Some(thread));
    }
    if let Some(notification) = wait.notification {
        store_waiting(mem, notification, Some(thread));
    }
    if let Some(place) = wait.place {
        let ring = ring_of(mem, place, wait.state);
        join_ring(mem, ring, thread);
    }
}

/// Takes a Thread out of whatever it waits for, and leaves it Stopped. Its Reply and
/// the Notification whose receiver it is are free then. If it waited for an answer, the
/// request is over for the server. No register changes. Returns what it was waiting for.
///
/// This is the only way out of any wait, so no server goes on with the request of a Thread
/// that does not wait any more.
pub(crate) fn leave_wait(mem: &mut Window, threads: &mut Scheduler, thread: PhysAddr) -> Wait {
    request::end_of(mem, threads, thread);
    let wait = load_wait(mem, thread);
    if let Some(place) = wait.place {
        let ring = ring_of(mem, place, wait.state);
        leave_ring(mem, ring, thread);
    }
    if let Some(reply) = wait.reply {
        store_waiting(mem, reply, None);
    }
    if let Some(notification) = wait.notification {
        store_waiting(mem, notification, None);
    }
    store_wait(mem, thread, Wait::NONE);
    wait
}

/// Ends the wait of a Thread early, and leaves it Stopped. Returns `true` if it
/// waited in a call. That call then has an error as its result. After a fault no
/// register changes, because the Thread may still need all of them.
pub(crate) fn end_wait(mem: &mut Window, threads: &mut Scheduler, thread: PhysAddr) -> bool {
    let error = match leave_wait(mem, threads, thread).state {
        State::Sending | State::Calling | State::Receiving | State::AwaitingSignal => {
            Error::Cancelled
        }
        State::AwaitingAnswer => Error::NoReply,
        State::Faulting | State::AwaitingFaultAnswer => return false,
        // These wait for nothing.
        State::Stopped | State::Ready | State::Running => return false,
    };
    store_register(mem, thread, threads.result(), error.number());
    true
}

/// Ends the wait of a Thread because what it waits for is gone. If it waited in a
/// call, that returns with an error. After a fault, the Thread is Stopped.
pub(crate) fn cancel(mem: &mut Window, threads: &mut Scheduler, thread: PhysAddr) {
    if end_wait(mem, threads, thread) {
        threads.make_ready(mem, thread);
    } else {
        // It can have been a server itself, and that request is over now.
        threads.stop(mem, thread);
    }
}

/// Lets a dying Reply and its Thread forget each other. If the Thread waits for the
/// answer, none will come any more. If it waits to receive, it goes on without a
/// Reply.
pub(crate) fn forget_reply(mem: &mut Window, threads: &mut Scheduler, reply: PhysAddr) {
    let Some(thread) = load_waiting(mem, reply) else {
        return;
    };
    if load_state(mem, thread) == State::Receiving {
        store_reply(mem, thread, None);
        store_waiting(mem, reply, None);
    } else {
        cancel(mem, threads, thread);
    }
}

/// Lets a Notification that is finished and its receiver, if it has one, forget each
/// other. The receiver goes on waiting for messages alone. Nobody is in the queue of
/// the Notification.
pub(crate) fn forget_receiver(mem: &mut Window, notification: PhysAddr) {
    if let Some(thread) = load_waiting(mem, notification) {
        store_notification(mem, thread, None);
        store_waiting(mem, notification, None);
    }
}

/// Lets a call that receives return these bits of a Notification instead of a
/// message. The parts of a message are 0, so that nothing old looks like one.
fn store_signal(mem: &mut Window, thread: PhysAddr, format: &RegisterFormat, bits: u64) {
    store_register(mem, thread, format.number, 0);
    store_register(mem, thread, format.badge, bits);
    store_register(mem, thread, format.label, 0);
    for position in format.words {
        store_register(mem, thread, position, 0);
    }
    store_register(mem, thread, format.capability, 0);
    store_register(mem, thread, format.arrived, abi::arrived::SIGNAL);
}

/// The calls that pass messages and signals, and faults. They work for the current
/// Thread, and read the message and the slot names from its saved registers. If it
/// has to wait, no Thread is current afterwards.
///
/// The caller has looked up the slots already: exactly those that the registers
/// name. A `with_capability` of `None` means that the register for it holds 0. If it
/// held a name, the message would carry that capability without the checks here.
///
/// Without a current Thread, every call fails with `EmptySlot`, as [`Core::find`]
/// does.
impl Core {
    /// Passes the message of the current Thread to the first one that receives at
    /// the Endpoint, or waits for one. `with_capability` is the slot that the
    /// message names, if it names one.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `endpoint` does not hold an
    /// Endpoint, `MissingRight` without the Write right, `EmptySlot` or
    /// `CannotCopy` for `with_capability`, `MissingRight` if there is one and the
    /// Endpoint's capability lacks the Extra right.
    pub fn send(
        &mut self,
        endpoint: SlotAddr,
        with_capability: Option<SlotAddr>,
    ) -> Result<(), Error> {
        self.send_and(State::Sending, endpoint, with_capability)
    }

    /// Does the same as [`Core::send`], and then waits for the answer.
    ///
    /// # Errors
    /// As [`Core::send`]. Also `NoReply` if the receiver has passed no Reply. The
    /// message has arrived then.
    pub fn call(
        &mut self,
        endpoint: SlotAddr,
        with_capability: Option<SlotAddr>,
    ) -> Result<(), Error> {
        self.send_and(State::Calling, endpoint, with_capability)
    }

    /// Receives the first message that waits at the Endpoint, or waits for one. If
    /// it comes from a `call` or a fault, `reply` is connected to its sender.
    ///
    /// With a `notification`, signals count too, and those that are there already come
    /// before any message. A signal leaves the Reply as it is.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `endpoint` does not hold an
    /// Endpoint, `MissingRight` without the Read right, `EmptySlot` or `WrongKind`
    /// if `reply` does not hold a Reply, `ReplyInUse` if a Thread uses it, `EmptySlot`
    /// or `WrongKind` if `notification` does not hold a Notification, `MissingRight`
    /// without the Read right, `NotificationInUse` if a Thread waits there or is its
    /// receiver.
    pub fn recv(
        &mut self,
        endpoint: SlotAddr,
        reply: Option<SlotAddr>,
        notification: Option<SlotAddr>,
    ) -> Result<(), Error> {
        let receiver = self.current().ok_or(Error::EmptySlot)?;
        let endpoint = self.endpoint_to_receive(endpoint)?;
        let reply = match reply {
            Some(slot) => Some(self.reply_object(slot)?),
            None => None,
        };
        if let Some(reply) = reply
            && load_waiting(self.mem(), reply).is_some()
        {
            return Err(Error::ReplyInUse);
        }
        let notification = self.notification_to_receive(notification)?;
        self.receive(receiver, endpoint, reply, notification);
        Ok(())
    }

    /// Answers the caller that is connected to a Reply, which is free then. Never
    /// waits.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `reply` does not hold a Reply,
    /// `EmptySlot` or `CannotCopy` for `with_capability`, `NoCaller`.
    pub fn reply(
        &mut self,
        reply: SlotAddr,
        with_capability: Option<SlotAddr>,
    ) -> Result<(), Error> {
        let sender = self.current().ok_or(Error::EmptySlot)?;
        let reply = self.reply_object(reply)?;
        self.ensure_can_send(with_capability)?;
        match self.caller(reply) {
            Ok(Some(caller)) => {
                self.answer(sender, caller);
                Ok(())
            }
            // A Thread that waits to receive has not asked anything.
            Ok(None) | Err(_) => Err(Error::NoCaller),
        }
    }

    /// Answers the caller of a Reply, if there is one, and then receives with the
    /// same Reply. The caller gets its answer also if a signal is there already.
    ///
    /// # Errors
    /// First those that [`Core::recv`] has for `endpoint`. Then those that
    /// [`Core::reply`] has, but `ReplyInUse` instead of `NoCaller`, and only if a
    /// Thread waits to receive with this Reply. Last those that [`Core::recv`] has for
    /// `notification`.
    pub fn reply_recv(
        &mut self,
        endpoint: SlotAddr,
        reply: SlotAddr,
        with_capability: Option<SlotAddr>,
        notification: Option<SlotAddr>,
    ) -> Result<(), Error> {
        let receiver = self.current().ok_or(Error::EmptySlot)?;
        let endpoint = self.endpoint_to_receive(endpoint)?;
        let reply = self.reply_object(reply)?;
        self.ensure_can_send(with_capability)?;
        let caller = self.caller(reply)?;
        let notification = self.notification_to_receive(notification)?;
        if let Some(caller) = caller {
            self.answer(receiver, caller);
        }
        // The answer has only filled an empty slot at most. So the Endpoint, the Reply
        // and the Notification still live, and nobody waits at the last one.
        self.receive(receiver, endpoint, Some(reply), notification);
        Ok(())
    }

    /// Sets the bits of the capability's badge in a Notification, or gives them to
    /// the first Thread that waits there or to its receiver. Never waits.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if the slot does not hold a
    /// Notification, `MissingRight` without the Write right.
    pub fn signal(&mut self, notification: SlotAddr) -> Result<(), Error> {
        self.current().ok_or(Error::EmptySlot)?;
        let (object, rights, badge) = self.notification(notification)?;
        if !rights.write {
            return Err(Error::MissingRight);
        }
        self.raise(object, badge);
        Ok(())
    }

    /// Sets the bits of `badge` in a live Notification, or gives them to the first
    /// Thread that waits there or to its receiver. Interrupts signal in this way too,
    /// so it needs neither a current Thread nor a slot of a program.
    pub(crate) fn raise(&mut self, object: PhysAddr, badge: u64) {
        let bits = if badge == 0 { 1 } else { badge };
        let format = self.machine().registers;
        let (mem, watched) = self.parts();
        if let Some(thread) = load_waiting(mem, object) {
            if leave_wait(mem, &mut watched.threads, thread).state == State::Receiving {
                store_signal(mem, thread, &format, bits);
            } else {
                store_register(mem, thread, format.number, 0);
                store_register(mem, thread, format.badge, bits);
            }
            watched.threads.make_ready(mem, thread);
        } else {
            let old = load_bits(mem, object);
            store_bits(mem, object, old | bits);
        }
    }

    /// Takes all bits that are set in a Notification, or waits until some are.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if the slot does not hold a
    /// Notification, `MissingRight` without the Read right, `NotificationInUse` if it
    /// has a receiver.
    pub fn wait(&mut self, notification: SlotAddr) -> Result<(), Error> {
        let thread = self.current().ok_or(Error::EmptySlot)?;
        let (object, rights, _) = self.notification(notification)?;
        if !rights.read {
            return Err(Error::MissingRight);
        }
        let position = self.machine().registers.badge;
        let (mem, watched) = self.parts();
        if has_receiver(mem, object) {
            return Err(Error::NotificationInUse);
        }
        let bits = load_bits(mem, object);
        if bits == 0 {
            let wait = Wait {
                state: State::AwaitingSignal,
                place: Some(object),
                ..Wait::NONE
            };
            start_wait(mem, &mut watched.threads, thread, wait);
        } else {
            store_bits(mem, object, 0);
            store_register(mem, thread, position, bits);
        }
        Ok(())
    }

    /// Reports a fault of the current Thread to the Endpoint in its slot 3, with
    /// these words, and lets it wait for the answer. No Thread is current then.
    ///
    /// Returns `false` if nobody is told, because the slot holds no Endpoint with
    /// the Write right. The Thread is Stopped then. Also returns `false` without a
    /// current Thread.
    pub fn fault(&mut self, words: [u64; 4]) -> bool {
        let Some(thread) = self.current() else {
            return false;
        };
        if let Cap::Endpoint {
            object,
            rights,
            badge,
        } = self.cap(SlotAddr::in_container(thread, 3))
            && rights.write
        {
            let wait = Wait {
                state: State::Faulting,
                place: Some(object),
                badge,
                words,
                ..Wait::NONE
            };
            // Only a `call` can fail here.
            return self.pass_or_wait(thread, object, wait).is_ok();
        }
        let (mem, watched) = self.parts();
        watched.threads.stop(mem, thread);
        false
    }

    /// Checks what `send` and `call` have in common, and carries them out. `state`
    /// says which of the two it is.
    fn send_and(
        &mut self,
        state: State,
        endpoint: SlotAddr,
        with_capability: Option<SlotAddr>,
    ) -> Result<(), Error> {
        let sender = self.current().ok_or(Error::EmptySlot)?;
        let (object, rights, badge) = self.endpoint(endpoint)?;
        if !rights.write {
            return Err(Error::MissingRight);
        }
        self.ensure_can_send(with_capability)?;
        if with_capability.is_some() && !rights.extra {
            return Err(Error::MissingRight);
        }
        let wait = Wait {
            state,
            place: Some(object),
            badge,
            ..Wait::NONE
        };
        self.pass_or_wait(sender, object, wait)
    }

    /// Passes the message of the current Thread `sender` to the first Thread that
    /// receives at the Endpoint. If there is none, `sender` waits as `wait` says.
    ///
    /// # Errors
    /// As [`Core::pass`].
    fn pass_or_wait(
        &mut self,
        sender: PhysAddr,
        endpoint: PhysAddr,
        wait: Wait,
    ) -> Result<(), Error> {
        let (mem, watched) = self.parts();
        match load_waiting(mem, endpoint) {
            Some(receiver) if load_state(mem, receiver) == State::Receiving => {
                let reply = leave_wait(mem, &mut watched.threads, receiver).reply;
                self.pass(sender, wait, receiver, reply)
            }
            _ => {
                start_wait(mem, &mut watched.threads, sender, wait);
                Ok(())
            }
        }
    }

    /// Lets the current Thread `receiver` take the bits that are set in the
    /// Notification, or else the message of the first Thread that sends at the
    /// Endpoint. If there is neither, `receiver` waits. No Thread uses `reply` or
    /// `notification`. In any case, `receiver` is done with the request that it had.
    fn receive(
        &mut self,
        receiver: PhysAddr,
        endpoint: PhysAddr,
        reply: Option<PhysAddr>,
        notification: Option<PhysAddr>,
    ) {
        let format = self.machine().registers;
        let (mem, watched) = self.parts();
        request::end(mem, &mut watched.threads, receiver);
        if let Some(notification) = notification {
            let bits = load_bits(mem, notification);
            if bits != 0 {
                store_bits(mem, notification, 0);
                store_signal(mem, receiver, &format, bits);
                return;
            }
        }
        match load_waiting(mem, endpoint) {
            Some(sender) if load_state(mem, sender) != State::Receiving => {
                let wait = leave_wait(mem, &mut watched.threads, sender);
                if let Err(error) = self.pass(sender, wait, receiver, reply) {
                    // This is the result of the sender's call, not of the receiver's.
                    let (mem, _) = self.parts();
                    store_register(mem, sender, format.number, error.number());
                }
            }
            _ => {
                let wait = Wait {
                    state: State::Receiving,
                    place: Some(endpoint),
                    reply,
                    notification,
                    ..Wait::NONE
                };
                start_wait(mem, &mut watched.threads, receiver, wait);
            }
        }
    }

    /// Passes a message and decides how both Threads go on. One of them is the
    /// current one, and the other has left the queue and is Stopped. `wait` says
    /// how `sender` waited or would have waited. No Thread uses `reply`.
    ///
    /// # Errors
    /// `NoReply` if the sender made a `call` and there is no Reply. That is the
    /// result of its call. It does not wait any more.
    ///
    /// The Endpoint, which `wait` names, is live. So a sender that waits for the answer
    /// becomes one of its callers, and the receiver works on its request.
    fn pass(
        &mut self,
        sender: PhysAddr,
        wait: Wait,
        receiver: PhysAddr,
        reply: Option<PhysAddr>,
    ) -> Result<(), Error> {
        let is_fault = wait.state == State::Faulting;
        let fault = is_fault.then_some(wait.words);
        self.deliver(sender, receiver, wait.badge, fault);
        let (mem, watched) = self.parts();
        let threads = &mut watched.threads;
        if wait.state == State::Sending {
            threads.make_ready(mem, receiver);
            threads.make_ready(mem, sender);
            return Ok(());
        }
        if let Some(reply) = reply {
            request::begin(mem, threads.shares(), receiver, sender, reply);
        }
        threads.make_ready(mem, receiver);
        if reply.is_some() {
            let state = if is_fault {
                State::AwaitingFaultAnswer
            } else {
                State::AwaitingAnswer
            };
            let wait = Wait {
                state,
                place: wait.place,
                reply,
                ..Wait::NONE
            };
            start_wait(mem, threads, sender, wait);
            return Ok(());
        }
        if is_fault {
            // Nobody can answer.
            threads.stop(mem, sender);
            return Ok(());
        }
        threads.make_ready(mem, sender);
        Err(Error::NoReply)
    }

    /// Gives the answer of the current Thread `sender` to `caller`, which waits for
    /// it. Its Reply is free then.
    ///
    /// After a fault, the label says whether the Thread goes on. None of its
    /// registers changes, because it continues in the middle of its code.
    fn answer(&mut self, sender: PhysAddr, caller: PhysAddr) {
        let (mem, watched) = self.parts();
        let goes_on = match leave_wait(mem, &mut watched.threads, caller).state {
            State::AwaitingFaultAnswer => {
                let label = self.machine().registers.label;
                load_register(self.mem(), sender, label) == 0
            }
            _ => {
                self.deliver(sender, caller, 0, None);
                true
            }
        };
        let (mem, watched) = self.parts();
        if goes_on {
            watched.threads.make_ready(mem, caller);
        } else {
            // It can have been a server itself, and that request is over now.
            watched.threads.stop(mem, caller);
        }
    }

    /// Writes a message into the registers of `to`, and copies the capability that
    /// comes with it. This is the only place where a message moves. One of the two
    /// Threads is the current one.
    ///
    /// The message is in the registers of `from`, unless it is about a `fault`.
    /// Then those registers belong to the program that was interrupted, and mean
    /// nothing here.
    fn deliver(&mut self, from: PhysAddr, to: PhysAddr, badge: u64, fault: Option<[u64; 4]>) {
        let format = self.machine().registers;
        let (mem, _) = self.parts();
        let (label, words) = match fault {
            Some(words) => (abi::FAULT, words),
            None => {
                let mut words = [0; 4];
                for (word, position) in words.iter_mut().zip(format.words) {
                    *word = load_register(mem, from, position);
                }
                (load_register(mem, from, format.label), words)
            }
        };
        store_register(mem, to, format.number, 0);
        store_register(mem, to, format.badge, badge);
        store_register(mem, to, format.label, label);
        for (word, position) in words.into_iter().zip(format.words) {
            store_register(mem, to, position, word);
        }
        let has_arrived = fault.is_none() && self.copy_with_message(from, to);
        let arrived = if has_arrived {
            abi::arrived::CAPABILITY
        } else {
            0
        };
        let (mem, _) = self.parts();
        // A server that answers in a loop would send the old capability again.
        store_register(mem, to, format.capability, 0);
        store_register(mem, to, format.arrived, arrived);
    }

    /// Copies the capability that `from` names into the slot that `to` names, each
    /// in its own CapTable. Returns whether one has arrived. If anything is wrong
    /// with either slot, the message arrives without it.
    fn copy_with_message(&mut self, from: PhysAddr, to: PhysAddr) -> bool {
        let format = self.machine().registers;
        let source = load_register(self.mem(), from, format.capability);
        let target = load_register(self.mem(), to, format.target);
        // 0 means none. No table has a slot 0, so it is not found either.
        let source = self.find_for(from, SlotName::from_raw(source));
        let target = self.find_for(to, SlotName::from_raw(target));
        match (source, target) {
            (Ok(source), Ok(target)) => self.copy(source, target, Rights::ALL, 0).is_ok(),
            _ => false,
        }
    }

    /// Returns the Thread that waits for the answer of a Reply, or `None` if no
    /// Thread uses it.
    ///
    /// # Errors
    /// `ReplyInUse` if a Thread waits to receive with it.
    fn caller(&self, reply: PhysAddr) -> Result<Option<PhysAddr>, Error> {
        match load_waiting(self.mem(), reply) {
            Some(thread) if load_state(self.mem(), thread) == State::Receiving => {
                Err(Error::ReplyInUse)
            }
            caller => Ok(caller),
        }
    }

    /// Fails with `EmptySlot` or `CannotCopy` if the message names a slot whose
    /// capability cannot be sent.
    fn ensure_can_send(&self, with_capability: Option<SlotAddr>) -> Result<(), Error> {
        if let Some(slot) = with_capability {
            self.copyable(slot)?;
        }
        Ok(())
    }

    /// Returns the Endpoint that the capability in `slot` names, its rights and its
    /// badge, or `EmptySlot` or `WrongKind`.
    fn endpoint(&self, slot: SlotAddr) -> Result<(PhysAddr, Rights, u64), Error> {
        match self.cap(slot) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::Endpoint {
                object,
                rights,
                badge,
            } => Ok((object, rights, badge)),
            _ => Err(Error::WrongKind),
        }
    }

    /// Returns the Endpoint that the capability in `slot` names, or `EmptySlot`,
    /// `WrongKind`, or `MissingRight` without the Read right.
    fn endpoint_to_receive(&self, slot: SlotAddr) -> Result<PhysAddr, Error> {
        let (object, rights, _) = self.endpoint(slot)?;
        if rights.read {
            Ok(object)
        } else {
            Err(Error::MissingRight)
        }
    }

    /// Returns the Notification that the capability in `slot` names, its rights and
    /// its badge, or `EmptySlot` or `WrongKind`.
    pub(crate) fn notification(&self, slot: SlotAddr) -> Result<(PhysAddr, Rights, u64), Error> {
        match self.cap(slot) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::Notification {
                object,
                rights,
                badge,
            } => Ok((object, rights, badge)),
            _ => Err(Error::WrongKind),
        }
    }

    /// Returns the Notification that a Thread wants to use while it receives, if it
    /// names one. Fails with `EmptySlot`, `WrongKind`, `MissingRight` without the Read
    /// right, or `NotificationInUse` if a Thread waits there or is its receiver.
    fn notification_to_receive(&self, slot: Option<SlotAddr>) -> Result<Option<PhysAddr>, Error> {
        let Some(slot) = slot else {
            return Ok(None);
        };
        let (object, rights, _) = self.notification(slot)?;
        if !rights.read {
            return Err(Error::MissingRight);
        }
        if load_waiting(self.mem(), object).is_some() {
            return Err(Error::NotificationInUse);
        }
        Ok(Some(object))
    }

    /// Returns the Reply that the capability in `slot` names, or `EmptySlot` or
    /// `WrongKind`.
    fn reply_object(&self, slot: SlotAddr) -> Result<PhysAddr, Error> {
        match self.cap(slot) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::Reply { object } => Ok(object),
            _ => Err(Error::WrongKind),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::calls::handle;
    use crate::cap::ObjectType;
    use crate::machine::REGISTERS;
    use crate::mem::testing::with_window;
    use crate::ops::Progress;
    use crate::share::Amount;
    use crate::testing::{Charge, MACHINE, Numbers, Program, SHARES, steps, with_program};
    use crate::thread::{Priority, load_link, load_registers, store_registers};
    use abi::number;

    /// The slots of three Threads with priority 40, which share the first program's
    /// CapTable.
    const CLIENT: u64 = 10;
    const SERVER: u64 = 11;
    const OTHER: u64 = 12;
    /// An Endpoint with every right and no badge.
    const ENDPOINT: u64 = 20;
    /// The same Endpoint with badge 42: with the rights Write and Extra, with Write
    /// alone, and with Read alone.
    const BADGED: u64 = 21;
    const WRITE_ONLY: u64 = 22;
    const READ_ONLY: u64 = 23;
    /// A Notification with every right and no badge.
    const NOTIFICATION: u64 = 24;
    /// The same Notification with badge 6 and Write, and with Read alone.
    const SIGNAL_ONLY: u64 = 25;
    const WAIT_ONLY: u64 = 26;
    /// Two Replies.
    const REPLY_ONE: u64 = 27;
    const REPLY_TWO: u64 = 28;
    /// Two Pages to send.
    const PAGE_ONE: u64 = 30;
    /// Empty slots.
    const EMPTY: u64 = 40;
    /// What all registers hold that a call does not use.
    const FILL: u64 = 0x77;
    /// Where the registers are.
    const F: crate::machine::RegisterFormat = MACHINE.registers;

    /// The registers of a call for messages. 0 for each part that it does not have.
    #[derive(Clone, Copy, Default)]
    struct Call {
        number: u64,
        first: u64,
        label: u64,
        words: [u64; 4],
        capability: u64,
        target: u64,
        reply: u64,
        notification: u64,
    }

    impl Call {
        fn registers(self) -> [u64; REGISTERS] {
            let mut registers = [FILL; REGISTERS];
            registers[F.number] = self.number;
            registers[F.badge] = self.first;
            registers[F.label] = self.label;
            for (position, word) in F.words.into_iter().zip(self.words) {
                registers[position] = word;
            }
            registers[F.capability] = self.capability;
            registers[F.target] = self.target;
            registers[F.reply] = self.reply;
            // No other call reads this one, so it keeps a name that nothing has.
            if matches!(self.number, number::RECV | number::REPLY_RECV) {
                registers[F.arrived] = self.notification;
            }
            registers
        }
    }

    fn send(first: u64, label: u64) -> Call {
        Call {
            number: number::SEND,
            first,
            label,
            words: [label + 1, label + 2, label + 3, label + 4],
            ..Call::default()
        }
    }

    fn call(first: u64, label: u64) -> Call {
        Call {
            number: number::CALL,
            ..send(first, label)
        }
    }

    fn recv(first: u64, reply: u64) -> Call {
        Call {
            number: number::RECV,
            first,
            reply,
            ..Call::default()
        }
    }

    fn reply(first: u64, label: u64) -> Call {
        Call {
            number: number::REPLY,
            ..send(first, label)
        }
    }

    fn reply_recv(first: u64, reply: u64, label: u64) -> Call {
        Call {
            number: number::REPLY_RECV,
            reply,
            ..send(first, label)
        }
    }

    fn signal(first: u64) -> Call {
        Call {
            number: number::SIGNAL,
            first,
            ..Call::default()
        }
    }

    fn wait(first: u64) -> Call {
        Call {
            number: number::WAIT,
            first,
            ..Call::default()
        }
    }

    /// Runs `test` with the objects that the constants above name. All three
    /// Threads are Ready.
    fn with_threads(test: impl FnOnce(Program)) {
        with_program(|mut program| {
            for index in [CLIENT, SERVER, OTHER] {
                program.make_thread(index, 40);
                program.core.start(program.slot(index)).unwrap();
            }
            program.retype(ObjectType::Endpoint, 1, ENDPOINT);
            program.retype(ObjectType::Notification, 1, NOTIFICATION);
            program.retype(ObjectType::Reply, 2, REPLY_ONE);
            program.retype(ObjectType::Page, 2, PAGE_ONE);
            for (source, target, rights, badge) in [
                (ENDPOINT, BADGED, 6, 42),
                (ENDPOINT, WRITE_ONLY, 2, 42),
                (ENDPOINT, READ_ONLY, 1, 0),
                (NOTIFICATION, SIGNAL_ONLY, 2, 6),
                (NOTIFICATION, WAIT_ONLY, 1, 0),
            ] {
                let (source, target) = (program.slot(source), program.slot(target));
                let rights = Rights::from_bits(rights);
                program.core.copy(source, target, rights, badge).unwrap();
            }
            program.check_rules();
            test(program);
        });
    }

    /// Makes a Ready Thread the current one. All have priority 40 before and after.
    fn switch_to(program: &mut Program, index: u64) {
        let thread = program.object(index);
        let slot = program.slot(index);
        if program.core.current() != Some(thread) {
            assert_eq!(state(program, index), State::Ready);
            program.core.set_priority(slot, Priority::HIGHEST).unwrap();
            assert_eq!(program.core.schedule(), Some(thread));
            let usual = Priority::new(40).unwrap();
            program.core.set_priority(slot, usual).unwrap();
        }
    }

    /// Lets a Thread make a call as the kernel does, and checks the rules.
    fn make(program: &mut Program, index: u64, call: Call) {
        switch_to(program, index);
        program.core.save_registers(&call.registers());
        handle(&mut program.core, &mut steps(100));
        program.check_rules();
    }

    /// Lets a Thread make a call that fails at once, and changes nothing else.
    fn fails(program: &mut Program, index: u64, call: Call, error: Error) {
        make(program, index, call);
        assert_eq!(program.core.current(), Some(program.object(index)));
        let mut expected = call.registers();
        expected[F.number] = error.number();
        assert_eq!(registers(program, index), expected);
    }

    fn state(program: &Program, index: u64) -> State {
        load_state(program.core.mem(), program.object(index))
    }

    fn registers(program: &Program, index: u64) -> [u64; REGISTERS] {
        load_registers(program.core.mem(), program.object(index))
    }

    fn result(program: &Program, index: u64) -> u64 {
        registers(program, index)[F.number]
    }

    /// Returns what a receiver must find in its registers after `call`.
    fn received(
        call: Call,
        badge: u64,
        label: u64,
        words: [u64; 4],
        arrived: u64,
    ) -> [u64; REGISTERS] {
        let mut registers = call.registers();
        registers[F.number] = 0;
        registers[F.badge] = badge;
        registers[F.label] = label;
        for (position, word) in F.words.into_iter().zip(words) {
            registers[position] = word;
        }
        registers[F.capability] = 0;
        registers[F.arrived] = arrived;
        registers
    }

    /// Returns the Thread that a Reply names, or the first one that waits at an
    /// object.
    fn waiting(program: &Program, index: u64) -> Option<PhysAddr> {
        load_waiting(program.core.mem(), program.object(index))
    }

    /// Lets the Thread have a fault with word 1 as its number.
    fn fault(program: &mut Program, index: u64, number: u64) -> bool {
        switch_to(program, index);
        let is_told = program.core.fault([number, 0x5000, 6, 0x1234]);
        program.check_rules();
        is_told
    }

    /// Gives a Thread the Endpoint in slot `source` for its faults.
    fn attach_handler(program: &mut Program, index: u64, source: u64) {
        let (thread, source) = (program.slot(index), program.slot(source));
        program.core.attach(thread, 3, source).unwrap();
    }

    #[test]
    fn the_example_in_the_specification() {
        with_threads(|mut program| {
            let first = recv(ENDPOINT, REPLY_ONE);
            make(&mut program, SERVER, first);
            assert_eq!(state(&program, SERVER), State::Receiving);
            let question = Call {
                words: [20, 22, 0, 0],
                ..call(BADGED, 1)
            };
            make(&mut program, CLIENT, question);
            assert_eq!(program.core.current(), None);
            // The server runs next.
            assert_eq!(program.core.schedule(), Some(program.object(SERVER)));
            let expected = received(first, 42, 1, [20, 22, 0, 0], 0);
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(state(&program, CLIENT), State::AwaitingAnswer);
            assert_eq!(waiting(&program, REPLY_ONE), Some(program.object(CLIENT)));

            let answer = Call {
                words: [42, 0, 0, 0],
                ..reply_recv(ENDPOINT, REPLY_ONE, 0)
            };
            make(&mut program, SERVER, answer);
            assert_eq!(state(&program, SERVER), State::Receiving);
            assert_eq!(program.core.schedule(), Some(program.object(CLIENT)));
            let expected = received(question, 0, 0, [42, 0, 0, 0], 0);
            assert_eq!(registers(&program, CLIENT), expected);

            // The Reply dies before the next answer.
            make(&mut program, CLIENT, question);
            program.core.delete(program.slot(REPLY_ONE));
            let mut expected = question.registers();
            expected[F.number] = Error::NoReply.number();
            assert_eq!(registers(&program, CLIENT), expected);
            assert_eq!(state(&program, CLIENT), State::Ready);
            program.check_rules();
        });
    }

    #[test]
    fn senders_are_served_in_the_order_in_which_they_came() {
        with_threads(|mut program| {
            make(&mut program, CLIENT, send(ENDPOINT, 100));
            make(&mut program, OTHER, call(BADGED, 200));
            attach_handler(&mut program, 2, WRITE_ONLY);
            assert!(fault(&mut program, 2, 14));
            // A higher priority does not help.
            let other = program.slot(OTHER);
            let high = Priority::new(41).unwrap();
            program.core.set_priority(other, high).unwrap();
            assert_eq!(state(&program, CLIENT), State::Sending);
            assert_eq!(state(&program, OTHER), State::Calling);
            assert_eq!(state(&program, 2), State::Faulting);

            let get = recv(READ_ONLY, REPLY_ONE);
            make(&mut program, SERVER, get);
            let expected = received(get, 0, 100, [101, 102, 103, 104], 0);
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(state(&program, CLIENT), State::Ready);
            assert_eq!(result(&program, CLIENT), 0);
            assert_eq!(waiting(&program, REPLY_ONE), None);

            make(&mut program, SERVER, get);
            let expected = received(get, 42, 200, [201, 202, 203, 204], 0);
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(state(&program, OTHER), State::AwaitingAnswer);

            let get = recv(READ_ONLY, REPLY_TWO);
            make(&mut program, SERVER, get);
            let expected = received(get, 42, abi::FAULT, [14, 0x5000, 6, 0x1234], 0);
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(state(&program, 2), State::AwaitingFaultAnswer);
            assert_eq!(waiting(&program, ENDPOINT), None);
        });
    }

    #[test]
    fn receivers_are_served_in_the_order_in_which_they_came() {
        with_threads(|mut program| {
            make(&mut program, SERVER, recv(ENDPOINT, 0));
            make(&mut program, OTHER, recv(ENDPOINT, 0));
            make(&mut program, CLIENT, send(BADGED, 1));
            assert_eq!(state(&program, SERVER), State::Ready);
            assert_eq!(state(&program, OTHER), State::Receiving);
            // A sender that is done at once goes on running.
            assert_eq!(program.core.current(), Some(program.object(CLIENT)));
            assert_eq!(registers(&program, CLIENT), {
                let mut expected = send(BADGED, 1).registers();
                expected[F.number] = 0;
                expected
            });
        });
    }

    #[test]
    fn a_caller_learns_at_once_that_no_answer_will_come() {
        // Whoever comes first, the message arrives.
        for caller_first in [true, false] {
            with_threads(|mut program| {
                let (question, get) = (call(BADGED, 5), recv(ENDPOINT, 0));
                if caller_first {
                    make(&mut program, CLIENT, question);
                    make(&mut program, SERVER, get);
                    assert_eq!(program.core.current(), Some(program.object(SERVER)));
                    assert_eq!(state(&program, CLIENT), State::Ready);
                } else {
                    make(&mut program, SERVER, get);
                    make(&mut program, CLIENT, question);
                    assert_eq!(program.core.current(), Some(program.object(CLIENT)));
                    assert_eq!(state(&program, SERVER), State::Ready);
                }
                let mut expected = question.registers();
                expected[F.number] = Error::NoReply.number();
                assert_eq!(registers(&program, CLIENT), expected);
                let expected = received(get, 42, 5, [6, 7, 8, 9], 0);
                assert_eq!(registers(&program, SERVER), expected);
            });
        }
    }

    #[test]
    fn a_capability_comes_with_a_message_and_with_an_answer() {
        for sender_first in [true, false] {
            with_threads(|mut program| {
                let question = Call {
                    capability: PAGE_ONE,
                    target: EMPTY + 1,
                    ..call(BADGED, 5)
                };
                let get = Call {
                    target: EMPTY,
                    ..recv(ENDPOINT, REPLY_ONE)
                };
                if sender_first {
                    make(&mut program, CLIENT, question);
                    make(&mut program, SERVER, get);
                } else {
                    make(&mut program, SERVER, get);
                    make(&mut program, CLIENT, question);
                }
                let expected = received(get, 42, 5, [6, 7, 8, 9], 1);
                assert_eq!(registers(&program, SERVER), expected);
                let copy = Some(program.slot(EMPTY));
                assert_eq!(program.core.first_child(program.slot(PAGE_ONE)), copy);

                let answer = Call {
                    capability: PAGE_ONE + 1,
                    ..reply(REPLY_ONE, 9)
                };
                make(&mut program, SERVER, answer);
                let expected = received(question, 0, 9, [10, 11, 12, 13], 1);
                assert_eq!(registers(&program, CLIENT), expected);
                let copy = Some(program.slot(EMPTY + 1));
                assert_eq!(program.core.first_child(program.slot(PAGE_ONE + 1)), copy);
                // Only the result of the sender changed.
                let mut expected = answer.registers();
                expected[F.number] = 0;
                assert_eq!(registers(&program, SERVER), expected);
            });
        }
    }

    #[test]
    fn a_message_arrives_without_a_capability_that_has_no_place() {
        // No slot, a slot in use, slots that do not exist.
        for target in [0, PAGE_ONE + 1, 64, 50 << 32 | 1, 8 << 32] {
            with_threads(|mut program| {
                let get = Call {
                    target,
                    ..recv(ENDPOINT, 0)
                };
                make(&mut program, SERVER, get);
                let message = Call {
                    capability: PAGE_ONE,
                    ..send(BADGED, 5)
                };
                make(&mut program, CLIENT, message);
                assert_eq!(result(&program, CLIENT), 0, "the sender does not learn it");
                let expected = received(get, 42, 5, [6, 7, 8, 9], 0);
                assert_eq!(registers(&program, SERVER), expected);
                assert_eq!(program.core.first_child(program.slot(PAGE_ONE)), None);
            });
        }
    }

    #[test]
    fn what_the_senders_slot_holds_when_the_message_passes_counts() {
        // Another Page, nothing, and something that cannot be sent.
        for (now, arrived) in [(Some(PAGE_ONE + 1), 1), (None, 0), (Some(4), 0)] {
            with_threads(|mut program| {
                let message = Call {
                    capability: PAGE_ONE,
                    ..send(BADGED, 5)
                };
                make(&mut program, CLIENT, message);
                let slot = program.slot(PAGE_ONE);
                program.core.delete(slot);
                if let Some(other) = now {
                    program.core.move_cap(program.slot(other), slot).unwrap();
                }
                let get = Call {
                    target: EMPTY,
                    ..recv(ENDPOINT, 0)
                };
                make(&mut program, SERVER, get);
                assert_eq!(registers(&program, SERVER)[F.arrived], arrived);
                let has_arrived = program.core.cap(program.slot(EMPTY)) != Cap::Empty;
                assert_eq!(has_arrived, arrived == 1);
            });
        }
    }

    #[test]
    fn each_thread_names_slots_in_its_own_table() {
        with_threads(|mut program| {
            let size = SizeBits::new(8).unwrap();
            program.retype(ObjectType::CapTable(size), 1, EMPTY);
            let (thread, table) = (program.slot(SERVER), program.slot(EMPTY));
            for (index, source) in [(1, ENDPOINT), (2, REPLY_ONE)] {
                let target = program.core.slot(table, index).unwrap();
                let source = program.slot(source);
                program.core.copy(source, target, Rights::ALL, 0).unwrap();
            }
            program.core.attach(thread, 1, table).unwrap();
            let inside = SlotName::own(3);
            let server = program.object(SERVER);
            let found = program.core.find_for(server, inside);
            assert_eq!(found, program.core.slot(table, 3));
            assert_ne!(found, program.core.find(inside));

            let get = Call {
                target: 3,
                ..recv(1, 2)
            };
            make(&mut program, SERVER, get);
            let question = Call {
                capability: PAGE_ONE,
                ..call(BADGED, 5)
            };
            make(&mut program, CLIENT, question);
            let page = program.slot(PAGE_ONE);
            assert_eq!(program.core.first_child(page), found.ok());

            // A Thread that has lost its table still gets the message.
            program
                .core
                .delete(program.core.thread_slot(program.slot(CLIENT), 1).unwrap());
            let answer = Call {
                capability: 3,
                ..reply(2, 0)
            };
            make(&mut program, SERVER, answer);
            assert_eq!(result(&program, CLIENT), 0);
            assert_eq!(registers(&program, CLIENT)[F.arrived], 0);
        });
    }

    #[test]
    fn signals_are_collected_until_somebody_waits() {
        with_threads(|mut program| {
            make(&mut program, CLIENT, signal(SIGNAL_ONLY));
            make(&mut program, CLIENT, signal(NOTIFICATION));
            make(&mut program, CLIENT, signal(SIGNAL_ONLY));
            let get = wait(WAIT_ONLY);
            make(&mut program, SERVER, get);
            let mut expected = get.registers();
            expected[F.number] = 0;
            expected[F.badge] = 7;
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(program.core.current(), Some(program.object(SERVER)));

            // Now nothing is set.
            make(&mut program, SERVER, get);
            make(&mut program, OTHER, get);
            assert_eq!(state(&program, SERVER), State::AwaitingSignal);
            make(&mut program, CLIENT, signal(SIGNAL_ONLY));
            assert_eq!(state(&program, SERVER), State::Ready);
            assert_eq!(state(&program, OTHER), State::AwaitingSignal);
            expected[F.badge] = 6;
            assert_eq!(registers(&program, SERVER), expected);
            make(&mut program, CLIENT, signal(NOTIFICATION));
            assert_eq!(registers(&program, OTHER)[F.badge], 1);
            let object = program.object(NOTIFICATION);
            assert_eq!(load_bits(program.core.mem(), object), 0);
        });
    }

    #[test]
    fn the_label_of_the_answer_decides_what_happens_after_a_fault() {
        for handler_first in [true, false] {
            for (label, after) in [(0, State::Ready), (1, State::Stopped)] {
                with_threads(|mut program| {
                    attach_handler(&mut program, CLIENT, BADGED);
                    // Its registers name slots, but not for the kernel.
                    let own = Call {
                        capability: PAGE_ONE,
                        target: EMPTY + 1,
                        ..send(1, 2)
                    };
                    let before = own.registers();
                    let client = program.object(CLIENT);
                    store_registers(program.core.mem_mut(), client, &before);
                    let get = Call {
                        target: EMPTY,
                        ..recv(ENDPOINT, REPLY_ONE)
                    };
                    if handler_first {
                        make(&mut program, SERVER, get);
                    }
                    assert!(fault(&mut program, CLIENT, 14));
                    assert_eq!(program.core.current(), None);
                    if !handler_first {
                        make(&mut program, SERVER, get);
                    }
                    let words = [14, 0x5000, 6, 0x1234];
                    let expected = received(get, 42, abi::FAULT, words, 0);
                    assert_eq!(registers(&program, SERVER), expected);
                    assert_eq!(program.core.cap(program.slot(EMPTY)), Cap::Empty);

                    let answer = Call {
                        capability: PAGE_ONE,
                        ..reply(REPLY_ONE, label)
                    };
                    make(&mut program, SERVER, answer);
                    assert_eq!(state(&program, CLIENT), after);
                    assert_eq!(registers(&program, CLIENT), before);
                    assert_eq!(program.core.cap(program.slot(EMPTY + 1)), Cap::Empty);
                    assert_eq!(waiting(&program, REPLY_ONE), None);
                });
            }
        }
    }

    #[test]
    fn a_fault_that_nobody_can_answer_stops_the_thread() {
        for handler_first in [true, false] {
            with_threads(|mut program| {
                attach_handler(&mut program, CLIENT, BADGED);
                if handler_first {
                    make(&mut program, SERVER, recv(ENDPOINT, 0));
                }
                assert!(fault(&mut program, CLIENT, 13), "the handler is told");
                if !handler_first {
                    make(&mut program, SERVER, recv(ENDPOINT, 0));
                }
                assert_eq!(registers(&program, SERVER)[F.label], abi::FAULT);
                assert_eq!(state(&program, CLIENT), State::Stopped);
            });
        }
    }

    #[test]
    fn nobody_is_told_of_a_fault_without_an_endpoint() {
        with_threads(|mut program| {
            assert!(!fault(&mut program, CLIENT, 14));
            assert_eq!(state(&program, CLIENT), State::Stopped);
            // The Endpoint needs the Write right.
            let (thread, source) = (program.slot(SERVER), program.slot(READ_ONLY));
            let result = program.core.attach(thread, 3, source);
            assert_eq!(result, Err(Error::MissingRight));
            // The capability can disappear again.
            attach_handler(&mut program, SERVER, BADGED);
            let _ = program.core.revoke(program.slot(ENDPOINT), &mut steps(100));
            assert!(!fault(&mut program, SERVER, 14));
            assert_eq!(state(&program, SERVER), State::Stopped);
            // The first program's Thread is not affected.
            assert_eq!(program.core.schedule(), Some(program.object(2)));
        });
    }

    /// Every way to wait.
    const WAITS: [State; 7] = [
        State::Sending,
        State::Calling,
        State::Faulting,
        State::Receiving,
        State::AwaitingAnswer,
        State::AwaitingFaultAnswer,
        State::AwaitingSignal,
    ];

    /// Lets the client wait in this way. Returns its registers. The one that takes
    /// the result holds 0 after a call, and something else after a fault.
    fn let_client_wait(program: &mut Program, how: State) -> [u64; REGISTERS] {
        attach_handler(program, CLIENT, BADGED);
        let is_receiving = matches!(how, State::Receiving | State::AwaitingSignal);
        match how {
            State::Sending => make(program, CLIENT, send(ENDPOINT, 1)),
            State::Calling | State::AwaitingAnswer => make(program, CLIENT, call(ENDPOINT, 1)),
            State::Receiving => make(program, CLIENT, recv(ENDPOINT, REPLY_ONE)),
            State::AwaitingSignal => make(program, CLIENT, wait(NOTIFICATION)),
            _ => {
                switch_to(program, CLIENT);
                program.core.save_registers(&[FILL; REGISTERS]);
                assert!(fault(program, CLIENT, 14));
            }
        }
        if matches!(how, State::AwaitingAnswer | State::AwaitingFaultAnswer) {
            make(program, SERVER, recv(ENDPOINT, REPLY_ONE));
        }
        assert!(!is_receiving || program.core.current().is_none());
        assert_eq!(state(program, CLIENT), how);
        registers(program, CLIENT)
    }

    /// Returns the error that the client's call has if its wait ends early, or
    /// `None` after a fault.
    fn error_after(how: State) -> Option<Error> {
        match how {
            State::Faulting | State::AwaitingFaultAnswer => None,
            State::AwaitingAnswer => Some(Error::NoReply),
            _ => Some(Error::Cancelled),
        }
    }

    /// Checks that the client is out of everything, that only the result of its call
    /// has changed since `before`, and that others can use the objects.
    fn check_wait_is_over(program: &mut Program, how: State, before: [u64; REGISTERS]) {
        let mut expected = before;
        if let Some(error) = error_after(how) {
            expected[F.number] = error.number();
        }
        assert_eq!(registers(program, CLIENT), expected, "{how:?}");
        let client = program.object(CLIENT);
        let wait = load_wait(program.core.mem(), client);
        let state = load_state(program.core.mem(), client);
        assert_eq!(
            wait,
            Wait {
                state,
                ..Wait::NONE
            },
            "{how:?}"
        );
        program.check_rules();
    }

    #[test]
    fn stopping_a_thread_ends_every_wait() {
        for how in WAITS {
            with_threads(|mut program| {
                let before = let_client_wait(&mut program, how);
                program.core.stop(program.slot(CLIENT)).unwrap();
                assert_eq!(state(&program, CLIENT), State::Stopped);
                check_wait_is_over(&mut program, how, before);
                for object in [ENDPOINT, NOTIFICATION, REPLY_ONE] {
                    assert_eq!(waiting(&program, object), None, "{how:?}");
                }
                program.core.start(program.slot(CLIENT)).unwrap();
                assert_eq!(state(&program, CLIENT), State::Ready);
                program.check_rules();
            });
        }
    }

    #[test]
    fn destroying_a_thread_ends_every_wait() {
        for how in WAITS {
            with_threads(|mut program| {
                let_client_wait(&mut program, how);
                program.core.delete(program.slot(CLIENT));
                program.check_rules();
                for object in [ENDPOINT, NOTIFICATION, REPLY_ONE] {
                    assert_eq!(waiting(&program, object), None, "{how:?}");
                }
                assert_eq!(program.core.sweep(&mut steps(100)), Progress::Done);
                program.check_rules();
                // The Reply can be used again, but nobody waits for an answer.
                make(&mut program, OTHER, reply(REPLY_ONE, 0));
                assert_eq!(result(&program, OTHER), Error::NoCaller.number());
                make(&mut program, OTHER, recv(ENDPOINT, REPLY_ONE));
                assert_eq!(state(&program, OTHER), State::Receiving);
            });
        }
    }

    #[test]
    fn the_death_of_the_object_ends_every_wait() {
        for how in WAITS {
            with_threads(|mut program| {
                let before = let_client_wait(&mut program, how);
                for object in [ENDPOINT, NOTIFICATION, REPLY_ONE] {
                    let slot = program.slot(object);
                    while program.core.revoke(slot, &mut steps(100)) != Ok(Progress::Done) {}
                    program.core.delete(slot);
                    program.check_rules();
                }
                assert_eq!(program.core.sweep(&mut steps(100)), Progress::Done);
                let after = match error_after(how) {
                    Some(_) => State::Ready,
                    None => State::Stopped,
                };
                assert_eq!(state(&program, CLIENT), after, "{how:?}");
                check_wait_is_over(&mut program, how, before);
            });
        }
    }

    #[test]
    fn a_receiver_goes_on_waiting_when_its_reply_dies() {
        with_threads(|mut program| {
            let get = recv(ENDPOINT, REPLY_ONE);
            make(&mut program, SERVER, get);
            program.core.delete(program.slot(REPLY_ONE));
            assert_eq!(state(&program, SERVER), State::Receiving);
            assert_eq!(registers(&program, SERVER)[F.number], 0);
            program.check_rules();
            make(&mut program, CLIENT, call(BADGED, 5));
            assert_eq!(result(&program, CLIENT), Error::NoReply.number());
            let expected = received(get, 42, 5, [6, 7, 8, 9], 0);
            assert_eq!(registers(&program, SERVER), expected);
        });
    }

    #[test]
    fn a_dying_endpoint_ends_one_wait_in_each_step() {
        with_threads(|mut program| {
            // The wait of the current Thread has to end too, but it does not wait.
            let object = program.object(ENDPOINT);
            for index in [CLIENT, OTHER, 2] {
                make(&mut program, index, send(ENDPOINT, 1));
            }
            let first = load_raw_waiting(program.core.mem(), object);
            // A table that has been dying for longer.
            let size = SizeBits::new(12).unwrap();
            program.retype(ObjectType::CapTable(size), 1, EMPTY);
            program.core.delete(program.slot(EMPTY));
            let endpoint = program.slot(ENDPOINT);
            assert_eq!(
                program.core.revoke(endpoint, &mut steps(9)),
                Ok(Progress::Done)
            );
            program.core.delete(endpoint);
            program.check_rules();
            // The table has its turn first.
            assert_ne!(program.core.oldest_dying(), Some(SlotAddr::new(object)));
            let _ = program.core.sweep(&mut steps(1));
            assert_eq!(program.core.oldest_dying(), Some(SlotAddr::new(object)));
            assert_eq!(load_raw_waiting(program.core.mem(), object), first);
            assert_eq!(state(&program, CLIENT), State::Sending, "nothing ended yet");

            let _ = program.core.sweep(&mut steps(1));
            program.check_rules();
            assert_eq!(state(&program, CLIENT), State::Ready);
            assert_eq!(state(&program, OTHER), State::Sending);
            // One Thread leaves by itself, also the first one.
            program.core.stop(program.slot(OTHER)).unwrap();
            program.check_rules();
            let _ = program.core.sweep(&mut steps(2));
            assert_eq!(state(&program, 2), State::Ready);
            assert_ne!(program.core.oldest_dying(), Some(SlotAddr::new(object)));
            program.check_rules();
        });
    }

    #[test]
    fn a_dying_object_whose_threads_have_all_left_is_finished_by_the_next_step() {
        for (object, how) in [
            (ENDPOINT, State::Receiving),
            (NOTIFICATION, State::AwaitingSignal),
        ] {
            with_threads(|mut program| {
                let_client_wait(&mut program, how);
                let slot = program.slot(object);
                while program.core.revoke(slot, &mut steps(9)) != Ok(Progress::Done) {}
                program.core.delete(slot);
                program.core.stop(program.slot(CLIENT)).unwrap();
                assert!(program.core.oldest_dying().is_some());
                program.check_rules();
                let mut budget = steps(9);
                assert_eq!(program.core.sweep(&mut budget), Progress::Done);
                assert_eq!(budget.left(), 8);
                program.check_rules();
            });
        }
    }

    #[test]
    fn an_endpoint_where_nobody_waits_is_finished_at_once() {
        with_threads(|mut program| {
            for object in [ENDPOINT, NOTIFICATION] {
                let slot = program.slot(object);
                assert_eq!(program.core.revoke(slot, &mut steps(9)), Ok(Progress::Done));
                program.core.delete(slot);
                assert_eq!(program.core.oldest_dying(), None);
                program.check_rules();
            }
        });
    }

    #[test]
    fn revoking_the_untyped_takes_a_whole_service_down() {
        with_threads(|mut program| {
            for index in [CLIENT, OTHER] {
                make(&mut program, index, call(BADGED, 1));
            }
            make(&mut program, SERVER, recv(ENDPOINT, REPLY_ONE));
            switch_to(&mut program, 2);
            let untyped = program.slot(4);
            while program.core.revoke(untyped, &mut steps(1)) != Ok(Progress::Done) {
                program.check_rules();
            }
            assert_eq!(program.core.oldest_dying(), None);
            assert_eq!(program.core.first_child(untyped), None);
            assert_eq!(program.core.schedule(), Some(program.object(2)));
            program.check_rules();
            // All of its RAM can be used again.
            let size = SizeBits::new(18).unwrap();
            program.retype(ObjectType::Untyped(size), 1, CLIENT);
        });
    }

    /// Adds a Notification to a call that receives.
    fn or_signal(call: Call, notification: u64) -> Call {
        Call {
            notification,
            ..call
        }
    }

    /// Returns what a receiver must find in its registers after `call`, if signals
    /// have come and no message.
    fn signalled(call: Call, bits: u64) -> [u64; REGISTERS] {
        received(call, bits, 0, [0; 4], abi::arrived::SIGNAL)
    }

    fn bits(program: &Program, index: u64) -> u64 {
        load_bits(program.core.mem(), program.object(index))
    }

    #[test]
    fn the_example_with_a_device_in_the_specification() {
        with_threads(|mut program| {
            let get = or_signal(recv(ENDPOINT, REPLY_ONE), NOTIFICATION);
            make(&mut program, SERVER, get);
            assert_eq!(state(&program, SERVER), State::Receiving);
            make(&mut program, OTHER, signal(NOTIFICATION));
            assert_eq!(state(&program, SERVER), State::Ready);
            assert_eq!(registers(&program, SERVER), signalled(get, 1));
            assert_eq!(waiting(&program, REPLY_ONE), None);

            let question = call(BADGED, 1);
            make(&mut program, CLIENT, question);
            assert_eq!(state(&program, CLIENT), State::Calling);
            make(&mut program, SERVER, get);
            assert_eq!(program.core.current(), Some(program.object(SERVER)));
            let expected = received(get, 42, 1, question.words, 0);
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(waiting(&program, REPLY_ONE), Some(program.object(CLIENT)));
            assert_eq!(waiting(&program, NOTIFICATION), None);
        });
    }

    #[test]
    fn signals_that_are_there_come_before_a_message() {
        with_threads(|mut program| {
            make(&mut program, CLIENT, call(BADGED, 1));
            make(&mut program, SERVER, recv(ENDPOINT, REPLY_ONE));
            make(&mut program, OTHER, signal(SIGNAL_ONLY));
            make(&mut program, OTHER, signal(NOTIFICATION));
            make(&mut program, OTHER, send(ENDPOINT, 30));

            // The answer is sent all the same.
            let next = or_signal(reply_recv(ENDPOINT, REPLY_ONE, 10), WAIT_ONLY);
            make(&mut program, SERVER, next);
            assert_eq!(program.core.current(), Some(program.object(SERVER)));
            assert_eq!(registers(&program, SERVER), signalled(next, 7));
            assert_eq!(bits(&program, NOTIFICATION), 0);
            assert_eq!(state(&program, CLIENT), State::Ready);
            assert_eq!(registers(&program, CLIENT)[F.label], 10);
            assert_eq!(waiting(&program, REPLY_ONE), None);
            assert_eq!(state(&program, OTHER), State::Sending);

            make(&mut program, 2, signal(SIGNAL_ONLY));
            let get = or_signal(recv(ENDPOINT, REPLY_ONE), WAIT_ONLY);
            make(&mut program, SERVER, get);
            assert_eq!(registers(&program, SERVER), signalled(get, 6));
            assert_eq!(waiting(&program, REPLY_ONE), None);
            // Without the Notification, or without bits, the message comes.
            make(&mut program, 2, signal(SIGNAL_ONLY));
            let alone = recv(ENDPOINT, REPLY_ONE);
            make(&mut program, SERVER, alone);
            let expected = received(alone, 0, 30, [31, 32, 33, 34], 0);
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(bits(&program, NOTIFICATION), 6);
        });
    }

    #[test]
    fn a_signal_ends_a_wait_for_a_message() {
        for position in [0, 1, 2] {
            for call in [
                recv(ENDPOINT, 0),
                recv(ENDPOINT, REPLY_ONE),
                reply_recv(ENDPOINT, REPLY_ONE, 5),
            ] {
                with_threads(|mut program| {
                    // The Thread is the first, second or last one in the queue.
                    let mut others = [CLIENT, OTHER].into_iter();
                    for _ in 0..position {
                        make(&mut program, others.next().unwrap(), recv(READ_ONLY, 0));
                    }
                    let get = Call {
                        target: EMPTY,
                        capability: PAGE_ONE,
                        ..or_signal(call, NOTIFICATION)
                    };
                    make(&mut program, SERVER, get);
                    for other in others {
                        make(&mut program, other, recv(READ_ONLY, 0));
                    }
                    let server = Some(program.object(SERVER));
                    assert_eq!(waiting(&program, NOTIFICATION), server);
                    make(&mut program, 2, signal(SIGNAL_ONLY));
                    assert_eq!(state(&program, SERVER), State::Ready);
                    assert_eq!(registers(&program, SERVER), signalled(get, 6));
                    assert_eq!(bits(&program, NOTIFICATION), 0);
                    assert_eq!(waiting(&program, NOTIFICATION), None);
                    assert_eq!(waiting(&program, REPLY_ONE), None);
                    // The others wait on, and get the next message in their order.
                    make(&mut program, 2, send(ENDPOINT, 1));
                    assert_eq!(state(&program, CLIENT), State::Ready);
                    assert_eq!(state(&program, OTHER), State::Receiving);
                });
            }
        }
    }

    #[test]
    fn a_message_frees_the_notification() {
        for question in [send(BADGED, 5), call(BADGED, 5)] {
            with_threads(|mut program| {
                let get = or_signal(recv(ENDPOINT, REPLY_ONE), NOTIFICATION);
                make(&mut program, SERVER, get);
                make(&mut program, CLIENT, question);
                let expected = received(get, 42, 5, [6, 7, 8, 9], 0);
                assert_eq!(registers(&program, SERVER), expected);
                assert_eq!(waiting(&program, NOTIFICATION), None);
                // A later signal does not reach the Thread, but its next call.
                make(&mut program, OTHER, signal(NOTIFICATION));
                assert_eq!(registers(&program, SERVER), expected);
                assert_eq!(bits(&program, NOTIFICATION), 1);
                let get = or_signal(recv(ENDPOINT, REPLY_TWO), NOTIFICATION);
                make(&mut program, SERVER, get);
                assert_eq!(registers(&program, SERVER), signalled(get, 1));
            });
        }
        // A fault is a message too.
        with_threads(|mut program| {
            attach_handler(&mut program, CLIENT, BADGED);
            let get = or_signal(recv(ENDPOINT, REPLY_ONE), NOTIFICATION);
            make(&mut program, SERVER, get);
            assert!(fault(&mut program, CLIENT, 14));
            let words = [14, 0x5000, 6, 0x1234];
            let expected = received(get, 42, abi::FAULT, words, 0);
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(waiting(&program, NOTIFICATION), None);
        });
    }

    #[test]
    fn a_notification_has_one_receiver_or_a_queue() {
        let in_use = Error::NotificationInUse;
        let get = or_signal(recv(ENDPOINT, 0), NOTIFICATION);
        for first in [get, wait(NOTIFICATION)] {
            with_threads(|mut program| {
                // Somebody waits for an answer, which must not be sent.
                make(&mut program, CLIENT, call(BADGED, 1));
                make(&mut program, OTHER, recv(ENDPOINT, REPLY_ONE));
                make(&mut program, SERVER, first);
                fails(&mut program, OTHER, get, in_use);
                let next = or_signal(reply_recv(ENDPOINT, REPLY_ONE, 0), WAIT_ONLY);
                fails(&mut program, OTHER, next, in_use);
                assert_eq!(state(&program, CLIENT), State::AwaitingAnswer);
                if first.number == number::RECV {
                    fails(&mut program, OTHER, wait(NOTIFICATION), in_use);
                    // It is about this Notification alone.
                    make(&mut program, OTHER, recv(ENDPOINT, 0));
                    assert_eq!(state(&program, OTHER), State::Receiving);
                } else {
                    make(&mut program, OTHER, wait(NOTIFICATION));
                    assert_eq!(state(&program, OTHER), State::AwaitingSignal);
                }
                make(&mut program, 2, signal(NOTIFICATION));
                assert_eq!(state(&program, SERVER), State::Ready);
            });
        }
    }

    #[test]
    fn a_receiver_goes_on_waiting_when_its_notification_dies() {
        with_threads(|mut program| {
            let get = or_signal(recv(ENDPOINT, REPLY_ONE), WAIT_ONLY);
            make(&mut program, SERVER, get);
            // The capability that it has named does not matter.
            program.core.delete(program.slot(WAIT_ONLY));
            program.core.delete(program.slot(SIGNAL_ONLY));
            program.check_rules();
            let server = program.object(SERVER);
            assert_eq!(waiting(&program, NOTIFICATION), Some(server));

            program.core.delete(program.slot(NOTIFICATION));
            assert_eq!(program.core.oldest_dying(), None, "it is finished at once");
            assert_eq!(state(&program, SERVER), State::Receiving);
            assert_eq!(load_wait(program.core.mem(), server).notification, None);
            assert_eq!(registers(&program, SERVER)[F.arrived], WAIT_ONLY);
            program.check_rules();
            make(&mut program, CLIENT, call(BADGED, 5));
            let expected = received(get, 42, 5, [6, 7, 8, 9], 0);
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(state(&program, CLIENT), State::AwaitingAnswer);
        });
    }

    #[test]
    fn one_signal_reaches_a_receiver_that_has_lost_its_capability() {
        with_threads(|mut program| {
            let get = or_signal(recv(ENDPOINT, 0), WAIT_ONLY);
            make(&mut program, SERVER, get);
            program.core.delete(program.slot(WAIT_ONLY));
            make(&mut program, CLIENT, signal(NOTIFICATION));
            assert_eq!(registers(&program, SERVER), signalled(get, 1));
            fails(&mut program, SERVER, get, Error::EmptySlot);
        });
    }

    #[test]
    fn stopping_or_destroying_a_receiver_frees_its_notification() {
        for destroys in [false, true] {
            with_threads(|mut program| {
                let get = or_signal(recv(ENDPOINT, REPLY_ONE), NOTIFICATION);
                make(&mut program, SERVER, get);
                if destroys {
                    program.core.delete(program.slot(SERVER));
                } else {
                    program.core.stop(program.slot(SERVER)).unwrap();
                    let mut expected = get.registers();
                    expected[F.number] = Error::Cancelled.number();
                    assert_eq!(registers(&program, SERVER), expected);
                }
                program.check_rules();
                assert_eq!(waiting(&program, NOTIFICATION), None);
                make(&mut program, CLIENT, signal(NOTIFICATION));
                assert_eq!(bits(&program, NOTIFICATION), 1);
                make(&mut program, OTHER, get);
                assert_eq!(registers(&program, OTHER), signalled(get, 1));
            });
        }
    }

    #[test]
    fn a_dying_endpoint_frees_the_notification_of_a_receiver_in_its_step() {
        for signal_comes in [false, true] {
            with_threads(|mut program| {
                let get = or_signal(recv(ENDPOINT, REPLY_ONE), NOTIFICATION);
                make(&mut program, SERVER, get);
                let endpoint = program.slot(ENDPOINT);
                let revoked = program.core.revoke(endpoint, &mut steps(9));
                assert_eq!(revoked, Ok(Progress::Done));
                program.core.delete(endpoint);
                program.check_rules();
                // Until then, the Thread still uses it.
                assert_eq!(state(&program, SERVER), State::Receiving);
                let asks = wait(NOTIFICATION);
                fails(&mut program, OTHER, asks, Error::NotificationInUse);
                if signal_comes {
                    make(&mut program, OTHER, signal(NOTIFICATION));
                    assert_eq!(registers(&program, SERVER), signalled(get, 1));
                }
                assert_eq!(program.core.sweep(&mut steps(9)), Progress::Done);
                program.check_rules();
                assert_eq!(state(&program, SERVER), State::Ready);
                if !signal_comes {
                    let mut expected = get.registers();
                    expected[F.number] = Error::Cancelled.number();
                    assert_eq!(registers(&program, SERVER), expected);
                }
                assert_eq!(waiting(&program, NOTIFICATION), None);
                make(&mut program, OTHER, asks);
                assert_eq!(state(&program, OTHER), State::AwaitingSignal);
            });
        }
    }

    #[test]
    fn a_receiver_keeps_its_notification_when_its_reply_dies() {
        with_threads(|mut program| {
            let get = or_signal(recv(ENDPOINT, REPLY_ONE), NOTIFICATION);
            make(&mut program, SERVER, get);
            program.core.delete(program.slot(REPLY_ONE));
            program.check_rules();
            assert_eq!(state(&program, SERVER), State::Receiving);
            make(&mut program, CLIENT, signal(NOTIFICATION));
            assert_eq!(registers(&program, SERVER), signalled(get, 1));
        });
    }

    #[test]
    fn a_reply_serves_one_thread_at_a_time() {
        with_threads(|mut program| {
            // Another Thread waits to receive with it.
            make(&mut program, SERVER, recv(ENDPOINT, REPLY_ONE));
            let in_use = Error::ReplyInUse;
            fails(&mut program, OTHER, recv(ENDPOINT, REPLY_ONE), in_use);
            fails(
                &mut program,
                OTHER,
                reply_recv(ENDPOINT, REPLY_ONE, 0),
                in_use,
            );
            fails(&mut program, OTHER, reply(REPLY_ONE, 0), Error::NoCaller);
            // A caller waits for its answer.
            make(&mut program, CLIENT, call(BADGED, 1));
            fails(&mut program, OTHER, recv(ENDPOINT, REPLY_ONE), in_use);
            // Any Thread with the capability can answer.
            make(&mut program, OTHER, reply(REPLY_ONE, 7));
            assert_eq!(registers(&program, CLIENT)[F.label], 7);
            fails(&mut program, OTHER, reply(REPLY_ONE, 0), Error::NoCaller);
        });
    }

    #[test]
    fn replies_can_be_used_in_any_order() {
        with_threads(|mut program| {
            make(&mut program, CLIENT, call(BADGED, 1));
            make(&mut program, OTHER, call(BADGED, 2));
            make(&mut program, SERVER, recv(ENDPOINT, REPLY_ONE));
            make(&mut program, SERVER, recv(ENDPOINT, REPLY_TWO));
            make(&mut program, SERVER, reply(REPLY_TWO, 20));
            assert_eq!(state(&program, CLIENT), State::AwaitingAnswer);
            assert_eq!(registers(&program, OTHER)[F.label], 20);
            // Its caller is gone, and the server goes on.
            program.core.stop(program.slot(CLIENT)).unwrap();
            make(&mut program, SERVER, reply_recv(ENDPOINT, REPLY_ONE, 10));
            assert_eq!(state(&program, SERVER), State::Receiving);
            assert_eq!(result(&program, CLIENT), Error::NoReply.number());
        });
    }

    #[test]
    fn reply_recv_answers_before_it_takes_the_next_message() {
        with_threads(|mut program| {
            make(&mut program, CLIENT, call(BADGED, 1));
            make(&mut program, OTHER, call(WRITE_ONLY, 50));
            make(&mut program, SERVER, recv(ENDPOINT, REPLY_ONE));
            let next = Call {
                capability: PAGE_ONE,
                ..reply_recv(ENDPOINT, REPLY_ONE, 10)
            };
            make(&mut program, SERVER, next);
            // The answer is not overwritten by the message that comes after it.
            assert_eq!(registers(&program, CLIENT)[F.label], 10);
            assert_eq!(registers(&program, CLIENT)[F.words[3]], 14);
            let expected = received(next, 42, 50, [51, 52, 53, 54], 0);
            assert_eq!(registers(&program, SERVER), expected);
            assert_eq!(waiting(&program, REPLY_ONE), Some(program.object(OTHER)));
        });
    }

    #[test]
    fn checks_come_in_the_order_of_the_specification() {
        with_threads(|mut program| {
            // Slot 99 does not exist, slot 50 is empty, slot 4 is an Untyped.
            let with = |call: Call, capability| Call { capability, ..call };
            for (call, error) in [
                (with(send(99, 0), 99), Error::InvalidSlot),
                (with(send(50, 0), 99), Error::InvalidSlot),
                (with(send(50, 0), 50 << 32), Error::EmptySlot),
                (with(send(50, 0), 4), Error::EmptySlot),
                (with(send(4, 0), 4), Error::WrongKind),
                (with(send(NOTIFICATION, 0), 0), Error::WrongKind),
                (with(send(READ_ONLY, 0), 50), Error::MissingRight),
                (with(call(WRITE_ONLY, 0), 50), Error::EmptySlot),
                (with(call(WRITE_ONLY, 0), 4), Error::CannotCopy),
                (with(call(WRITE_ONLY, 0), PAGE_ONE), Error::MissingRight),
                (recv(50, 99), Error::InvalidSlot),
                (recv(50, 50), Error::EmptySlot),
                (recv(WRITE_ONLY, 50), Error::MissingRight),
                (recv(ENDPOINT, 50), Error::EmptySlot),
                (recv(ENDPOINT, ENDPOINT), Error::WrongKind),
                (or_signal(recv(50, 99), 50 << 32), Error::InvalidSlot),
                (or_signal(recv(50, 50), 99), Error::InvalidSlot),
                (or_signal(recv(50, 50), 50 << 32), Error::EmptySlot),
                (or_signal(recv(50, 0), ENDPOINT), Error::EmptySlot),
                (or_signal(recv(WRITE_ONLY, 0), 50), Error::MissingRight),
                (or_signal(recv(ENDPOINT, ENDPOINT), 50), Error::WrongKind),
                (or_signal(recv(ENDPOINT, 0), 50), Error::EmptySlot),
                (or_signal(recv(ENDPOINT, 0), REPLY_ONE), Error::WrongKind),
                (
                    or_signal(recv(ENDPOINT, 0), SIGNAL_ONLY),
                    Error::MissingRight,
                ),
                (with(reply(50, 0), 99), Error::InvalidSlot),
                (with(reply(ENDPOINT, 0), 50), Error::WrongKind),
                (with(reply(REPLY_ONE, 0), 50), Error::EmptySlot),
                (with(reply(REPLY_ONE, 0), 4), Error::CannotCopy),
                (reply(REPLY_ONE, 0), Error::NoCaller),
                // This call needs a Reply.
                (reply_recv(ENDPOINT, 0, 0), Error::InvalidSlot),
                (
                    with(reply_recv(ENDPOINT, 99, 0), 50 << 32),
                    Error::InvalidSlot,
                ),
                (reply_recv(WRITE_ONLY, 50, 0), Error::MissingRight),
                (reply_recv(ENDPOINT, 50, 0), Error::EmptySlot),
                (reply_recv(ENDPOINT, 4, 0), Error::WrongKind),
                (
                    with(reply_recv(ENDPOINT, REPLY_ONE, 0), 4),
                    Error::CannotCopy,
                ),
                (
                    with(or_signal(reply_recv(4, REPLY_ONE, 0), 99), 50 << 32),
                    Error::EmptySlot,
                ),
                (
                    with(or_signal(reply_recv(4, REPLY_ONE, 0), 99), 50),
                    Error::InvalidSlot,
                ),
                (
                    with(or_signal(reply_recv(ENDPOINT, REPLY_ONE, 0), 50), 4),
                    Error::CannotCopy,
                ),
                (
                    or_signal(reply_recv(ENDPOINT, REPLY_ONE, 0), 50),
                    Error::EmptySlot,
                ),
                (
                    or_signal(reply_recv(ENDPOINT, REPLY_ONE, 0), 4),
                    Error::WrongKind,
                ),
                (
                    or_signal(reply_recv(ENDPOINT, REPLY_ONE, 0), SIGNAL_ONLY),
                    Error::MissingRight,
                ),
                (signal(50), Error::EmptySlot),
                (signal(ENDPOINT), Error::WrongKind),
                (signal(WAIT_ONLY), Error::MissingRight),
                (wait(50), Error::EmptySlot),
                (wait(ENDPOINT), Error::WrongKind),
                (wait(SIGNAL_ONLY), Error::MissingRight),
            ] {
                fails(&mut program, CLIENT, call, error);
            }
        });
    }

    #[test]
    fn a_call_ignores_the_registers_of_parts_that_it_does_not_have() {
        with_threads(|mut program| {
            // `recv` sends no capability, and `send` uses no Reply.
            let get = Call {
                capability: 99,
                ..recv(ENDPOINT, 0)
            };
            make(&mut program, SERVER, get);
            assert_eq!(state(&program, SERVER), State::Receiving);
            let message = Call {
                reply: 99,
                target: 99,
                ..send(BADGED, 1)
            };
            make(&mut program, CLIENT, message);
            assert_eq!(result(&program, CLIENT), 0);
            // The receiver would send it by accident with its next answer.
            assert_eq!(registers(&program, SERVER)[F.capability], 0);
        });
    }

    #[test]
    fn a_woken_thread_keeps_the_rest_of_its_turn() {
        with_threads(|mut program| {
            switch_to(&mut program, SERVER);
            program.core.charge(300);
            make(&mut program, SERVER, wait(NOTIFICATION));
            switch_to(&mut program, OTHER);
            // Nothing is left of this one.
            program.core.charge(MACHINE.turn);
            make(&mut program, OTHER, wait(NOTIFICATION));
            make(&mut program, CLIENT, signal(NOTIFICATION));
            make(&mut program, CLIENT, signal(NOTIFICATION));
            make(&mut program, CLIENT, wait(NOTIFICATION));
            // The first program's Thread was Ready before both.
            for (index, rest) in [
                (SERVER, MACHINE.turn - 300),
                (2, MACHINE.turn),
                (OTHER, MACHINE.turn),
            ] {
                assert_eq!(program.core.schedule(), Some(program.object(index)));
                assert_eq!(program.core.time_left(), Some(rest));
                let _ = program.core.stop(program.slot(index));
            }
        });
    }

    #[test]
    fn threads_that_wake_each_other_use_up_their_turns() {
        with_threads(|mut program| {
            for index in [2, OTHER] {
                program.core.stop(program.slot(index)).unwrap();
            }
            // A third Thread of the same priority has to get its turn.
            program.core.start(program.slot(OTHER)).unwrap();
            make(&mut program, SERVER, recv(ENDPOINT, REPLY_ONE));
            let mut runs = 0;
            switch_to(&mut program, CLIENT);
            // Little is left, so that the test is short.
            program.core.charge(MACHINE.turn - 20);
            while program.core.current() != Some(program.object(OTHER)) {
                let call = if program.core.current() == Some(program.object(CLIENT)) {
                    call(BADGED, 1)
                } else {
                    reply_recv(ENDPOINT, REPLY_ONE, 0)
                };
                program.core.save_registers(&call.registers());
                // Each run is shorter than one unit of the timer.
                program.core.charge(0);
                handle(&mut program.core, &mut steps(1));
                assert!(program.core.schedule().is_some());
                runs += 1;
                assert!(runs <= 40, "the third Thread never runs");
            }
            program.check_rules();
        });
    }

    #[test]
    fn emptying_dying_objects_can_wake_the_last_threads() {
        with_threads(|mut program| {
            let endpoint = program.slot(ENDPOINT);
            for index in [CLIENT, SERVER, OTHER] {
                make(&mut program, index, recv(ENDPOINT, 0));
            }
            switch_to(&mut program, 2);
            let _ = program.core.revoke(endpoint, &mut steps(9));
            program.core.delete(endpoint);
            program.core.stop(program.slot(2)).unwrap();
            assert_eq!(program.core.schedule(), None);
            let _ = program.core.sweep(&mut steps(1));
            assert_eq!(program.core.schedule(), Some(program.object(CLIENT)));
            assert_eq!(result(&program, CLIENT), Error::Cancelled.number());
        });
    }

    #[test]
    #[should_panic(expected = "would be in two queues")]
    fn a_thread_in_a_queue_cannot_be_woken() {
        with_threads(|mut program| {
            let client = program.object(CLIENT);
            let (mem, watched) = program.core.parts();
            watched.threads.make_ready(mem, client);
        });
    }

    /// The slots of the random test: four Threads, two Endpoints, two Notifications,
    /// two Replies and two Pages, each with a slot for a copy.
    const THREADS: [u64; 4] = [2, CLIENT, SERVER, OTHER];

    /// Returns the type of the object that slot `index` holds in the random test, or
    /// `None` for a copy.
    fn random_type(index: u64) -> Option<ObjectType> {
        match index {
            20 | 21 => Some(ObjectType::Endpoint),
            24 | 25 => Some(ObjectType::Notification),
            28 | 29 => Some(ObjectType::Reply),
            32 | 33 => Some(ObjectType::Page),
            _ => None,
        }
    }

    /// Does one random thing as the current Thread. Returns the number of a call for
    /// messages that has succeeded or that waits.
    fn random_step(program: &mut Program, numbers: &mut Numbers) -> Option<u64> {
        let slot = 20 + numbers.below(16);
        let mut index = numbers.one_of(&THREADS);
        if program.core.cap(program.slot(index)) == Cap::Empty {
            index = 2;
        }
        let (shares, number) = (program.slot(SHARES), numbers.below(3));
        match numbers.below(27) {
            0 => program.core.stop(program.slot(index)).unwrap(),
            1 => program.core.start(program.slot(index)).unwrap(),
            2 => program.core.delete(program.slot(slot)),
            3 => {
                let badge = numbers.one_of(&[0, 1, 2, 4]);
                let source = slot & !2;
                let (source, target) = (program.slot(source), program.slot(source | 2));
                let rights = Rights::from_bits(numbers.one_of(&[7, 7, 6, 3, 1]));
                let _ = program.core.copy(source, target, rights, badge);
            }
            4 => {
                let _ = program.core.fault([14, 1, 2, 3]);
            }
            5 => {
                let (thread, source) = (program.slot(index), program.slot(20 + (slot & 3)));
                let _ = program.core.attach(thread, 3, source);
            }
            6 => {
                let _ = program.core.revoke(program.slot(slot), &mut steps(1));
            }
            7 => {
                let priority = Priority::new(numbers.one_of(&[39, 40, 40, 41])).unwrap();
                program
                    .core
                    .set_priority(program.slot(index), priority)
                    .unwrap();
            }
            8 if index != 2 => program.core.delete(program.slot(index)),
            // Everything but the first Thread was made from this Untyped.
            9 if numbers.below(4) == 0 => {
                let budget = u32::try_from(1 + numbers.below(30)).unwrap();
                let _ = program.core.revoke(program.slot(4), &mut steps(budget));
            }
            10 | 11 => {
                let thread = program.slot(index);
                program.core.use_share(thread, shares, number).unwrap();
            }
            12 => {
                let amount = Amount::new(numbers.one_of(&[0, 10, 100])).unwrap();
                let run = program
                    .core
                    .set_share(shares, number, amount, &mut steps(1));
                assert!(run.is_ok());
            }
            _ => return random_message(program, numbers),
        }
        None
    }

    /// Makes one random call for messages. Returns its number unless it has failed.
    fn random_message(program: &mut Program, numbers: &mut Numbers) -> Option<u64> {
        let [endpoint, notification, reply, page] =
            [20, 24, 28, 32].map(|first| first + numbers.below(4));
        let number = number::SEND + numbers.below(7);
        let first = match number {
            number::REPLY => reply,
            number::SIGNAL | number::WAIT => notification,
            _ => endpoint,
        };
        let call = Call {
            number,
            first,
            label: numbers.below(2),
            words: [1, 2, 3, 4],
            capability: numbers.one_of(&[0, 0, page, endpoint]),
            target: numbers.one_of(&[0, 20 + numbers.0 % 16]),
            reply: numbers.one_of(&[0, reply, reply, reply]),
            notification: numbers.one_of(&[0, notification]),
        };
        let caller = program.core.current()?;
        program.core.save_registers(&call.registers());
        handle(&mut program.core, &mut steps(1));
        let result = load_registers(program.core.mem(), caller)[F.number];
        (result == 0).then_some(number)
    }

    /// Makes sure that a Thread is current, and that the objects exist.
    fn refill(program: &mut Program, numbers: &mut Numbers) {
        for index in 20..36 {
            if let Some(kind) = random_type(index)
                && program.core.cap(program.slot(index)) == Cap::Empty
                && numbers.below(8) == 0
            {
                program.retype(kind, 1, index);
            }
        }
        for index in [CLIENT, SERVER, OTHER] {
            if program.core.cap(program.slot(index)) == Cap::Empty && numbers.below(4) == 0 {
                program.make_thread(index, 40);
                program.core.start(program.slot(index)).unwrap();
            }
        }
        while program.core.schedule().is_none() {
            // As the kernel does before it gives up.
            if program.core.sweep(&mut steps(1)) == Progress::Done {
                let slot = program.slot(2);
                program.core.stop(slot).unwrap();
                program.core.start(slot).unwrap();
            }
        }
    }

    /// Counts the Threads of the random test whose last call has returned signals
    /// instead of a message.
    fn with_signals(program: &Program) -> usize {
        let alive = THREADS
            .into_iter()
            .filter(|index| program.core.cap(program.slot(*index)) != Cap::Empty);
        alive
            .filter(|index| registers(program, *index)[F.arrived] == abi::arrived::SIGNAL)
            .count()
    }

    #[test]
    fn random_messages_keep_the_rules() {
        let (seeds, length) = if cfg!(miri) { (1, 30) } else { (60, 400) };
        let mut successes = [0; 7];
        // How often a signal has ended a wait for a message, or come before one.
        let mut signals = 0;
        for seed in 1..=seeds {
            with_program(|mut program| {
                let mut numbers = Numbers(0x9e37_79b9_7f4a_7c15 ^ seed);
                program.add_shares();
                for index in [CLIENT, SERVER, OTHER] {
                    program.make_thread(index, 40);
                }
                for step in 0..length {
                    refill(&mut program, &mut numbers);
                    program.core.charge(numbers.below(400));
                    let before = with_signals(&program);
                    if let Some(number) = random_step(&mut program, &mut numbers) {
                        successes[usize::try_from(number - number::SEND).unwrap()] += 1;
                    }
                    signals += usize::from(with_signals(&program) > before);
                    if !cfg!(miri) {
                        assert_eq!(program.broken_rule(), None, "seed {seed}, step {step}");
                    }
                    if numbers.below(4) == 0 {
                        let _ = program.core.sweep(&mut steps(1));
                        program.check_rules();
                    }
                }
            });
        }
        if !cfg!(miri) {
            assert!(successes.iter().all(|count| *count >= 30), "{successes:?}");
            assert!(signals >= 30, "{signals}");
        }
    }

    // The tests from here on use the functions for waiting directly, on RAM that is
    // zero apart from what they put there. No capability names these objects.

    /// Three Threads.
    const THREE: [PhysAddr; 3] = [
        PhysAddr::new(0x1000),
        PhysAddr::new(0x1800),
        PhysAddr::new(0x2000),
    ];
    /// An Endpoint or Notification, a Reply, and a Notification for a receiver.
    const OBJECT: PhysAddr = PhysAddr::new(0x2800);
    const ITS_REPLY: PhysAddr = PhysAddr::new(0x2840);
    const ITS_NOTIFICATION: PhysAddr = PhysAddr::new(0x2880);

    /// Starts without any Thread, for a processor on which the result of a call goes into
    /// the register at this position.
    fn scheduler(result: usize) -> Scheduler {
        let mut machine = MACHINE;
        machine.registers.number = result;
        Scheduler::new(&machine)
    }

    fn with_clear_ram(test: impl FnOnce(Window)) {
        with_window(0x1000, 2, |mut mem| {
            mem.clear(PhysAddr::new(0x1000), 0x2000);
            test(mem);
        });
    }

    /// Checks that the queue of [`OBJECT`] holds exactly `expected`, in this order and
    /// as a ring.
    fn check_ring(mem: &Window, expected: &[PhysAddr]) {
        check_ring_at(mem, OBJECT.plus(WAITING), expected);
    }

    /// The same for the ring whose first Thread this word names.
    fn check_ring_at(mem: &Window, ring: PhysAddr, expected: &[PhysAddr]) {
        assert_eq!(load_first(mem, ring), expected.first().copied());
        let mut previous = expected.last().copied();
        for (position, thread) in expected.iter().enumerate() {
            let next = expected.get(position + 1).or(expected.first()).copied();
            assert_eq!(load_link(mem, *thread, PREVIOUS), previous);
            assert_eq!(load_link(mem, *thread, NEXT), next);
            previous = Some(*thread);
        }
    }

    /// Three Threads join a queue, and leave it in each of the 6 orders. It is a ring
    /// after each step, the others keep their order, and who has left has no links.
    #[test]
    fn a_ring_stays_a_ring() {
        for (first, second) in [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (2, 1)] {
            with_clear_ram(|mut mem| {
                for (number, thread) in THREE.into_iter().enumerate() {
                    join_ring(&mut mem, OBJECT.plus(WAITING), thread);
                    check_ring(&mem, &THREE[..=number]);
                }
                let mut left = THREE.to_vec();
                for position in [first, second, 0] {
                    let gone = left.remove(position);
                    leave_ring(&mut mem, OBJECT.plus(WAITING), gone);
                    check_ring(&mem, &left);
                    assert_eq!(load_link(&mem, gone, NEXT), None);
                    assert_eq!(load_link(&mem, gone, PREVIOUS), None);
                }
            });
        }
    }

    /// Callers move to the end of a queue, for every way to divide three Threads. Then
    /// each of them can leave the one ring.
    #[test]
    fn callers_move_to_the_end_of_the_queue() {
        for in_queue in 0..=THREE.len() {
            for leaves in 0..THREE.len() {
                with_clear_ram(|mut mem| {
                    let (queue, callers) = THREE.split_at(in_queue);
                    for thread in callers {
                        join_ring(&mut mem, OBJECT.plus(CALLERS), *thread);
                    }
                    for thread in queue {
                        join_ring(&mut mem, OBJECT.plus(WAITING), *thread);
                    }
                    check_ring(&mem, queue);
                    check_ring_at(&mem, OBJECT.plus(CALLERS), callers);
                    move_callers(&mut mem, OBJECT);
                    assert_eq!(load_callers(&mem, OBJECT), None);
                    check_ring(&mem, &THREE);
                    let mut left = THREE.to_vec();
                    let gone = left.remove(leaves);
                    leave_ring(&mut mem, OBJECT.plus(WAITING), gone);
                    check_ring(&mem, &left);
                });
            }
        }
    }

    /// Returns every wait that rules 17 and 18 allow. The badges and the words are only
    /// samples of all numbers there are.
    fn every_wait() -> [Wait; 10] {
        let place = Some(OBJECT);
        let reply = Some(ITS_REPLY);
        let waits = [
            (State::Sending, place, None, 42, [0; 4]),
            (State::Calling, place, None, u64::MAX, [0; 4]),
            (State::Faulting, place, None, 43, [14, 0, u64::MAX, 15]),
            (State::Receiving, place, None, 0, [0; 4]),
            (State::Receiving, place, reply, 0, [0; 4]),
            (State::AwaitingAnswer, place, reply, 0, [0; 4]),
            (State::AwaitingFaultAnswer, place, reply, 0, [0; 4]),
            (State::AwaitingSignal, place, None, 0, [0; 4]),
        ]
        .map(|(state, place, reply, badge, words)| Wait {
            state,
            place,
            reply,
            badge,
            words,
            notification: None,
        });
        // A receiver can have a Notification too, with and without a Reply.
        let notification = Some(ITS_NOTIFICATION);
        let [_, _, _, alone, with_reply, _, _, _] = waits;
        let [alone, with_reply] = [alone, with_reply].map(|wait| Wait {
            notification,
            ..wait
        });
        let [a, b, c, d, e, f, g, h] = waits;
        [a, b, c, d, e, alone, with_reply, f, g, h]
    }

    /// Checks that a Thread waits for nothing, is in no queue, and no object names it.
    fn check_free(mem: &Window, thread: PhysAddr) {
        assert_eq!(load_wait(mem, thread), Wait::NONE);
        for link in [NEXT, PREVIOUS] {
            assert_eq!(load_link(mem, thread, link), None);
        }
        for object in [OBJECT, ITS_REPLY, ITS_NOTIFICATION] {
            assert_eq!(load_waiting(mem, object), None);
        }
        assert_eq!(load_callers(mem, OBJECT), None);
    }

    /// Ending any wait leaves no link in either direction, and the Thread Stopped.
    /// Only the result of a call changes, and after a fault no register at all.
    ///
    /// This tries every wait with every position of the result. **Samples only** are
    /// the badge, the words about a fault, and the values of the registers. The
    /// functions copy these and never decide by them.
    #[test]
    fn ending_a_wait_leaves_nothing_behind() {
        let [thread, _, _] = THREE;
        let before: [u64; REGISTERS] = core::array::from_fn(|position| 0x100 + position as u64);
        for wait in every_wait() {
            for result in 0..REGISTERS {
                with_clear_ram(|mut mem| {
                    store_registers(&mut mem, thread, &before);
                    let mut threads = scheduler(result);
                    start_wait(&mut mem, &mut threads, thread, wait);
                    assert_eq!(load_wait(&mem, thread), wait);
                    let named = |by: Option<PhysAddr>| by.and(Some(thread));
                    // The callers of a live Endpoint have a ring of their own.
                    let awaits = [State::AwaitingAnswer, State::AwaitingFaultAnswer];
                    let is_caller = awaits.contains(&wait.state);
                    let (caller, waiting) = if is_caller {
                        (wait.place, None)
                    } else {
                        (None, wait.place)
                    };
                    assert_eq!(load_waiting(&mem, OBJECT), named(waiting));
                    assert_eq!(load_callers(&mem, OBJECT), named(caller));
                    assert_eq!(load_waiting(&mem, ITS_REPLY), named(wait.reply));
                    let receiver = load_waiting(&mem, ITS_NOTIFICATION);
                    assert_eq!(receiver, named(wait.notification));
                    let is_used = wait.notification.is_some();
                    assert_eq!(has_receiver(&mem, ITS_NOTIFICATION), is_used);

                    let was_in_a_call = end_wait(&mut mem, &mut threads, thread);
                    check_free(&mem, thread);
                    let error = error_after(wait.state);
                    assert_eq!(was_in_a_call, error.is_some());
                    let mut expected = before;
                    if let Some(error) = error {
                        expected[result] = error.number();
                    }
                    assert_eq!(load_registers(&mem, thread), expected, "{wait:?}");
                });
            }
        }
    }

    /// When a Reply dies, it and its Thread forget each other. A Thread that waits to
    /// receive stays in its queue. Any other is Ready after a call and Stopped after
    /// a fault. These are all waits with a Reply.
    #[test]
    fn a_dying_reply_lets_go_of_its_thread() {
        let [thread, _, _] = THREE;
        let mut states = Vec::new();
        for wait in every_wait() {
            if wait.reply.is_none() {
                continue;
            }
            states.push(wait.state);
            with_clear_ram(|mut mem| {
                let mut threads = scheduler(0);
                start_wait(&mut mem, &mut threads, thread, wait);
                forget_reply(&mut mem, &mut threads, ITS_REPLY);
                assert_eq!(load_waiting(&mem, ITS_REPLY), None);
                let expected = match wait.state {
                    State::Receiving => {
                        check_ring(&mem, &[thread]);
                        Wait {
                            reply: None,
                            ..wait
                        }
                    }
                    State::AwaitingAnswer => Wait {
                        state: State::Ready,
                        ..Wait::NONE
                    },
                    _ => {
                        check_free(&mem, thread);
                        Wait::NONE
                    }
                };
                assert_eq!(load_wait(&mem, thread), expected);
            });
        }
        let expected = [
            State::Receiving,
            State::Receiving,
            State::AwaitingAnswer,
            State::AwaitingFaultAnswer,
        ];
        assert_eq!(states, expected);
    }

    /// When a Notification dies, it and its receiver forget each other, and nothing
    /// else about the wait changes. Without a receiver, nothing happens.
    #[test]
    fn a_dying_notification_lets_go_of_its_receiver() {
        let [thread, _, _] = THREE;
        for wait in every_wait() {
            with_clear_ram(|mut mem| {
                let mut threads = scheduler(0);
                start_wait(&mut mem, &mut threads, thread, wait);
                forget_receiver(&mut mem, ITS_NOTIFICATION);
                assert_eq!(load_waiting(&mem, ITS_NOTIFICATION), None);
                let expected = Wait {
                    notification: None,
                    ..wait
                };
                assert_eq!(load_wait(&mem, thread), expected);
                let ring = ring_of(&mem, OBJECT, wait.state);
                check_ring_at(&mem, ring, &[thread]);
                if wait.reply.is_some() {
                    assert_eq!(load_waiting(&mem, ITS_REPLY), Some(thread));
                }
            });
        }
    }
}
