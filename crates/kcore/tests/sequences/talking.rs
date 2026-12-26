//! The steps of random sequences that pass messages and signals, cause faults, and
//! end waits.
//!
//! Two Threads that wait for each other rarely meet by chance. So besides single
//! calls by whichever Thread is current, there are combined steps: [`Run::meet`]
//! chooses a client and a server, gives them what they need, and lets each make its
//! call. [`Run::gather`] lets several Threads wait in one place, and
//! [`Run::end_something`] takes away what somebody waits for. In [`Run::serve_many`],
//! several Threads wait for the answers of one server, and the Endpoint often dies.
//!
//! [`Run::replace_thread`] is for the vector registers. Chance alone almost never puts
//! a new Thread where the last one that ran has died.

use kcore::cap::Rights;
use proptest::sample::Index;

use super::{Op, Run, containers, with_index};
use crate::common::model::{Capability, Kind, Place, SLOT, State};
use crate::common::{CALL, Call, Deed, RECV, REPLY, REPLY_RECV, Request, SEND, SIGNAL, WAIT};

/// The priority of the Thread that a combined step lets run. All others have less.
const URGENT: u64 = 7;

/// Many decisions from one random number. Each roll is independent of the ones
/// before, which parts of one [`Index`] are not. A number of 0, where shortening a
/// sequence leads to, always rolls 0.
pub(super) struct Dice(pub(super) u64);

impl Dice {
    pub(super) fn new(op: &Op) -> Self {
        let seed = op.picks[6].index(usize::MAX);
        Self(u64::try_from(seed).unwrap())
    }

    /// Returns a number below `sides`.
    pub(super) fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) % sides
    }

    pub(super) fn one_of<T: Copy>(&mut self, from: &[T]) -> Option<T> {
        let count = u64::try_from(from.len()).unwrap();
        let at = (count > 0).then(|| self.roll(count))?;
        Some(from[usize::try_from(at).unwrap()])
    }
}

/// Reports whether a program can send the capability along.
fn can_travel(cap: Capability) -> bool {
    !matches!(cap.kind, Kind::Untyped | Kind::PageTable)
}

impl Run {
    /// Returns every slot that a Thread can name, as its name and its address.
    pub(super) fn names(&self, thread: u64) -> Vec<(u64, u64)> {
        let model = self.os.model();
        let table = |slot: u64| model.cap(slot).filter(|cap| cap.kind == Kind::CapTable);
        let Some(own) = table(thread + SLOT) else {
            return Vec::new();
        };
        let mut names = Vec::new();
        for (index, slot) in (1..).zip(model.slots_of(own.address)) {
            names.push((index, slot));
            if let Some(other) = table(slot).filter(|other| other.address != own.address) {
                let inner = (1..).zip(model.slots_of(other.address));
                names.extend(inner.map(|(inner, slot)| (index << 32 | inner, slot)));
            }
        }
        names
    }

    /// Picks a name for a capability that `suits`.
    pub(super) fn name_of(
        &self,
        thread: u64,
        dice: &mut Dice,
        suits: impl Fn(Capability) -> bool,
    ) -> Option<u64> {
        let model = self.os.model();
        let mut names = self.names(thread);
        names.retain(|(_, slot)| model.cap(*slot).is_some_and(&suits));
        dice.one_of(&names).map(|(name, _)| name)
    }

    /// Picks a name for a slot that is empty.
    pub(super) fn empty_name(&self, thread: u64, dice: &mut Dice) -> Option<u64> {
        let model = self.os.model();
        let mut names = self.names(thread);
        names.retain(|(_, slot)| model.cap(*slot).is_none());
        dice.one_of(&names).map(|(name, _)| name)
    }

    /// Returns a name that is probably wrong.
    pub(super) fn wrong_name(&self, thread: u64, dice: &mut Dice) -> u64 {
        let wrong = match dice.roll(7) {
            0 => Some(1000),
            1 => self.empty_name(thread, dice).map(|name| name << 32 | 1),
            2 => self.name_of(thread, dice, |cap| cap.kind != Kind::CapTable),
            3 => self.name_of(thread, dice, |cap| !can_travel(cap)),
            4 => self.name_of(thread, dice, |cap| {
                cap.rights.is_some_and(|rights| rights != Rights::ALL)
            }),
            5 => Some(u64::MAX),
            _ => self.empty_name(thread, dice),
        };
        wrong.unwrap_or(1 << 32)
    }

    /// Finds the first slot of a CapTable that `suits`.
    fn first_place(&self, suits: impl Fn(u64, Capability) -> bool) -> Option<Place> {
        let model = self.os.model();
        let tables = containers(&self.os).into_iter();
        let mut tables = tables.filter(|(first, _)| first.container() == Kind::CapTable);
        tables.find_map(|(first, slots)| {
            let at = slots
                .iter()
                .position(|slot| model.cap(*slot).is_some_and(|cap| suits(*slot, cap)))?;
            Some(with_index(first, u64::try_from(at).unwrap() + 1))
        })
    }

    /// Finds the place of a slot of a CapTable, whether or not it is full.
    pub(super) fn place_of_slot(&self, slot: u64) -> Option<Place> {
        let mut tables = containers(&self.os).into_iter();
        tables.find_map(|(first, slots)| {
            let at = slots.iter().position(|other| *other == slot)?;
            Some(with_index(first, u64::try_from(at).unwrap() + 1))
        })
    }

    /// Finds the place of a capability for the Thread at this address.
    fn place_of(&self, thread: u64) -> Option<Place> {
        self.first_place(|_, cap| cap.kind == Kind::Thread && cap.address == thread)
    }

    /// Finds the place of the first capability for an object, so that revoking and
    /// deleting it takes all of them away.
    fn origin(&self, object: u64) -> Option<Place> {
        let model = self.os.model();
        self.first_place(|slot, cap| {
            let above = model.parent(slot).and_then(|above| model.cap(above));
            let is_first = above.is_none_or(|above| !above.same_object(&cap));
            cap.kind != Kind::Untyped && cap.address == object && is_first
        })
    }

    /// Reports whether a capability is for a Reply that nobody uses.
    fn is_free_reply(&self, cap: Capability) -> bool {
        cap.kind == Kind::Reply && self.os.model().user_of(cap.address).is_none()
    }

    /// Reports whether a capability is for a Reply with a caller.
    fn has_caller(&self, cap: Capability) -> bool {
        let user = self.os.model().user_of(cap.address);
        let state = user.map(|user| self.os.thread(user).state);
        cap.kind == Kind::Reply
            && matches!(
                state,
                Some(State::AwaitingAnswer { .. } | State::AwaitingFaultAnswer { .. })
            )
    }

    /// Reports whether a capability is for a Notification that a call can use while it
    /// receives.
    fn is_free_bell(&self, cap: Capability) -> bool {
        let model = self.os.model();
        cap.kind == Kind::Notification
            && cap.rights.is_some_and(|rights| rights.read)
            && model.waiting_at(cap.address).is_empty()
            && model.receiver_of(cap.address).is_none()
    }

    /// Reports whether a capability is for a Notification that a Thread uses in `recv`.
    fn has_receiver(&self, cap: Capability) -> bool {
        cap.kind == Kind::Notification && self.os.model().receiver_of(cap.address).is_some()
    }

    /// Names a Notification for a call that receives, half of the time.
    fn add_notification(&self, request: &mut Request, thread: u64, dice: &mut Dice) {
        if dice.roll(2) == 0 {
            let bell = self.name_of(thread, dice, |cap| self.is_free_bell(cap));
            request.notification = bell.unwrap_or(0);
        }
    }

    /// The current Thread signals a Notification that somebody uses in `recv`.
    fn ring_somebody(&mut self, op: &Op, dice: &mut Dice) {
        let Some(caller) = self.somebody(op) else {
            return;
        };
        let bell = self.name_of(caller, dice, |cap| {
            self.has_receiver(cap) && cap.rights.is_some_and(|rights| rights.write)
        });
        if let Some(bell) = bell {
            self.ask(&Request::new(SIGNAL, bell), dice);
        }
    }

    /// Lets the current Thread use up some of its turn, then make a call.
    fn ask(&mut self, request: &Request, dice: &mut Dice) {
        let thread = self.os.model().current().map(|at| self.os.thread(at));
        let left = thread.and_then(|thread| thread.left).unwrap_or(1);
        let used = dice.one_of(&[0, left / 3, left / 3, left]).unwrap();
        let _ = self.os.act(&Deed::Charge(used));
        let _ = self.os.ask(request);
    }

    /// One call of M4 by the current Thread, with registers that make sense, unless
    /// the operation is spoiled.
    pub(super) fn ask_alone(&mut self, call: u64, op: &Op) {
        let dice = &mut Dice::new(op);
        let Some(caller) = self.somebody(op) else {
            return;
        };
        // Without a caller, `reply` could only fail.
        let caller_waits = self.name_of(caller, dice, |cap| self.has_caller(cap));
        let call = match call {
            REPLY if caller_waits.is_none() && dice.roll(6) > 0 => RECV,
            call => call,
        };
        let kind = match call {
            SIGNAL | WAIT => Kind::Notification,
            REPLY => Kind::Reply,
            _ => Kind::Endpoint,
        };
        self.need(op, kind, |_, _| true);
        // The Thread may have died with an Untyped that was emptied for the new object.
        if self.os.model().current() != Some(caller) {
            return;
        }
        // Mostly one that allows this.
        let is_right = |cap: Capability| {
            let right = |rights: Rights| match call {
                SEND | CALL | SIGNAL => rights.write,
                _ => rights.read,
            };
            cap.kind == kind && cap.rights.is_none_or(right)
        };
        let answers = call == REPLY && dice.roll(4) > 0;
        // One that somebody uses in `recv`: `signal` wakes that Thread, and `wait` fails.
        let used = match call {
            SIGNAL | WAIT if dice.roll(3) == 0 => {
                self.name_of(caller, dice, |cap| self.has_receiver(cap) && is_right(cap))
            }
            _ => None,
        };
        let first = caller_waits
            .filter(|_| answers)
            .or(used)
            .or_else(|| self.name_of(caller, dice, is_right))
            .or_else(|| self.name_of(caller, dice, |cap| cap.kind == kind));
        let reply = match call {
            RECV if dice.roll(3) == 0 => None,
            RECV => self.name_of(caller, dice, |cap| self.is_free_reply(cap)),
            _ => caller_waits.or_else(|| self.name_of(caller, dice, |cap| cap.kind == Kind::Reply)),
        };
        let mut request = Request {
            first: first.unwrap_or(1),
            reply: reply.unwrap_or(0),
            ..Self::request(call, dice)
        };
        self.add_capability(&mut request, caller, dice);
        self.add_target(&mut request, caller, dice);
        if matches!(call, RECV | REPLY_RECV) {
            self.add_notification(&mut request, caller, dice);
            if dice.roll(8) == 0 {
                self.spoil_notification(&mut request, caller, dice);
            }
        }
        if op.spoiled || dice.roll(12) == 0 {
            let wrong = self.wrong_name(caller, dice);
            match dice.roll(8) {
                0 => request.first = wrong,
                1 => request.capability = wrong,
                2 => {
                    let stays = self.name_of(caller, dice, |cap| !can_travel(cap));
                    request.capability = stays.unwrap_or(wrong);
                }
                3 => request.reply = wrong,
                4..=6 if call != REPLY => {
                    request.first = self.weak_copy(caller, request.first, dice);
                }
                // One that somebody uses.
                _ => {
                    let used = self.name_of(caller, dice, |cap| {
                        cap.kind == Kind::Reply && !self.is_free_reply(cap)
                    });
                    request.reply = used.unwrap_or(wrong);
                }
            }
        }
        self.ask(&request, dice);
    }

    /// Names something in the place of the Notification that makes the call fail: a
    /// wrong name, one without the Read right, or one that somebody uses.
    fn spoil_notification(&mut self, request: &mut Request, caller: u64, dice: &mut Dice) {
        let wrong = self.wrong_name(caller, dice);
        request.notification = match dice.roll(4) {
            0 => wrong,
            1 if request.notification != 0 => self.weak_copy(caller, request.notification, dice),
            _ => {
                let used = self.name_of(caller, dice, |cap| {
                    let model = self.os.model();
                    let is_bell = cap.kind == Kind::Notification;
                    let has_queue = is_bell && !model.waiting_at(cap.address).is_empty();
                    has_queue || self.has_receiver(cap)
                });
                used.unwrap_or(wrong)
            }
        };
    }

    /// A call with a label and words.
    fn request(call: u64, dice: &mut Dice) -> Request {
        Request {
            number: call,
            label: dice.roll(2),
            words: [(); 4].map(|()| dice.roll(1 << 40)),
            ..Request::default()
        }
    }

    /// Names a capability to send, half of the time.
    fn add_capability(&self, request: &mut Request, thread: u64, dice: &mut Dice) {
        if dice.roll(2) == 0 {
            request.capability = self.name_of(thread, dice, can_travel).unwrap_or(0);
        }
    }

    /// Names a slot for a capability that arrives: none, an empty one, or rarely one
    /// that cannot take it.
    fn add_target(&self, request: &mut Request, thread: u64, dice: &mut Dice) {
        request.target = match dice.roll(8) {
            0 | 1 => 0,
            2 => self.name_of(thread, dice, can_travel).unwrap_or(0),
            3 => self.wrong_name(thread, dice),
            _ => self.empty_name(thread, dice).unwrap_or(0),
        };
    }

    /// The current Thread causes a fault.
    pub(super) fn cause_fault(&mut self, op: &Op) {
        let word = |index: Index| u64::try_from(index.index(usize::MAX)).unwrap();
        let [a, b, c, d, ..] = op.picks;
        self.os.fault([a, b, c, d].map(word));
    }

    /// Makes an object of a kind, if there is none that `suits`.
    pub(super) fn need(&mut self, op: &Op, kind: Kind, suits: impl Fn(&Self, Capability) -> bool) {
        let exists = self.first_place(|_, cap| cap.kind == kind && suits(self, cap));
        if exists.is_none() {
            self.retype(op, Some(kind));
        }
    }

    /// Finds or makes `count` Threads that can run and use the first table, and
    /// returns their addresses. Returns fewer if RAM is short.
    pub(super) fn actors(&mut self, op: &Op, count: usize) -> Vec<u64> {
        let mut actors = Vec::new();
        for _ in 0..count {
            let is_free = |run: &Self, cap: Capability| {
                let state = run.os.thread(cap.address).state;
                !state.waits() && !actors.contains(&cap.address)
            };
            self.need(op, Kind::Thread, is_free);
            let is_thread = |cap: Capability| cap.kind == Kind::Thread;
            let place = self
                .first_place(|_, cap| is_thread(cap) && is_free(self, cap))
                // One that waits has to stop.
                .or_else(|| {
                    self.first_place(|_, cap| is_thread(cap) && !actors.contains(&cap.address))
                });
            let Some(thread) = place else { break };
            let address = self.object(thread);
            if self.os.thread(address).state.waits() {
                let _ = self.os.act(&Deed::Stop { thread });
            }
            if !self.prepare(thread, address) {
                break;
            }
            actors.push(address);
        }
        actors
    }

    /// Gives a Thread what it lacks and starts it. Returns whether it can run.
    fn prepare(&mut self, thread: Place, address: u64) -> bool {
        let held = |run: &Self, index| run.os.model().cap(address + index * SLOT);
        let first_table = self.os.layout.table;
        if held(self, 1).is_none_or(|table| table.address != first_table) {
            let _ = self.os.act(&Deed::Attach {
                thread,
                index: 1,
                source: self.own(1),
            });
        }
        if held(self, 2).is_none() {
            let space = self.first_place(|_, cap| cap.kind == Kind::AddressSpace);
            let Some(source) = space else { return false };
            let _ = self.os.act(&Deed::Attach {
                thread,
                index: 2,
                source,
            });
        }
        let _ = self.os.act(&Deed::Start { thread });
        self.os.thread(address).state != State::Stopped
    }

    /// Makes a Thread the current one. Returns whether that worked.
    fn let_run(&mut self, address: u64) -> bool {
        let Some(thread) = self.place_of(address) else {
            return false;
        };
        let set = |priority| Deed::SetPriority { thread, priority };
        let _ = self.os.act(&set(URGENT));
        for _ in 0..4 {
            if self.os.schedule() == Some(address) {
                // Until its call is over, nobody chooses again. Then it is like the
                // others.
                let _ = self.os.act(&set(1));
                return true;
            }
            self.os.yield_now();
        }
        let _ = self.os.act(&set(1));
        false
    }

    /// A client and a server meet at one Endpoint: by `send`, `call` or a fault,
    /// whoever comes first, with and without a Reply and a capability. Often the
    /// server answers.
    pub(super) fn meet(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        let actors = self.actors(op, 2);
        let [client, server] = actors[..] else { return };
        let is_quiet = |run: &Self, cap: Capability| {
            let has_all = cap.kind == Kind::Endpoint && cap.rights == Some(Rights::ALL);
            has_all && cap.badge == 0 && run.os.model().waiting_at(cap.address).is_empty()
        };
        self.need(op, Kind::Endpoint, is_quiet);
        self.need(op, Kind::Reply, Self::is_free_reply);
        let Some(meeting) = self.name_of(server, dice, |cap| is_quiet(self, cap)) else {
            return;
        };
        let (kind, turns) = (dice.roll(3), dice.roll(2));
        let own = self.with_badge(client, meeting, dice);
        let mut sends = Request {
            first: own,
            ..Self::request(if kind == 0 { SEND } else { CALL }, dice)
        };
        self.add_capability(&mut sends, client, dice);
        self.add_target(&mut sends, client, dice);
        let mut receives = Request {
            first: meeting,
            ..Self::request(RECV, dice)
        };
        self.add_target(&mut receives, server, dice);
        if dice.roll(3) > 0 {
            let reply = self.name_of(server, dice, |cap| self.is_free_reply(cap));
            receives.reply = reply.unwrap_or(0);
        }
        self.add_notification(&mut receives, server, dice);
        if kind == 2 {
            if dice.roll(6) == 0 {
                let weak = self.weak_copy(client, own, dice);
                self.attach_handler(client, weak);
            }
            self.attach_handler(client, own);
        }
        for turn in [turns, 1 - turns] {
            let who = [client, server][usize::try_from(turn).unwrap()];
            if !self.let_run(who) {
                return;
            }
            match (turn, kind) {
                (0, 2) => self.cause_fault(op),
                (0, _) => self.ask(&sends, dice),
                _ => self.ask(&receives, dice),
            }
        }
        if receives.reply != 0 && dice.roll(3) > 0 && self.let_run(server) {
            let mut answer = Self::request(REPLY, dice);
            answer.first = receives.reply;
            if dice.roll(3) == 0 {
                answer.number = REPLY_RECV;
                (answer.first, answer.reply) = (meeting, receives.reply);
                self.add_notification(&mut answer, server, dice);
            }
            self.add_capability(&mut answer, server, dice);
            self.ask(&answer, dice);
        }
    }

    /// Copies the Endpoint that `thread` calls `name`, half of the time, so that the
    /// copy has a badge. Returns the name to use.
    pub(super) fn with_badge(&mut self, thread: u64, name: u64, dice: &mut Dice) -> u64 {
        if dice.roll(2) == 0 {
            return name;
        }
        let target = self.empty_name(thread, dice);
        let short = |name: u64| name < 1 << 32;
        let Some(target) = target.filter(|target| short(*target) && short(name)) else {
            return name;
        };
        let badge = 1 + dice.roll(9);
        let (from, to) = (self.own(name), self.own(target));
        let _ = self.os.copy(from, to, Rights::ALL, badge);
        target
    }

    /// Copies what `thread` calls `name` with only one or two rights. Returns the name
    /// of the copy, or `name` if there is no room.
    pub(super) fn weak_copy(&mut self, thread: u64, name: u64, dice: &mut Dice) -> u64 {
        let target = self.empty_name(thread, dice);
        let model = self.os.model();
        let place = |name: u64| {
            let slot = model.named(thread, name).ok()?;
            self.place_of_slot(slot)
        };
        let places = (place(name), target.and_then(place));
        let (Some(from), Some(to), Some(target)) = (places.0, places.1, target) else {
            return name;
        };
        let bits = 1 + dice.roll(6);
        let rights = Rights {
            read: bits & 1 != 0,
            write: bits & 2 != 0,
            extra: bits & 4 != 0,
        };
        match self.os.copy(from, to, rights, 0) {
            Ok(()) => target,
            Err(_) => name,
        }
    }

    /// Attaches the Endpoint that `thread` calls `name` as the one for its faults.
    fn attach_handler(&mut self, thread: u64, name: u64) {
        if let Some(thread) = self.place_of(thread).filter(|_| name < 1 << 32) {
            let _ = self.os.act(&Deed::Attach {
                thread,
                index: 3,
                source: self.own(name),
            });
        }
    }

    /// Two or three Threads wait in one place: for messages, for signals, or as
    /// senders of any kind. Those that wait for messages often use a Notification, and
    /// then somebody may signal one of them.
    pub(super) fn gather(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        let count = 2 + usize::from(dice.roll(2) == 0);
        let call = dice.one_of(&[SEND, SEND, RECV, WAIT]).unwrap();
        let kind = if call == WAIT {
            Kind::Notification
        } else {
            Kind::Endpoint
        };
        let is_quiet = |run: &Self, cap: Capability| {
            let has_all = cap.kind == kind && cap.rights == Some(Rights::ALL);
            let is_empty = run.os.model().waiting_at(cap.address).is_empty();
            has_all && is_empty && run.os.model().bits(cap.address) == 0
        };
        let actors = self.actors(op, count);
        self.need(op, kind, is_quiet);
        if call == RECV {
            self.need(op, Kind::Notification, Self::is_free_bell);
        }
        let Some(&someone) = actors.first() else {
            return;
        };
        let Some(name) = self.name_of(someone, dice, |cap| is_quiet(self, cap)) else {
            return;
        };
        for actor in actors {
            let way = if call == SEND { dice.roll(3) } else { 3 };
            if way == 0 {
                self.attach_handler(actor, name);
            }
            if !self.let_run(actor) {
                return;
            }
            let mut request = Self::request(if way == 1 { CALL } else { call }, dice);
            request.first = name;
            match way {
                0 => {
                    self.cause_fault(op);
                    continue;
                }
                3 if call == RECV => {
                    if dice.roll(2) == 0 {
                        let reply = self.name_of(actor, dice, |cap| self.is_free_reply(cap));
                        request.reply = reply.unwrap_or(0);
                    }
                    self.add_notification(&mut request, actor, dice);
                }
                _ => {}
            }
            self.ask(&request, dice);
        }
        if call == RECV && dice.roll(2) == 0 {
            self.ring_somebody(op, dice);
        }
    }

    /// Two or three clients call a server at one Endpoint, or cause a fault. The server
    /// receives each message with another Reply and answers none. Then it mostly waits at
    /// the Endpoint itself, so that this has two callers and a queue, and mostly the
    /// Endpoint dies.
    pub(super) fn serve_many(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        let count = 3 + usize::from(dice.roll(4) == 0);
        let actors = self.actors(op, count);
        let is_quiet = |run: &Self, cap: Capability| {
            let has_all = cap.kind == Kind::Endpoint && cap.rights == Some(Rights::ALL);
            has_all && run.os.model().waiting_at(cap.address).is_empty()
        };
        self.need(op, Kind::Endpoint, is_quiet);
        let Some((&server, clients)) = actors.split_first() else {
            return;
        };
        let Some(meeting) = self.name_of(server, dice, |cap| is_quiet(self, cap)) else {
            return;
        };
        for client in clients {
            let faults = dice.roll(3) == 0;
            if faults {
                self.attach_handler(*client, meeting);
            }
            if !self.let_run(*client) {
                return;
            }
            if faults {
                self.cause_fault(op);
            } else {
                let mut request = Self::request(CALL, dice);
                request.first = meeting;
                self.ask(&request, dice);
            }
            self.need(op, Kind::Reply, Self::is_free_reply);
            let reply = self.name_of(server, dice, |cap| self.is_free_reply(cap));
            let Some(reply) = reply.filter(|_| self.let_run(server)) else {
                return;
            };
            let mut request = Self::request(RECV, dice);
            (request.first, request.reply) = (meeting, reply);
            self.ask(&request, dice);
        }
        let endpoint = self.os.model().named(server, meeting).ok();
        let endpoint = endpoint.and_then(|slot| self.os.model().cap(slot));
        if let Some(call) = dice.one_of(&[SEND, CALL, RECV, RECV, 0])
            && call != 0
            && self.let_run(server)
        {
            let mut request = Self::request(call, dice);
            request.first = meeting;
            self.ask(&request, dice);
        }
        if let Some(endpoint) = endpoint.filter(|_| dice.roll(4) > 0) {
            self.take_away(endpoint.address, op);
        }
    }

    /// Empties an Untyped twice, and lets a Thread that starts at its first byte run
    /// after each time. The first one still owns the vector registers when it dies.
    pub(super) fn replace_thread(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        let model = self.os.model();
        let untypeds = self.os.layout.untypeds.iter();
        let mut sources: Vec<_> = untypeds.filter(|untyped| !untyped.device).collect();
        // The one whose loss disturbs the other operations least.
        let children = |slot: u64| model.child_count(self.os.layout.table + slot * SLOT);
        sources.sort_by_key(|untyped| children(untyped.slot));
        let (slot, start) = (self.own(sources[0].slot), sources[0].start);
        let mut last = None;
        for _ in 0..2 {
            let revoked = self.os.finish(&Call::Revoke { slot }, op.steps);
            let table = self.os.layout.table;
            let empty = (1..=20).find(|index| {
                let model = self.os.model();
                model.cap(table + index * SLOT).is_none()
            });
            let (Ok(()), Some(empty)) = (revoked, empty) else {
                return;
            };
            let target = self.own(empty);
            let size = 11 + dice.roll(2);
            if self.os.retype(slot, Kind::Thread, size, 1, target) != Ok(())
                || self.object(target) != start
                || !self.prepare(target, start)
                || !self.let_run(start)
            {
                return;
            }
            if last.replace(start) == Some(start) {
                self.os
                    .count("a Thread runs in the place of a dead one".to_owned());
            }
        }
    }

    /// Ends a wait early: stops or destroys a Thread that waits, or takes away the
    /// object or the Reply that it waits for. Or takes away the Notification that it
    /// uses, which does not end the wait.
    pub(super) fn end_something(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        let threads = self.os.model().threads();
        let waiting: Vec<(u64, State)> = threads
            .filter(|(_, thread)| thread.state.waits())
            .map(|(address, thread)| (address, thread.state))
            .collect();
        // Each kind of wait gets as much attention, however common it is.
        let mut names: Vec<&str> = waiting.iter().map(|(_, state)| state.name()).collect();
        names.sort_unstable();
        names.dedup();
        let Some(name) = dice.one_of(&names) else {
            return;
        };
        let same: Vec<_> = waiting
            .into_iter()
            .filter(|(_, state)| state.name() == name)
            .collect();
        let (address, state) = dice.one_of(&same).unwrap();
        let used = self.os.model().notification_of(address);
        let object = match dice.roll(5) {
            _ if used.is_some() && dice.roll(3) == 0 => used.unwrap(),
            0 => {
                if let Some(thread) = self.place_of(address) {
                    let _ = self.os.act(&Deed::Stop { thread });
                }
                return;
            }
            1 => address,
            2 => state.reply().or(state.at()).unwrap(),
            _ => state.at().or(state.via()).unwrap(),
        };
        self.take_away(object, op);
    }

    /// Deletes all capabilities for an object, as far as a table holds the first one.
    fn take_away(&mut self, object: u64, op: &Op) {
        if let Some(slot) = self.origin(object) {
            let _ = self.os.finish(&Call::Revoke { slot }, op.steps);
            let _ = self.os.delete(slot);
        }
    }
}
