//! What the tests of messages, signals and faults share: Threads that take turns,
//! the objects they meet at, and short names for the calls.

use abi::Error;
use kcore::cap::Rights;

use super::threads::started;
use super::{make, object_in};
use crate::common::model::{Kind, State};
use crate::common::{CALL, Os, RECV, REPLY, REPLY_RECV, Request, SEND, SIGNAL, WAIT, at, own};

/// The slots of three Threads with priority 5, which are started and use the first
/// table.
pub(super) const SERVER: u64 = 10;
pub(super) const CLIENT: u64 = 11;
pub(super) const OTHER: u64 = 12;

/// An Endpoint, and a copy of it with every right and the badge 42.
pub(super) const ENDPOINT: u64 = 20;
pub(super) const BADGED: u64 = 21;

/// Two Replies.
pub(super) const REPLIES: [u64; 2] = [22, 23];

/// A Notification, and a copy of it with every right and the badge 0b110.
pub(super) const BELL: u64 = 24;
pub(super) const BADGED_BELL: u64 = 25;

/// Slots that are empty at first.
pub(super) const SPARE: u64 = 30;
pub(super) const TARGET: u64 = 40;

/// Makes everything above. Returns the addresses of the three Threads.
pub(super) fn scene(os: &mut Os) -> [u64; 3] {
    let threads = [SERVER, CLIENT, OTHER].map(|slot| started(os, slot, 5));
    make(os, Kind::Endpoint, 1, ENDPOINT);
    make(os, Kind::Reply, 2, REPLIES[0]);
    make(os, Kind::Notification, 1, BELL);
    for (source, target, badge) in [(ENDPOINT, BADGED, 42), (BELL, BADGED_BELL, 0b110)] {
        let copied = os.copy(own(source), own(target), Rights::ALL, badge);
        assert_eq!(copied, Ok(()));
    }
    threads
}

/// Lets a Thread run. The others with its priority yield until it is current.
#[track_caller]
pub(super) fn run(os: &mut Os, thread: u64) {
    for _ in 0..8 {
        if os.schedule() == Some(thread) {
            return;
        }
        os.yield_now();
    }
    panic!("{thread:#x} never runs: {:?}", os.thread(thread).state);
}

/// `send(endpoint, …)` with the label 1 and words that no two messages share.
pub(super) fn send(slot: u64, word: u64) -> Request {
    Request {
        label: 1,
        words: [word, word + 1, word + 2, word + 3],
        ..Request::new(SEND, slot)
    }
}

/// `call(endpoint, …)`, as [`send`].
pub(super) fn call(slot: u64, word: u64) -> Request {
    Request {
        number: CALL,
        ..send(slot, word)
    }
}

/// `recv(endpoint, reply)`.
pub(super) fn recv(slot: u64, reply: u64) -> Request {
    Request {
        reply,
        ..Request::new(RECV, slot)
    }
}

/// `reply(reply, …)` with the label 0.
pub(super) fn reply(slot: u64, word: u64) -> Request {
    Request {
        label: 0,
        words: [word, 0, 0, 0],
        ..Request::new(REPLY, slot)
    }
}

/// `reply_recv(endpoint, reply, …)` with the label 0.
pub(super) fn reply_recv(slot: u64, with: u64, word: u64) -> Request {
    Request {
        number: REPLY_RECV,
        first: slot,
        reply: with,
        ..reply(0, word)
    }
}

pub(super) fn signal(slot: u64) -> Request {
    Request::new(SIGNAL, slot)
}

pub(super) fn wait(slot: u64) -> Request {
    Request::new(WAIT, slot)
}

/// Lets a Thread run and make a call, which must wait.
#[track_caller]
pub(super) fn waits(os: &mut Os, thread: u64, request: Request) {
    run(os, thread);
    assert_eq!(os.ask(&request), None, "{request:x?} returned");
    assert_eq!(os.current(), None);
    assert!(os.thread(thread).state.waits());
}

/// Lets a Thread run and make a call, which must succeed at once.
#[track_caller]
pub(super) fn succeeds(os: &mut Os, thread: u64, request: Request) {
    returns(os, thread, request, Ok(()));
}

/// Lets a Thread run and make a call, which must return this at once.
#[track_caller]
pub(super) fn returns(os: &mut Os, thread: u64, request: Request, result: Result<(), Error>) {
    run(os, thread);
    assert_eq!(os.ask(&request), Some(result), "{request:x?}");
    assert_eq!(os.current(), Some(thread));
}

/// Lets a Thread run and cause a fault that somebody is told about.
#[track_caller]
pub(super) fn faults(os: &mut Os, thread: u64, words: [u64; 4]) {
    run(os, thread);
    assert!(os.fault(words), "nobody was told");
    assert_eq!(os.current(), None);
}

/// What a Thread finds in its registers after a call that returns a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Message {
    pub result: Result<(), Error>,
    pub badge: u64,
    pub label: u64,
    pub words: [u64; 4],
    /// The register for a capability to send.
    pub capability: u64,
    /// The register that says what has arrived.
    pub arrived: u64,
}

pub(super) fn message(os: &Os, thread: u64) -> Message {
    let format = &os.layout.machine.registers;
    let registers = os.thread(thread).registers;
    Message {
        result: result(os, thread),
        badge: registers[format.badge],
        label: registers[format.label],
        words: format.words.map(|place| registers[place]),
        capability: registers[format.capability],
        arrived: registers[format.arrived],
    }
}

/// What the receiver of [`send`] or [`call`] gets, without a capability.
pub(super) fn sent(badge: u64, word: u64) -> Message {
    Message {
        result: Ok(()),
        badge,
        label: 1,
        words: [word, word + 1, word + 2, word + 3],
        capability: 0,
        arrived: 0,
    }
}

/// What the caller gets from [`reply`] or [`reply_recv`], without a capability.
pub(super) fn answered(word: u64) -> Message {
    Message {
        badge: 0,
        label: 0,
        words: [word, 0, 0, 0],
        ..sent(0, 0)
    }
}

/// Returns the result that a Thread finds in its registers.
pub(super) fn result(os: &Os, thread: u64) -> Result<(), Error> {
    let place = os.layout.machine.registers.number;
    let number = os.thread(thread).registers[place];
    Error::from_number(number).map_or(Ok(()), Err)
}

/// Returns the bits that a Thread has got from `wait`.
pub(super) fn bits_of(os: &Os, thread: u64) -> u64 {
    os.thread(thread).registers[os.layout.machine.registers.badge]
}

pub(super) fn state(os: &Os, thread: u64) -> State {
    os.thread(thread).state
}

/// Takes away every capability for the object in the program's own slot.
#[track_caller]
pub(super) fn destroy(os: &mut Os, slot: u64) {
    assert_eq!(os.revoke(own(slot)), Ok(()));
    assert_eq!(os.delete(own(slot)), Ok(()));
}

/// Empties every dying object.
pub(super) fn sweep_all(os: &mut Os) {
    sweep_in_steps(os, 3);
}

/// Empties every dying object, with this budget for each run.
pub(super) fn sweep_in_steps(os: &mut Os, steps: u32) {
    for _ in 0..10_000 {
        if os.oldest_dying().is_none() {
            return;
        }
        let _ = os.sweep(steps);
    }
    panic!("the kernel never empties {:x?}", os.dying());
}

/// Gives the Thread in slot `thread` the Endpoint in slot `handler` for its faults.
#[track_caller]
pub(super) fn set_handler(os: &mut Os, thread: u64, handler: u64) {
    assert_eq!(os.attach(thread, 3, handler), Ok(()));
}

/// Returns the addresses of the objects in the slots.
pub(super) fn objects<const N: usize>(os: &mut Os, slots: [u64; N]) -> [u64; N] {
    slots.map(|slot| object_in(os, slot))
}

/// Asserts that the kind of object in the program's own slot is this one.
#[track_caller]
pub(super) fn holds(os: &mut Os, slot: u64, kind: Kind) {
    assert_eq!(os.cap(at(slot)).kind, kind);
}
