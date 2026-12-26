//! Messages, signals and faults, as `docs/spec/messages.md` describes them.
//!
//! Who waits where is one list of Threads for each Endpoint and Notification, and one
//! of the callers of each live Endpoint. A Reply has no record of its own: the Thread that names it is found by searching.
//! Which Thread uses a Notification in `recv` or `reply_recv` is a list of pairs.

use std::collections::BTreeMap;

use abi::Error;
use kcore::cap::Rights;

use super::{Capability, Kind, Model, Place, SLOT, State};
use crate::common::device::Work;

/// "`0xfa17`, the number for faults".
const FAULT: u64 = 0xfa17;

/// What a message carries besides the badge.
#[derive(Clone, Copy, Debug)]
enum Content {
    /// The label, the words and the capability that this Thread has named in its
    /// registers. "The kernel looks at both slots when the message passes."
    Of(u64),
    /// The words about a fault.
    Fault([u64; 4]),
}

/// Who waited for the other one. Only the tally needs this.
#[derive(Clone, Copy, Debug)]
enum First {
    Sender,
    Receiver,
}

impl Model {
    /// Makes one of the calls 15 to 28 for the current Thread, from its saved
    /// registers, and puts the result there. Returns what is left to do for the
    /// `kernel` crate.
    ///
    /// # Panics
    /// For any other call.
    pub fn handle(&mut self) -> Option<Work> {
        let caller = self.current?;
        let format = self.rules.format;
        let registers = self.threads[&caller].registers;
        // "0 for success, otherwise the number of the error". The design stores
        // the 0 first, so it is there while the Thread waits.
        self.put(caller, format.number, 0);
        let result = match registers[format.number] {
            number @ (22..=28 | 32) => self.device_call(caller, number),
            number => self.message_call(caller, number).map(|()| None),
        };
        result.unwrap_or_else(|error| {
            self.put(caller, format.number, error.number());
            None
        })
    }

    fn message_call(&mut self, caller: u64, number: u64) -> Result<(), Error> {
        let format = self.rules.format;
        let registers = self.threads[&caller].registers;
        let first = registers[format.arguments[0]];
        let capability = registers[format.capability];
        let reply = registers[format.reply];
        let notification = registers[format.arrived];
        match number {
            // send and call
            15 | 16 => {
                let endpoint = self.named(caller, first)?;
                let capability = self.named_or_none(caller, capability)?;
                let (at, rights, badge) = self.with_rights(endpoint, Kind::Endpoint)?;
                if !rights.write {
                    return Err(Error::MissingRight);
                }
                if let Some(slot) = capability {
                    self.can_be_sent(slot)?;
                    if !rights.extra {
                        return Err(Error::MissingRight);
                    }
                }
                let state = match number {
                    15 => State::Sending { at, badge },
                    _ => State::Calling { at, badge },
                };
                self.send(caller, state);
                Ok(())
            }
            // recv
            17 => {
                let endpoint = self.named(caller, first)?;
                let reply = self.named_or_none(caller, reply)?;
                let notification = self.named_or_none(caller, notification)?;
                let at = self.may_receive(endpoint)?;
                let reply = match reply {
                    Some(slot) => Some(self.cap_of(slot, Kind::Reply)?.address),
                    None => None,
                };
                if reply.is_some_and(|reply| self.user_of(reply).is_some()) {
                    return Err(Error::ReplyInUse);
                }
                let bell = self.may_use(notification)?;
                self.receive(caller, at, reply, bell);
                Ok(())
            }
            // reply
            18 => {
                let reply = self.named(caller, first)?;
                let capability = self.named_or_none(caller, capability)?;
                let reply = self.cap_of(reply, Kind::Reply)?.address;
                if let Some(slot) = capability {
                    self.can_be_sent(slot)?;
                }
                let waits = self.user_of(reply).ok_or(Error::NoCaller)?;
                if self.receives(waits) {
                    return Err(Error::NoCaller);
                }
                self.answer(caller, waits);
                Ok(())
            }
            // reply_recv. AMBIGUOUS: whether the slot of the Reply or that of the
            // capability is found first, and whether `ReplyInUse` comes before the
            // checks of the capability. This follows the order in which the call
            // lists its arguments, and puts `ReplyInUse` where `NoCaller` is.
            19 => {
                let endpoint = self.named(caller, first)?;
                let reply = self.named(caller, reply)?;
                let capability = self.named_or_none(caller, capability)?;
                let notification = self.named_or_none(caller, notification)?;
                let at = self.may_receive(endpoint)?;
                let reply = self.cap_of(reply, Kind::Reply)?.address;
                if let Some(slot) = capability {
                    self.can_be_sent(slot)?;
                }
                let user = self.user_of(reply);
                if user.is_some_and(|waits| self.receives(waits)) {
                    return Err(Error::ReplyInUse);
                }
                let bell = self.may_use(notification)?;
                // "If bits of the Notification are set already, the answer is sent
                // first, and then the call returns the signal."
                match user {
                    Some(waits) => self.answer(caller, waits),
                    None => self.happened("reply_recv without a caller".to_owned()),
                }
                self.receive(caller, at, Some(reply), bell);
                Ok(())
            }
            // signal
            20 => {
                let slot = self.named(caller, first)?;
                let (at, rights, badge) = self.with_rights(slot, Kind::Notification)?;
                if !rights.write {
                    return Err(Error::MissingRight);
                }
                // "A capability without a badge sets bit 0."
                self.signal(at, if badge == 0 { 1 } else { badge });
                Ok(())
            }
            // wait
            21 => {
                let slot = self.named(caller, first)?;
                let (at, rights, _) = self.with_rights(slot, Kind::Notification)?;
                if !rights.read {
                    return Err(Error::MissingRight);
                }
                // "`wait` fails in the same way while a receiver uses it."
                if self.receivers.contains_key(&at) {
                    return Err(Error::NotificationInUse);
                }
                match self.bits.remove(&at) {
                    Some(bits) => {
                        self.happened("wait finds bits".to_owned());
                        self.put(caller, format.badge, bits);
                    }
                    None => self.begin_wait(caller, State::AwaitingSignal { at }),
                }
                Ok(())
            }
            other => panic!("the model does not know call {other}"),
        }
    }

    /// The current Thread caused a fault. Returns whether anybody is told.
    pub fn fault(&mut self, words: [u64; 4]) -> bool {
        let Some(thread) = self.current else {
            return false;
        };
        // "If slot 3 holds no Endpoint with the Write right, the Thread is
        // Stopped, and nobody is told."
        let handler = self.with_rights(thread + 3 * SLOT, Kind::Endpoint);
        let Some((at, _, badge)) = handler.ok().filter(|(_, rights, _)| rights.write) else {
            self.halt(thread, "is stopped");
            return false;
        };
        self.send(thread, State::Faulting { at, badge, words });
        true
    }

    // Finding and checking slots.

    /// Finds the slot that a Thread calls `table:index`. "The value 0 means the
    /// caller's own CapTable, which slot 1 of its Thread names."
    pub fn named(&self, thread: u64, name: u64) -> Result<u64, Error> {
        let own = thread + SLOT;
        let via = match name >> 32 {
            0 => own,
            index => self.find(Place::Table { via: own, index })?,
        };
        let index = name & 0xffff_ffff;
        self.find(Place::Table { via, index })
    }

    /// "Each of these can be 0 for none."
    pub(super) fn named_or_none(&self, thread: u64, name: u64) -> Result<Option<u64>, Error> {
        if name == 0 {
            return Ok(None);
        }
        self.named(thread, name).map(Some)
    }

    pub(super) fn with_rights(&self, slot: u64, kind: Kind) -> Result<(u64, Rights, u64), Error> {
        let cap = self.cap_of(slot, kind)?;
        Ok((cap.address, cap.rights.unwrap(), cap.badge))
    }

    fn may_receive(&self, slot: u64) -> Result<u64, Error> {
        let (at, rights, _) = self.with_rights(slot, Kind::Endpoint)?;
        if rights.read {
            Ok(at)
        } else {
            Err(Error::MissingRight)
        }
    }

    /// "the slot holds a Notification with the Read right, and no Thread waits there,
    /// neither in `wait` nor in a `recv` or `reply_recv` that has named it".
    fn may_use(&self, notification: Option<u64>) -> Result<Option<u64>, Error> {
        let Some(slot) = notification else {
            return Ok(None);
        };
        let (at, rights, _) = self.with_rights(slot, Kind::Notification)?;
        if !rights.read {
            return Err(Error::MissingRight);
        }
        if self.waiting.contains_key(&at) || self.receivers.contains_key(&at) {
            return Err(Error::NotificationInUse);
        }
        Ok(Some(at))
    }

    /// "What cannot be copied cannot be sent: Untypeds and PageTables."
    fn can_be_sent(&self, slot: u64) -> Result<(), Error> {
        match self.cap(slot) {
            None => Err(Error::EmptySlot),
            Some(cap) if matches!(cap.kind, Kind::Untyped | Kind::PageTable) => {
                Err(Error::CannotCopy)
            }
            Some(_) => Ok(()),
        }
    }

    /// Returns the Thread that is connected to a Reply, or that waits to receive
    /// with it.
    pub fn user_of(&self, reply: u64) -> Option<u64> {
        let mut threads = self.threads.iter();
        let user = threads.find(|(_, thread)| thread.state.reply() == Some(reply));
        user.map(|(address, _)| *address)
    }

    fn receives(&self, thread: u64) -> bool {
        matches!(self.threads[&thread].state, State::Receiving { .. })
    }

    // Passing messages.

    /// The first in the list, if it waits as `receiver` says. "Several Threads can
    /// wait at one Endpoint, all as senders or all as receivers. They are served in
    /// the order in which they came".
    fn first_at(&self, at: u64, receiver: bool) -> Option<u64> {
        let first = *self.waiting.get(&at)?.first()?;
        (self.receives(first) == receiver).then_some(first)
    }

    /// Sends the message of a Thread, which is `Sending`, `Calling` or `Faulting`,
    /// or lets it wait in this state.
    fn send(&mut self, sender: u64, state: State) {
        let Some(receiver) = self.first_at(state.at().unwrap(), true) else {
            return self.begin_wait(sender, state);
        };
        let reply = self.threads[&receiver].state.reply();
        if self.notification_of(receiver).is_some() {
            // "When a message comes, the Notification is free again."
            self.happened("a message frees a Notification".to_owned());
        }
        self.leave_list(receiver);
        self.begin_request(receiver, sender, state, reply);
        self.pass(sender, state, receiver, reply, First::Receiver);
        self.wake(receiver);
        self.after_sending(sender, state, reply);
    }

    /// Receives for the current Thread, or lets it wait. With the Notification `bell`,
    /// it takes signals too.
    fn receive(&mut self, receiver: u64, at: u64, reply: Option<u64>, bell: Option<u64>) {
        self.end_request(receiver);
        // "If bits are set already, the call takes them all, clears them and returns at
        // once, also if a message is waiting."
        if let Some(bits) = bell.and_then(|bell| self.bits.remove(&bell)) {
            let message = match self.first_at(at, false) {
                Some(_) => "before a message",
                None => "without a message",
            };
            self.happened(format!("recv finds bits {message}"));
            return self.give_signal(receiver, bits);
        }
        let Some(sender) = self.first_at(at, false) else {
            if let Some(bell) = bell {
                self.happened("a receiver uses a Notification".to_owned());
                self.receivers.insert(bell, receiver);
            }
            return self.begin_wait(receiver, State::Receiving { at, reply });
        };
        let state = self.threads[&sender].state;
        self.leave_list(sender);
        self.begin_request(receiver, sender, state, reply);
        self.pass(sender, state, receiver, reply, First::Sender);
        self.after_sending(sender, state, reply);
    }

    /// What a sender does once somebody has received its message.
    fn after_sending(&mut self, sender: u64, state: State, reply: Option<u64>) {
        let via = state.at().unwrap();
        match (state, reply) {
            // "After `send`, the sender continues as soon as somebody has received
            // the message."
            (State::Sending { .. }, _) => self.wake(sender),
            // "After `call`, it goes on waiting until somebody answers."
            (State::Calling { .. }, Some(reply)) => {
                self.begin_wait(sender, State::AwaitingAnswer { via, reply });
            }
            // "A server can receive without a Reply. A caller then gets `NoReply`
            // at once, although the message has arrived."
            (State::Calling { .. }, None) => {
                self.put(sender, self.rules.format.number, Error::NoReply.number());
                self.wake(sender);
            }
            (State::Faulting { .. }, Some(reply)) => {
                self.begin_wait(sender, State::AwaitingFaultAnswer { via, reply });
            }
            // "It is also Stopped […] if the handler receives without a Reply."
            (State::Faulting { .. }, None) => {
                self.set_state(sender, State::Stopped);
            }
            other => panic!("{other:?} is no sender"),
        }
    }

    /// Passes a message from a sender in this state.
    fn pass(&mut self, from: u64, state: State, to: u64, reply: Option<u64>, first: First) {
        let (kind, badge, content) = match state {
            State::Sending { badge, .. } => ("send", badge, Content::Of(from)),
            State::Calling { badge, .. } => ("call", badge, Content::Of(from)),
            State::Faulting { badge, words, .. } => ("fault", badge, Content::Fault(words)),
            other => panic!("{other:?} is no sender"),
        };
        let capability = self.deliver(content, badge, to);
        let first = match first {
            First::Sender => "sender",
            First::Receiver => "receiver",
        };
        let reply = if reply.is_some() { "a" } else { "no" };
        self.happened(format!(
            "{kind}: {first} first, {reply} Reply, {capability}"
        ));
    }

    /// Writes a message into the registers of `to`, as the table in `abi.md` lists
    /// them. Says for the tally what became of the capability.
    fn deliver(&mut self, content: Content, badge: u64, to: u64) -> &'static str {
        let format = self.rules.format;
        let (label, words, capability) = match content {
            Content::Fault(words) => (FAULT, words, "no capability"),
            Content::Of(from) => {
                let registers = self.threads[&from].registers;
                let words = format.words.map(|place| registers[place]);
                let capability = self.pass_capability(from, to);
                (registers[format.label], words, capability)
            }
        };
        self.put(to, format.number, 0);
        self.put(to, format.badge, badge);
        self.put(to, format.label, label);
        for (place, word) in format.words.into_iter().zip(words) {
            self.put(to, place, word);
        }
        self.put(to, format.capability, 0);
        let arrived = u64::from(capability == "a capability");
        self.put(to, format.arrived, arrived);
        capability
    }

    /// "The sender names a slot of its own, the receiver names an empty slot where
    /// it wants the capability. The kernel puts a copy there, as `copy` does."
    fn pass_capability(&mut self, from: u64, to: u64) -> &'static str {
        let format = self.rules.format;
        let source = self.threads[&from].registers[format.capability];
        let target = self.threads[&to].registers[format.target];
        let Ok(Some(source)) = self.named_or_none(from, source) else {
            return if source == 0 {
                "no capability"
            } else {
                "its slot is gone"
            };
        };
        if self.can_be_sent(source).is_err() {
            return "it cannot be copied any more";
        }
        match self.named_or_none(to, target) {
            Ok(None) => "no slot for the capability",
            Err(_) => "a wrong slot for the capability",
            Ok(Some(target)) => match self.copy(source, target, Rights::ALL, 0) {
                Ok(()) => {
                    if self.cap(target).unwrap().range.is_some() {
                        self.happened("a range arrives with a message".to_owned());
                    }
                    "a capability"
                }
                Err(_) => "a full slot for the capability",
            },
        }
    }

    /// Answers the Thread `to`, which waits for that.
    fn answer(&mut self, from: u64, to: u64) {
        let state = self.threads[&to].state;
        // "Until then, whoever has the Reply can still answer a caller of a dying
        // Endpoint."
        if state.via().is_some_and(|via| self.dying.contains(&via)) {
            self.happened("answer after the Endpoint has died".to_owned());
        }
        self.leave_list(to);
        match state {
            State::AwaitingAnswer { .. } => {
                // "The badge. 0 after `call`".
                let capability = self.deliver(Content::Of(from), 0, to);
                self.happened(format!("answer to a call: {capability}"));
                self.wake(to);
            }
            State::AwaitingFaultAnswer { .. } => {
                let label = self.threads[&from].registers[self.rules.format.label];
                if label == 0 {
                    self.happened("answer to a fault: goes on".to_owned());
                    self.wake(to);
                } else {
                    self.happened("answer to a fault: stops".to_owned());
                    self.set_state(to, State::Stopped);
                }
            }
            other => panic!("{other:?} waits for no answer"),
        }
    }

    /// "If `recv` or `reply_recv` returns a signal, `r15` is 2, `rdi` holds the bits, and
    /// `rsi`, `rdx`, `r10`, `r8`, `r9` and `r12` are 0. `r13` and `r14` are unchanged."
    fn give_signal(&mut self, to: u64, bits: u64) {
        let format = self.rules.format;
        for place in
            format
                .words
                .into_iter()
                .chain([format.number, format.label, format.capability])
        {
            self.put(to, place, 0);
        }
        self.put(to, format.badge, bits);
        self.put(to, format.arrived, 2);
    }

    pub(super) fn signal(&mut self, at: u64, bits: u64) {
        // "The next `signal` or interrupt there wakes the Thread, which leaves the queue.
        // It gets the bits, and the Notification stays clear."
        if let Some(thread) = self.receiver_of(at) {
            self.happened("signal ends a recv".to_owned());
            self.leave_list(thread);
            self.give_signal(thread, bits);
            return self.wake(thread);
        }
        // "If several Threads wait, one `signal` wakes the one that came first. It
        // gets all the bits."
        let first = self.waiting.get(&at).map(|threads| threads[0]);
        if let Some(thread) = first {
            self.happened("signal wakes a Thread".to_owned());
            self.leave_list(thread);
            self.put(thread, self.rules.format.badge, bits);
            self.wake(thread);
        } else {
            self.happened("signal sets bits".to_owned());
            *self.bits.entry(at).or_insert(0) |= bits;
        }
    }

    // Requests, as "Requests" in `processor-time.md` describes them. No Thread uses a share
    // here. So all servers pay for themselves, and only their places in the queues matter.

    /// "When a Thread receives a message from a `call`, it works on this request." "The
    /// receiver has passed no Reply: […] there is no request."
    fn begin_request(&mut self, server: u64, caller: u64, state: State, reply: Option<u64>) {
        if reply.is_some() && !matches!(state, State::Sending { .. }) {
            self.servers.insert(server, caller);
        }
    }

    /// "If the server is Ready at that moment, it goes to the front of its queue, like a
    /// Thread that stops waiting. If the caller is woken too, it goes in front of the
    /// server."
    pub(super) fn end_request(&mut self, server: u64) {
        let is_ready = self.threads[&server].state == State::Ready;
        if self.servers.remove(&server).is_some() && is_ready {
            self.happened("a Ready server is done with its request".to_owned());
            self.leave_queue(server);
            let priority = self.threads[&server].priority;
            let queue = self.queues.entry(priority).or_default();
            queue.insert(0, server);
        }
    }

    // Beginning and ending a wait.

    fn begin_wait(&mut self, thread: u64, state: State) {
        if let Some(at) = state.at() {
            self.waiting.entry(at).or_default().push(thread);
        }
        if let Some(via) = state.via() {
            self.callers.entry(via).or_default().push(thread);
        }
        self.happened(format!("{} begins", state.name()));
        self.set_state(thread, state);
    }

    /// Takes a Thread out of where it waits. "However the wait ends, that Notification
    /// is free at once." A server is done with its request "when the caller stops waiting
    /// for the answer".
    fn leave_list(&mut self, thread: u64) {
        let mut pairs = self.servers.iter();
        let server = pairs.find(|(_, caller)| **caller == thread);
        if let Some(server) = server.map(|(server, _)| *server) {
            self.end_request(server);
        }
        self.receivers.retain(|_, receiver| *receiver != thread);
        for lists in [&mut self.waiting, &mut self.callers] {
            for list in lists.values_mut() {
                list.retain(|other| *other != thread);
            }
            lists.retain(|_, list| !list.is_empty());
        }
    }

    /// "In a dying Endpoint, the callers are at the end of the queue instead, behind all
    /// others."
    pub(super) fn move_callers(&mut self, endpoint: u64) {
        if let Some(callers) = self.callers.remove(&endpoint) {
            let queue = self.waiting.entry(endpoint).or_default();
            let was_empty = queue.is_empty();
            queue.extend(callers.iter().copied());
            if callers.len() > 1 && !was_empty {
                self.happened("an Endpoint dies with two callers and a queue".to_owned());
            }
        }
    }

    /// Takes a Thread out of what it waits for, if it waits, and gives its call the
    /// result from the table in "When waiting ends early". "Apart from the result
    /// of the call, no register changes. After a fault, none does."
    pub(super) fn end_wait(&mut self, thread: u64, why: &str) {
        let state = self.threads[&thread].state;
        let result = match state {
            State::Stopped | State::Ready | State::Running => return,
            State::Faulting { .. } | State::AwaitingFaultAnswer { .. } => None,
            State::AwaitingAnswer { .. } => Some(Error::NoReply),
            State::Sending { .. }
            | State::Calling { .. }
            | State::Receiving { .. }
            | State::AwaitingSignal { .. } => Some(Error::Cancelled),
        };
        self.leave_list(thread);
        if let Some(error) = result {
            self.put(thread, self.rules.format.number, error.number());
        }
        self.happened(format!("{}: {why}", state.name()));
    }

    /// Ends a wait because what the Thread waited for is gone.
    pub(super) fn cancel(&mut self, thread: u64, why: &str) {
        let state = self.threads[&thread].state;
        self.end_wait(thread, why);
        if matches!(
            state,
            State::Faulting { .. } | State::AwaitingFaultAnswer { .. }
        ) {
            self.set_state(thread, State::Stopped);
        } else {
            self.wake(thread);
        }
    }

    /// The first Thread that waits at a dying object gets its error. Reports
    /// whether nobody is left.
    pub(super) fn cancel_first(&mut self, at: u64) -> bool {
        let first = self.waiting.get(&at).map(|threads| threads[0]);
        if let Some(thread) = first {
            self.cancel(thread, "its object dies");
        }
        !self.waiting.contains_key(&at)
    }

    /// "If a Reply dies, its caller gets the error `NoReply`. If a Reply dies while
    /// a Thread waits to receive with it, that Thread goes on waiting without a
    /// Reply."
    pub(super) fn end_reply(&mut self, cap: &Capability) {
        let Some(thread) = self.user_of(cap.address) else {
            return;
        };
        if let State::Receiving { at, .. } = self.threads[&thread].state {
            let state = State::Receiving { at, reply: None };
            self.threads.get_mut(&thread).unwrap().state = state;
            self.happened("Receiving: its Reply dies".to_owned());
        } else {
            self.cancel(thread, "its Reply dies");
        }
    }

    /// "If the Notification dies while a Thread uses it, the Thread goes on waiting, for
    /// messages alone."
    pub(super) fn end_notification(&mut self, cap: &Capability) {
        if self.receivers.remove(&cap.address).is_some() {
            self.happened("Receiving: its Notification dies".to_owned());
        }
    }

    /// "A Thread that is woken goes to the front of the queue of its priority and
    /// keeps the rest of its turn. If nothing is left of its turn, it goes to the
    /// back with a new one." The current Thread goes on running.
    fn wake(&mut self, thread: u64) {
        if self.current == Some(thread) {
            return;
        }
        if self.threads[&thread].left == Some(0) {
            self.happened("woken with nothing left".to_owned());
            return self.join_back_with_new_turn(thread);
        }
        self.happened("woken with some of its turn left".to_owned());
        self.set_state(thread, State::Ready);
        let priority = self.threads[&thread].priority;
        let queue = self.queues.entry(priority).or_default();
        queue.insert(0, thread);
    }

    /// Changes a register of a Thread.
    pub(super) fn put(&mut self, thread: u64, place: usize, value: u64) {
        self.threads.get_mut(&thread).unwrap().registers[place] = value;
    }

    // For the tests.

    /// Notes something that a tally should count.
    pub(super) fn happened(&mut self, what: String) {
        self.events.push(what);
    }

    /// Returns what has happened since the last time.
    pub fn take_events(&mut self) -> Vec<String> {
        std::mem::take(&mut self.events)
    }

    /// Returns the Threads that wait at an Endpoint or Notification, the first one
    /// first.
    pub fn waiting_at(&self, at: u64) -> &[u64] {
        self.waiting.get(&at).map_or(&[], Vec::as_slice)
    }

    /// Returns the callers of a live Endpoint, the first one first.
    pub fn callers_of(&self, endpoint: u64) -> &[u64] {
        self.callers.get(&endpoint).map_or(&[], Vec::as_slice)
    }

    /// Returns the bits that are set in a Notification.
    pub fn bits(&self, notification: u64) -> u64 {
        self.bits.get(&notification).copied().unwrap_or(0)
    }

    /// Returns the Thread that uses a Notification in `recv` or `reply_recv`.
    pub fn receiver_of(&self, notification: u64) -> Option<u64> {
        self.receivers.get(&notification).copied()
    }

    /// Returns the Notification that a Thread uses in `recv` or `reply_recv`.
    pub fn notification_of(&self, thread: u64) -> Option<u64> {
        let mut pairs = self.receivers.iter();
        let pair = pairs.find(|(_, receiver)| **receiver == thread);
        pair.map(|(notification, _)| *notification)
    }

    /// Checks the rules 17 and 18.
    pub(super) fn check_messages(&self) -> Result<(), String> {
        let broken = |rule: u8, at: u64| Err(format!("rule {rule} is broken at {at:#x}"));
        let is_live = |kind, at| {
            let mut caps = self.caps();
            caps.any(|(_, cap)| cap.kind == kind && cap.address == at)
        };
        for (address, thread) in &self.threads {
            let holds = |lists: &BTreeMap<u64, Vec<u64>>| -> Vec<u64> {
                let lists = lists.iter().filter(|(_, l)| l.contains(address));
                lists.map(|(at, _)| *at).collect()
            };
            let (at, via) = (thread.state.at(), thread.state.via());
            let is_moved = via.is_some_and(|via| self.dying.contains(&via));
            let (queue, callers) = if is_moved { (via, None) } else { (at, via) };
            if holds(&self.waiting) != Vec::from_iter(queue)
                || holds(&self.callers) != Vec::from_iter(callers)
            {
                return broken(17, *address);
            }
            if let Some(reply) = thread.state.reply() {
                let is_named_once = self.user_of(reply) == Some(*address);
                if !is_named_once || !is_live(Kind::Reply, reply) {
                    return broken(18, *address);
                }
            }
        }
        for (at, thread) in &self.receivers {
            let waits = self.threads.contains_key(thread) && self.receives(*thread);
            let is_only_one = self.notification_of(*thread) == Some(*at);
            if !waits || !is_only_one || !is_live(Kind::Notification, *at) {
                return broken(18, *at);
            }
            if self.waiting.contains_key(at) || self.bits.contains_key(at) {
                return broken(17, *at);
            }
        }
        for (at, list) in &self.callers {
            if list.is_empty() || !is_live(Kind::Endpoint, *at) {
                return broken(17, *at);
            }
        }
        for (at, list) in &self.waiting {
            // The callers of a dying Endpoint come last, and others follow the rules of
            // a queue.
            let is_caller = |thread: &u64| {
                let thread = self.threads.get(thread);
                thread.is_some_and(|thread| thread.state.via().is_some())
            };
            let first = list.iter().position(is_caller).unwrap_or(list.len());
            let (list, callers) = list.split_at(first);
            if !callers.iter().all(is_caller) || !(callers.is_empty() || self.dying.contains(at)) {
                return broken(17, *at);
            }
            if list.is_empty() {
                if callers.is_empty() {
                    return broken(17, *at);
                }
                continue;
            }
            let signals = |thread: &u64| {
                matches!(
                    self.threads.get(thread).map(|thread| thread.state),
                    Some(State::AwaitingSignal { .. })
                )
            };
            let kind = if signals(&list[0]) {
                Kind::Notification
            } else {
                Kind::Endpoint
            };
            let receivers = list.iter().filter(|thread| self.receives(**thread)).count();
            let same = list
                .iter()
                .all(|thread| signals(thread) == signals(&list[0]))
                && (receivers == 0 || receivers == list.len());
            let exists = is_live(kind, *at) || self.dying.contains(at);
            if !same || !exists || self.bits.contains_key(at) {
                return broken(17, *at);
            }
        }
        match self
            .bits
            .iter()
            .find(|(at, bits)| **bits == 0 || !is_live(Kind::Notification, **at))
        {
            Some((at, _)) => broken(17, *at),
            None => Ok(()),
        }
    }
}
