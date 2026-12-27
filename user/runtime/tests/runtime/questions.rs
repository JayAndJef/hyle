//! Who has asked for what, and who gets a signal, as `docs/spec/streams.md` says it.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use abi::SlotName;
use proptest::prelude::*;
use protocol::streams::{Answer, Direction, MAX_LISTENERS, Request};
use protocol::{Argument, Error, Failure};
use runtime::questions::{Questions, Wish, split};
use runtime::server::{Call, Context, Outcome, Server};
use runtime::slots::FreeSlots;
use runtime::stand_in::StandIn;

use crate::common::number;

/// The signal after which the server looks at all questions.
const LOOK: u64 = 1;
/// The signal after which it forgets a program.
const FORGET: u64 = 2;

/// A server whose streams are ready when the test says so. All are for both directions.
struct Asked {
    questions: Questions,
    ready: BTreeSet<(u64, Wish)>,
    /// The program that has ended.
    ended: u64,
}

impl Server for Asked {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        Ok(Outcome::Answer(match request {
            Request::Listen { .. } => {
                self.questions.listen(call)?;
                Answer::Listen
            }
            Request::Ready { stream, direction } => {
                let is_ready = |wish| self.ready.contains(&(stream, wish));
                let (ready, asked) = split(direction, Direction::Both, is_ready);
                for wish in asked.into_iter().flatten() {
                    self.questions.remember(client, stream, wish);
                }
                Answer::Ready {
                    ready,
                    is_gone: false,
                }
            }
            Request::Close { stream } => {
                self.questions.close(client, stream);
                Answer::Close
            }
            _ => return Err(Error::NotFound),
        }))
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Request>) {
        if bits == FORGET {
            self.questions.forget(number(self.ended), context);
        } else {
            let ready = &self.ready;
            let is_ready = |stream, wish| ready.contains(&(stream, wish));
            self.questions.signal(context, is_ready);
        }
    }
}

/// The server, with a few things that tests do often.
struct World {
    server: StandIn<Asked>,
}

impl World {
    /// Starts it with so many slots.
    fn new(count: usize) -> Self {
        let mut slots = FreeSlots::new();
        while slots.count() > count {
            slots.take().unwrap();
        }
        Self {
            server: StandIn::new(Asked {
                questions: Questions::new(slots),
                ready: BTreeSet::new(),
                ended: 0,
            }),
        }
    }

    fn listen(&self, program: u64, notification: SlotName) -> Result<(), Failure> {
        let request = Request::Listen { notification };
        self.server.client(program).ask(request).map(drop)
    }

    /// Lets a program listen, and returns its new Notification.
    fn listens(&self, program: u64) -> SlotName {
        let notification = self.server.notification();
        assert_eq!(self.listen(program, notification), Ok(()));
        assert_eq!(self.signals(notification), 1, "the one at the start");
        assert_eq!(self.server.held(notification), 1);
        notification
    }

    fn signals(&self, notification: SlotName) -> u64 {
        self.server.signals(notification)
    }

    /// Asks `ready`, and returns what is ready.
    fn asks(&self, program: u64, stream: u64, direction: Direction) -> Option<Direction> {
        let request = Request::Ready { stream, direction };
        match self.server.client(program).ask(request) {
            Ok(Answer::Ready { ready, .. }) => ready,
            other => panic!("{other:?}"),
        }
    }

    fn close(&self, program: u64, stream: u64) {
        let request = Request::Close { stream };
        assert_eq!(self.server.client(program).ask(request), Ok(Answer::Close));
    }

    /// Makes something ready or not. The server looks at the questions after that.
    fn set(&self, stream: u64, wish: Wish, is_ready: bool) {
        self.change(stream, wish, is_ready);
        self.server.signal(LOOK);
    }

    fn change(&self, stream: u64, wish: Wish, is_ready: bool) {
        let ready = &mut self.server.server().ready;
        if is_ready {
            ready.insert((stream, wish));
        } else {
            ready.remove(&(stream, wish));
        }
    }

    fn forget(&self, program: u64) {
        self.server.server().ended = program;
        self.server.signal(FORGET);
    }
}

const NO_NOTIFICATION: Result<(), Failure> =
    Err(Failure::Error(Error::InvalidArgument(Argument::Capability)));
const NO_ROOM: Result<(), Failure> = Err(Failure::Error(Error::LimitReached));

#[test]
fn one_signal_for_each_question() {
    let world = World::new(5);
    let notification = world.listens(20);
    assert_eq!(world.asks(20, 1, Direction::Read), None);
    // "Asking again changes nothing."
    assert_eq!(world.asks(20, 1, Direction::Read), None);
    world.server.signal(LOOK);
    world.set(1, Wish::Write, true);
    world.set(2, Wish::Read, true);
    assert_eq!(world.signals(notification), 1, "nobody has asked for that");
    world.set(1, Wish::Read, true);
    assert_eq!(world.signals(notification), 2);
    // "A question is forgotten when the server has signalled."
    world.set(1, Wish::Read, false);
    world.set(1, Wish::Read, true);
    assert_eq!(world.signals(notification), 2);
    // What is ready is no question.
    assert_eq!(
        world.asks(20, 1, Direction::Both),
        Some(Direction::Both),
        "both are ready"
    );
    world.server.signal(LOOK);
    assert_eq!(world.signals(notification), 2);
}

#[test]
fn reading_and_writing_are_two_questions() {
    let world = World::new(5);
    let notification = world.listens(20);
    assert_eq!(world.asks(20, 1, Direction::Both), None);
    world.set(1, Wish::Write, true);
    assert_eq!(world.signals(notification), 2);
    world.set(1, Wish::Read, true);
    assert_eq!(world.signals(notification), 3);
    world.set(1, Wish::Read, false);
    // Only the half that is not ready is remembered.
    let half = world.asks(20, 1, Direction::Both);
    assert_eq!(half, Some(Direction::Write));
    world.set(1, Wish::Write, false);
    world.set(1, Wish::Write, true);
    assert_eq!(world.signals(notification), 3);
    world.set(1, Wish::Read, true);
    assert_eq!(world.signals(notification), 4);
}

#[test]
fn everybody_who_has_asked_hears_of_it() {
    let world = World::new(5);
    let [first, second, third] = [20, 21, 22].map(|program| world.listens(program));
    for program in [20, 21] {
        assert_eq!(world.asks(program, 1, Direction::Read), None);
    }
    assert_eq!(world.asks(22, 2, Direction::Read), None);
    world.set(1, Wish::Read, true);
    let all = [first, second, third].map(|one| world.signals(one));
    assert_eq!(all, [2, 2, 1]);
}

/// "Without `listen`, nothing is remembered."
#[test]
fn a_question_from_before_listen_is_not_remembered() {
    let world = World::new(5);
    assert_eq!(world.asks(20, 1, Direction::Both), None);
    let notification = world.listens(20);
    world.set(1, Wish::Read, true);
    world.set(1, Wish::Write, true);
    assert_eq!(world.signals(notification), 1);
}

#[test]
fn close_forgets_one_stream_and_the_end_all() {
    let world = World::new(5);
    let [first, second] = [20, 21].map(|program| world.listens(program));
    for program in [20, 21] {
        for stream in [1, 2] {
            assert_eq!(world.asks(program, stream, Direction::Both), None);
        }
    }
    world.close(20, 1);
    // One that has never listened.
    world.close(30, 1);
    world.set(1, Wish::Read, true);
    world.set(1, Wish::Write, true);
    assert_eq!((world.signals(first), world.signals(second)), (1, 3));
    world.set(2, Wish::Read, true);
    assert_eq!((world.signals(first), world.signals(second)), (2, 4));
    world.forget(20);
    // Also one that has never listened.
    world.forget(30);
    assert_eq!(world.server.held(first), 0);
    world.set(2, Wish::Write, true);
    assert_eq!((world.signals(first), world.signals(second)), (2, 5));
}

/// "If the client sends another capability with the same request, that one replaces the first."
#[test]
fn listening_again() {
    let world = World::new(1);
    let first = world.listens(20);
    assert_eq!(world.asks(20, 1, Direction::Read), None);
    // This needs no second slot. Only a signal, `close` and the end forget a question.
    let second = world.listens(20);
    assert_eq!(world.server.held(first), 0);
    world.set(1, Wish::Read, true);
    assert_eq!((world.signals(first), world.signals(second)), (1, 2));
    // The same one again brings another signal.
    assert_eq!(world.listen(20, second), Ok(()));
    assert_eq!(world.signals(second), 3);
    assert_eq!(world.server.held(second), 1);
}

#[test]
fn a_wrong_capability_changes_nothing() {
    let world = World::new(2);
    let notification = world.listens(20);
    assert_eq!(world.asks(20, 1, Direction::Read), None);
    let other = world.server.capability();
    for program in [20, 21] {
        assert_eq!(world.listen(program, other), NO_NOTIFICATION);
        assert_eq!(world.server.held(other), 0);
    }
    // "An older Notification then stays."
    world.set(1, Wish::Read, true);
    assert_eq!(world.signals(notification), 2);
    // The program that was refused has not used up a slot.
    world.listens(22);
}

#[test]
fn no_room_for_another_one() {
    let world = World::new(2);
    let first = world.listens(20);
    world.listens(21);
    let late = world.server.notification();
    assert_eq!(world.listen(22, late), NO_ROOM);
    assert_eq!(world.server.held(late), 0);
    // A wrong capability counts first.
    let other = world.server.capability();
    assert_eq!(world.listen(22, other), NO_NOTIFICATION);
    // Those that listen already can do so again.
    let again = world.listens(20);
    world.forget(20);
    assert_eq!((world.server.held(first), world.server.held(again)), (0, 0));
    world.listens(22);
    assert_eq!(world.listen(23, late), NO_ROOM);
}

#[test]
fn as_many_as_the_constant_says() {
    let world = World::new(233);
    let count = MAX_LISTENERS as u64;
    for program in 100..100 + count {
        world.listens(program);
    }
    let late = world.server.notification();
    assert_eq!(world.listen(99, late), NO_ROOM);
    world.forget(100);
    assert_eq!(world.listen(99, late), Ok(()));
}

/// "`signal` then fails. The server deletes what it has kept for this, and goes on."
#[test]
fn a_notification_that_was_taken_back() {
    let world = World::new(2);
    let first = world.listens(20);
    let second = world.listens(21);
    for program in [20, 21] {
        assert_eq!(world.asks(program, 1, Direction::Read), None);
    }
    world.server.revoke(first);
    world.set(1, Wish::Read, true);
    assert_eq!(world.signals(second), 2);
    // The slot is free for somebody else.
    world.listens(22);
    let late = world.server.notification();
    assert_eq!(world.listen(20, late), NO_ROOM);
    world.forget(21);
    // It has to ask again, because its question is answered.
    let again = world.listens(20);
    world.set(1, Wish::Read, false);
    assert_eq!(world.asks(20, 1, Direction::Read), None);
    world.set(1, Wish::Read, true);
    assert_eq!(world.signals(again), 2);
}

/// The server has not noticed yet that the Notification is gone.
#[test]
fn listening_again_after_taking_it_back() {
    let world = World::new(1);
    let first = world.listens(20);
    assert_eq!(world.asks(20, 1, Direction::Read), None);
    world.server.revoke(first);
    let second = world.listens(20);
    world.set(1, Wish::Read, true);
    assert_eq!(world.signals(second), 2);
}

/// Compares all combinations with the words of the page.
#[test]
fn split_follows_the_page() {
    let numbers = [
        (Direction::Read, 1),
        (Direction::Write, 2),
        (Direction::Both, 3),
    ];
    for (wanted, asked) in numbers {
        for (made_for, made) in numbers {
            for state in 0..4 {
                let looks = Cell::new(0);
                let is_ready = |wish| {
                    let bit = if wish == Wish::Read { 1 } else { 2 };
                    looks.set(looks.get() | bit);
                    state & bit != 0
                };
                let (ready, rest) = split(wanted, made_for, is_ready);
                let ready = ready.map_or(0, |ready| ready.number());
                // "A direction for which the stream is not made is never ready", and is not
                // remembered.
                assert_eq!(ready, asked & made & state);
                let rest: u64 = rest
                    .into_iter()
                    .flatten()
                    .map(|wish| if wish == Wish::Read { 1 } else { 2 })
                    .sum();
                assert_eq!(rest, asked & made & !state & 3);
                assert_eq!(looks.get() & !(asked & made), 0, "a useless question");
            }
        }
    }
}

/// What can happen. Programs, streams and Notifications are few, so that they meet.
#[derive(Clone, Debug)]
enum Step {
    Listen(u64),
    Ask(u64, u64, Direction),
    Close(u64, u64),
    Forget(u64),
    Revoke(u64),
    /// Changes something, and the server looks at the questions, or only later.
    Set(u64, Wish, bool, bool),
}

fn step() -> impl Strategy<Value = Step> {
    let program = || 20..24_u64;
    let stream = || 1..4_u64;
    let direction = prop::sample::select(vec![Direction::Read, Direction::Write, Direction::Both]);
    let wish = prop::sample::select(vec![Wish::Read, Wish::Write]);
    prop_oneof![
        3 => program().prop_map(Step::Listen),
        8 => (program(), stream(), direction).prop_map(|(who, what, how)| Step::Ask(who, what, how)),
        1 => (program(), stream()).prop_map(|(who, what)| Step::Close(who, what)),
        1 => program().prop_map(Step::Forget),
        1 => program().prop_map(Step::Revoke),
        8 => (stream(), wish, any::<bool>(), prop::bool::weighted(0.8))
            .prop_map(|(stream, wish, is_ready, looks)| Step::Set(stream, wish, is_ready, looks)),
    ]
}

/// What the page says about one program that listens.
struct Listener {
    notification: SlotName,
    /// How many signals it should have had, or `None` if it has taken its Notification back.
    signals: Option<u64>,
    asked: BTreeSet<(u64, Wish)>,
}

proptest! {
    /// There are 3 slots for 4 programs.
    #[test]
    fn random_questions_get_their_signals(steps in prop::collection::vec(step(), 1..80)) {
        let world = World::new(3);
        let mut listeners: BTreeMap<u64, Listener> = BTreeMap::new();
        let mut ready = BTreeSet::new();
        for step in steps {
            match step {
                Step::Listen(who) => {
                    let notification = world.server.notification();
                    let result = world.listen(who, notification);
                    if listeners.len() == 3 && !listeners.contains_key(&who) {
                        prop_assert_eq!(result, NO_ROOM);
                        continue;
                    }
                    prop_assert_eq!(result, Ok(()));
                    let old = listeners.remove(&who);
                    let asked = old.map(|old| old.asked).unwrap_or_default();
                    let signals = Some(1);
                    listeners.insert(who, Listener { notification, signals, asked });
                }
                Step::Ask(who, stream, direction) => {
                    let mut expected = 0;
                    for (wish, bit) in [(Wish::Read, 1), (Wish::Write, 2)] {
                        if direction.number() & bit == 0 {
                            continue;
                        }
                        if ready.contains(&(stream, wish)) {
                            expected |= bit;
                        } else if let Some(listener) = listeners.get_mut(&who) {
                            listener.asked.insert((stream, wish));
                        }
                    }
                    let answer = world.asks(who, stream, direction);
                    prop_assert_eq!(answer.map_or(0, |ready| ready.number()), expected);
                }
                Step::Close(who, stream) => {
                    world.close(who, stream);
                    if let Some(listener) = listeners.get_mut(&who) {
                        listener.asked.retain(|(other, _)| *other != stream);
                    }
                }
                Step::Forget(who) => {
                    world.forget(who);
                    if let Some(old) = listeners.remove(&who) {
                        prop_assert_eq!(world.server.held(old.notification), 0);
                    }
                }
                Step::Revoke(who) => {
                    if let Some(listener) = listeners.get_mut(&who)
                        && listener.signals.take().is_some()
                    {
                        world.server.revoke(listener.notification);
                    }
                }
                Step::Set(stream, wish, is_ready, looks) => {
                    world.change(stream, wish, is_ready);
                    if is_ready {
                        ready.insert((stream, wish));
                    } else {
                        ready.remove(&(stream, wish));
                    }
                    if !looks {
                        continue;
                    }
                    world.server.signal(LOOK);
                    listeners.retain(|_, listener| {
                        let before = listener.asked.len();
                        listener.asked.retain(|one| !ready.contains(one));
                        if listener.asked.len() == before {
                            return true;
                        }
                        // One signal, also for several questions. If it fails, the server
                        // deletes what it has kept.
                        listener.signals = listener.signals.map(|count| count + 1);
                        listener.signals.is_some()
                    });
                }
            }
            for listener in listeners.values() {
                if let Some(signals) = listener.signals {
                    prop_assert_eq!(world.signals(listener.notification), signals);
                    prop_assert_eq!(world.server.held(listener.notification), 1);
                }
            }
        }
    }
}
