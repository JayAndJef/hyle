//! Messages, signals and faults: who waits where, and how a wait ends.
//!
//! `docs/spec/messages.md` specifies them, and `docs/design/messages.md` explains
//! what is kept where. A message stays in the saved registers of its sender. Only
//! what the registers do not hold has fields of its own:
//!
//! | Bytes of a Thread | Hold |
//! |---|---|
//! | 272, 280 | The next and the previous Thread, also in the queues here |
//! | 488 | The Endpoint or Notification where it waits |
//! | 496 | The Reply whose answer it awaits, or with which it waits to receive |
//! | 504 | The badge of its message |
//! | 512 to 543 | The four words of the message about its fault |
//!
//! | Bytes | Of an Endpoint | Of a Notification | Of a Reply |
//! |---|---|---|---|
//! | 0 to 47 | Zero while it lives | Zero while it lives | Zero |
//! | 48 | The first waiting Thread | The first waiting Thread | Its Thread |
//! | 56 | Zero while it lives | The bits while it lives | Zero |
//!
//! Addresses are stored plus 1, and 0 means none. The rules 16 to 18 of the
//! invariants say how all of this fits together.

use abi::{Error, SlotName};

use crate::addr::{PhysAddr, SizeBits};
use crate::cap::{Cap, Rights};
use crate::mem::Window;
use crate::ops::Core;
use crate::slot::{SlotAddr, decode_address, encode_address};
use crate::thread::{
    NEXT, PREVIOUS, Scheduler, State, load_link, load_register, load_state, store_link,
    store_register, store_state,
};

/// Where in a Thread the object is at which it waits.
const PLACE: u64 = 488;
/// Where its Reply is.
const REPLY: u64 = 496;
/// Where the badge of its message is.
const BADGE: u64 = 504;
/// Where the words about its fault are.
const WORD_OFFSETS: [u64; 4] = [512, 520, 528, 536];

/// Where an Endpoint or Notification remembers its first waiting Thread, and a
/// Reply its Thread. The header of a dying object has its `position` there, so a
/// Thread can leave a dying object in the same way as a live one.
const WAITING: u64 = 48;
/// Where a Notification has its bits.
const BITS: u64 = 56;

/// What a Thread waits for, and what the kernel keeps for it until then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Wait {
    /// What the Thread does. [`State::Stopped`] if it does not wait.
    pub state: State,
    /// The Endpoint or Notification in whose queue it is.
    pub place: Option<PhysAddr>,
    /// The Reply whose answer it awaits, or with which it waits to receive.
    pub reply: Option<PhysAddr>,
    /// The badge that the receiver of its message gets.
    pub badge: u64,
    /// The words of the message about its fault.
    pub words: [u64; 4],
}

impl Wait {
    /// It waits for nothing.
    pub(crate) const NONE: Self = Self {
        state: State::Stopped,
        place: None,
        reply: None,
        badge: 0,
        words: [0; 4],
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
}

/// Changes which Reply a Thread names, and nothing else.
fn store_reply(mem: &mut Window, thread: PhysAddr, reply: Option<PhysAddr>) {
    mem.write_word(thread.plus(REPLY), encode_address(reply));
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
    }
}

/// Reads the first Thread that waits at an Endpoint or Notification, or the Thread
/// of a Reply, as it is stored.
pub(crate) fn load_raw_waiting(mem: &Window, object: PhysAddr) -> u64 {
    mem.read_word(object.plus(WAITING))
}

/// Returns the first Thread that waits at an Endpoint or Notification, or the
/// Thread of a Reply.
pub(crate) fn load_waiting(mem: &Window, object: PhysAddr) -> Option<PhysAddr> {
    decode_address(load_raw_waiting(mem, object), SizeBits::THREAD)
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

/// Adds a Thread at the end of the queue of an Endpoint or Notification. It must
/// not be in any queue.
///
/// The queue is a ring: the last Thread's `next` is the first one, and the first
/// one's `previous` is the last. So the object needs only one word for both ends.
fn join_ring(mem: &mut Window, object: PhysAddr, thread: PhysAddr) {
    let Some(first) = load_waiting(mem, object) else {
        store_link(mem, thread, NEXT, Some(thread));
        store_link(mem, thread, PREVIOUS, Some(thread));
        store_waiting(mem, object, Some(thread));
        return;
    };
    let last = ring_link(mem, first, PREVIOUS);
    store_link(mem, thread, NEXT, Some(first));
    store_link(mem, thread, PREVIOUS, Some(last));
    store_link(mem, last, NEXT, Some(thread));
    store_link(mem, first, PREVIOUS, Some(thread));
}

/// Takes a Thread out of the queue of the Endpoint or Notification where it is, and
/// clears its links. The others keep their order.
fn leave_ring(mem: &mut Window, object: PhysAddr, thread: PhysAddr) {
    let next = ring_link(mem, thread, NEXT);
    let previous = ring_link(mem, thread, PREVIOUS);
    if next == thread {
        store_waiting(mem, object, None);
    } else {
        store_link(mem, previous, NEXT, Some(next));
        store_link(mem, next, PREVIOUS, Some(previous));
        if load_waiting(mem, object) == Some(thread) {
            store_waiting(mem, object, Some(next));
        }
    }
    store_link(mem, thread, NEXT, None);
    store_link(mem, thread, PREVIOUS, None);
}

/// Reads one link of a Thread that is in the queue of an Endpoint or Notification.
/// Stops the kernel if there is none, because a ring has no end.
fn ring_link(mem: &Window, thread: PhysAddr, link: u64) -> PhysAddr {
    let to = load_link(mem, thread, link);
    assert!(
        to.is_some(),
        "{thread:?} is not in the queue where it waits"
    );
    to.unwrap_or(thread)
}

/// Makes a Thread wait, in every place that `wait` names. The current Thread is not
/// current any more then.
///
/// It is Stopped in between, so it is never in a queue while it is Running, and
/// never in two queues.
pub(crate) fn start_wait(mem: &mut Window, threads: &mut Scheduler, thread: PhysAddr, wait: Wait) {
    threads.stop(mem, thread);
    store_wait(mem, thread, wait);
    if let Some(reply) = wait.reply {
        store_waiting(mem, reply, Some(thread));
    }
    if let Some(place) = wait.place {
        join_ring(mem, place, thread);
    }
}

/// Takes a Thread out of whatever it waits for, and leaves it Stopped. Its Reply is
/// free then. No register changes. Returns what it was waiting for.
pub(crate) fn leave_wait(mem: &mut Window, thread: PhysAddr) -> Wait {
    let wait = load_wait(mem, thread);
    if let Some(place) = wait.place {
        leave_ring(mem, place, thread);
    }
    if let Some(reply) = wait.reply {
        store_waiting(mem, reply, None);
    }
    store_wait(mem, thread, Wait::NONE);
    wait
}

/// Ends the wait of a Thread early, and leaves it Stopped. Returns `true` if it
/// waited in a call. That call then has an error as its result, in the register at
/// position `result`. After a fault no register changes, because the Thread may
/// still need all of them.
pub(crate) fn end_wait(mem: &mut Window, thread: PhysAddr, result: usize) -> bool {
    let error = match leave_wait(mem, thread).state {
        State::Sending | State::Calling | State::Receiving | State::AwaitingSignal => {
            Error::Cancelled
        }
        State::AwaitingAnswer => Error::NoReply,
        State::Faulting | State::AwaitingFaultAnswer => return false,
        // These wait for nothing.
        State::Stopped | State::Ready | State::Running => return false,
    };
    store_register(mem, thread, result, error.number());
    true
}

/// Ends the wait of a Thread because what it waits for is gone. If it waited in a
/// call, that returns with an error. After a fault, the Thread is Stopped.
pub(crate) fn cancel(mem: &mut Window, threads: &mut Scheduler, thread: PhysAddr) {
    if end_wait(mem, thread, threads.result()) {
        threads.make_ready(mem, thread);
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
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `endpoint` does not hold an
    /// Endpoint, `MissingRight` without the Read right, `EmptySlot` or `WrongKind`
    /// if `reply` does not hold a Reply, `ReplyInUse` if a Thread uses it.
    pub fn recv(&mut self, endpoint: SlotAddr, reply: Option<SlotAddr>) -> Result<(), Error> {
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
        self.receive(receiver, endpoint, reply);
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
    /// same Reply.
    ///
    /// # Errors
    /// First those that [`Core::recv`] has for `endpoint`. Then those that
    /// [`Core::reply`] has, but `ReplyInUse` instead of `NoCaller`, and only if a
    /// Thread waits to receive with this Reply.
    pub fn reply_recv(
        &mut self,
        endpoint: SlotAddr,
        reply: SlotAddr,
        with_capability: Option<SlotAddr>,
    ) -> Result<(), Error> {
        let receiver = self.current().ok_or(Error::EmptySlot)?;
        let endpoint = self.endpoint_to_receive(endpoint)?;
        let reply = self.reply_object(reply)?;
        self.ensure_can_send(with_capability)?;
        if let Some(caller) = self.caller(reply)? {
            self.answer(receiver, caller);
        }
        // The answer has only filled an empty slot at most. So the Endpoint and the
        // Reply still live.
        self.receive(receiver, endpoint, Some(reply));
        Ok(())
    }

    /// Sets the bits of the capability's badge in a Notification, or gives them to
    /// the first Thread that waits there. Never waits.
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
        let bits = if badge == 0 { 1 } else { badge };
        let format = self.machine().registers;
        let (mem, watched) = self.parts();
        if let Some(thread) = load_waiting(mem, object) {
            leave_wait(mem, thread);
            store_register(mem, thread, format.number, 0);
            store_register(mem, thread, format.badge, bits);
            watched.threads.make_ready(mem, thread);
        } else {
            let old = load_bits(mem, object);
            store_bits(mem, object, old | bits);
        }
        Ok(())
    }

    /// Takes all bits that are set in a Notification, or waits until some are.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if the slot does not hold a
    /// Notification, `MissingRight` without the Read right.
    pub fn wait(&mut self, notification: SlotAddr) -> Result<(), Error> {
        let thread = self.current().ok_or(Error::EmptySlot)?;
        let (object, rights, _) = self.notification(notification)?;
        if !rights.read {
            return Err(Error::MissingRight);
        }
        let position = self.machine().registers.badge;
        let (mem, watched) = self.parts();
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
                reply: None,
                badge,
                words,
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
                let reply = leave_wait(mem, receiver).reply;
                self.pass(sender, wait, receiver, reply)
            }
            _ => {
                start_wait(mem, &mut watched.threads, sender, wait);
                Ok(())
            }
        }
    }

    /// Lets the current Thread `receiver` take the message of the first Thread that
    /// sends at the Endpoint. If there is none, `receiver` waits. No Thread uses
    /// `reply`.
    fn receive(&mut self, receiver: PhysAddr, endpoint: PhysAddr, reply: Option<PhysAddr>) {
        let position = self.machine().registers.number;
        let (mem, watched) = self.parts();
        match load_waiting(mem, endpoint) {
            Some(sender) if load_state(mem, sender) != State::Receiving => {
                let wait = leave_wait(mem, sender);
                if let Err(error) = self.pass(sender, wait, receiver, reply) {
                    // This is the result of the sender's call, not of the receiver's.
                    let (mem, _) = self.parts();
                    store_register(mem, sender, position, error.number());
                }
            }
            _ => {
                let wait = Wait {
                    state: State::Receiving,
                    place: Some(endpoint),
                    reply,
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
        threads.make_ready(mem, receiver);
        if wait.state == State::Sending {
            threads.make_ready(mem, sender);
            return Ok(());
        }
        if reply.is_some() {
            let state = if is_fault {
                State::AwaitingFaultAnswer
            } else {
                State::AwaitingAnswer
            };
            let wait = Wait {
                state,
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
        let (mem, _) = self.parts();
        let goes_on = match leave_wait(mem, caller).state {
            State::AwaitingFaultAnswer => {
                let label = self.machine().registers.label;
                load_register(self.mem(), sender, label) == 0
            }
            _ => {
                self.deliver(sender, caller, 0, None);
                true
            }
        };
        if goes_on {
            let (mem, watched) = self.parts();
            watched.threads.make_ready(mem, caller);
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
    fn notification(&self, slot: SlotAddr) -> Result<(PhysAddr, Rights, u64), Error> {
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
