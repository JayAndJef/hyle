//! Which system calls the loop makes, and in which order. A test here says what each call
//! returns, also what the stand-in never does.

use std::collections::VecDeque;

use crate::common::{GIFT, Request, Tester};
use abi::{Error, SlotName};
use protocol::{Message, TypedRequest};
use runtime::calls::{Receiver, ServerCalls};
use runtime::kernel::Received;
use runtime::server::{Loop, Slots};

/// A call that the loop has made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Made {
    Recv(Receiver),
    ReplyRecv(Receiver, Message),
    Reply(SlotName, Message),
    Signal(SlotName),
    Move(SlotName, SlotName),
    Delete(SlotName),
}

/// Returns what the test has planned.
#[derive(Default)]
struct Script {
    /// For `recv` and `reply_recv`. At the end, both return `Cancelled`.
    received: VecDeque<Result<Received, Error>>,
    /// For `reply`. At the end, it succeeds.
    replies: VecDeque<Result<(), Error>>,
    /// For `move`. At the end, it succeeds.
    moves: VecDeque<Result<(), Error>>,
    made: Vec<Made>,
}

impl Script {
    fn next(&mut self) -> Result<Received, Error> {
        self.received.pop_front().unwrap_or(Err(Error::Cancelled))
    }
}

impl ServerCalls for Script {
    fn recv(&mut self, receiver: Receiver) -> Result<Received, Error> {
        self.made.push(Made::Recv(receiver));
        self.next()
    }

    fn reply_recv(&mut self, receiver: Receiver, answer: Message) -> Result<Received, Error> {
        self.made.push(Made::ReplyRecv(receiver, answer));
        self.next()
    }

    fn reply(&mut self, reply: SlotName, answer: Message) -> Result<(), Error> {
        self.made.push(Made::Reply(reply, answer));
        self.replies.pop_front().unwrap_or(Ok(()))
    }

    fn signal(&mut self, notification: SlotName) -> Result<(), Error> {
        self.made.push(Made::Signal(notification));
        Ok(())
    }

    fn move_capability(&mut self, from: SlotName, to: SlotName) -> Result<(), Error> {
        self.made.push(Made::Move(from, to));
        self.moves.pop_front().unwrap_or(Ok(()))
    }

    fn delete(&mut self, slot: SlotName) {
        self.made.push(Made::Delete(slot));
    }
}

const FIRST: SlotName = SlotName::own(11);
const SECOND: SlotName = SlotName::own(12);
const TARGET: SlotName = SlotName::own(14);

const SLOTS: Slots<2> = Slots {
    endpoint: SlotName::own(10),
    replies: [FIRST, SECOND],
    notification: Some(SlotName::own(13)),
    target: Some(TARGET),
};

/// What the loop must name each time it waits.
const fn with(reply: SlotName) -> Receiver {
    Receiver {
        endpoint: SLOTS.endpoint,
        reply,
        target: SLOTS.target,
        notification: SLOTS.notification,
    }
}

/// A message from program 1, or from another one.
fn from(badge: u64, request: Request) -> Result<Received, Error> {
    let message = request.encode();
    Ok(Received {
        badge,
        label: message.label,
        words: message.words,
        has_capability: message.capability.is_some(),
        is_signal: false,
    })
}

const fn signal(bits: u64) -> Result<Received, Error> {
    Ok(Received {
        badge: bits,
        label: 0,
        words: [0; 4],
        has_capability: false,
        is_signal: true,
    })
}

const fn number(number: u64) -> Message {
    Message::success([number, 0, 0, 0])
}

/// Runs a server until the script ends, and returns the error and all calls.
fn run(
    received: impl IntoIterator<Item = Result<Received, Error>>,
    replies: impl IntoIterator<Item = Result<(), Error>>,
) -> (Error, Vec<Made>) {
    let mut script = Script {
        received: received.into_iter().collect(),
        replies: replies.into_iter().collect(),
        moves: VecDeque::new(),
        made: Vec::new(),
    };
    let error = Loop::new(SLOTS).run(&mut Tester::new(), &mut script);
    (error, script.made)
}

/// The kernel overwrites the register that names the Notification, so a loop that does not
/// name it again would never hear another signal.
#[test]
fn every_wait_names_everything_again() {
    let (error, made) = run(
        [
            from(1, Request::Echo(7)),
            signal(1),
            from(1, Request::Wait(8)),
            from(2, Request::Echo(9)),
            signal(2),
        ],
        [],
    );
    let expected = [
        Made::Recv(with(FIRST)),
        // An ordinary answer costs one call.
        Made::ReplyRecv(with(FIRST), number(7)),
        Made::Recv(with(FIRST)),
        // The first Reply is kept.
        Made::Recv(with(SECOND)),
        Made::ReplyRecv(with(SECOND), number(9)),
        Made::Reply(FIRST, number(2)),
        Made::Recv(with(FIRST)),
    ];
    assert_eq!((error, &made[..]), (Error::Cancelled, &expected[..]));
}

#[test]
fn an_answer_is_sent_even_if_the_server_cannot_receive_any_more() {
    let echo = from(1, Request::Echo(7));
    let refused = Err(Error::NotificationInUse);
    let (error, made) = run([echo, refused], []);
    assert_eq!(error, Error::NotificationInUse);
    assert_eq!(made[2..], [Made::Reply(FIRST, number(7))]);

    // This error says that the answer has been sent.
    let (error, made) = run([echo, Err(Error::Cancelled)], []);
    assert_eq!((error, made.len()), (Error::Cancelled, 2));
}

#[test]
fn an_answer_that_cannot_be_sent_becomes_an_error() {
    let gift = Message::success([0; 4]).with_capability(GIFT);
    let gone = protocol::Error::Gone.encode();
    for error in [Error::EmptySlot, Error::CannotCopy] {
        let (_, made) = run([from(1, Request::Fetch)], [Err(error)]);
        let expected = [
            Made::Recv(with(FIRST)),
            Made::Reply(FIRST, gift),
            Made::Reply(FIRST, gone),
            Made::Recv(with(FIRST)),
        ];
        assert_eq!(made, expected, "{error:?}");
    }
    // Without a caller, there is nobody to tell.
    let (_, made) = run([from(1, Request::Fetch)], [Err(Error::NoCaller)]);
    let expected = [
        Made::Recv(with(FIRST)),
        Made::Reply(FIRST, gift),
        Made::Recv(with(FIRST)),
    ];
    assert_eq!(made, expected);
}

#[test]
fn the_older_request_ends_before_the_server_looks_at_the_new_one() {
    let gone = protocol::Error::Gone.encode();
    let requests = [from(1, Request::Wait(7)), from(1, Request::Finish)];
    let (_, made) = run(requests, []);
    let expected = [
        Made::Recv(with(FIRST)),
        Made::Recv(with(SECOND)),
        Made::Reply(FIRST, gone),
        // `Finish` finds nothing to answer.
        Made::ReplyRecv(with(SECOND), number(0)),
    ];
    assert_eq!(made, expected);
}

#[test]
fn the_slot_for_capabilities_is_empty_before_each_wait() {
    // The capability itself is the answer, so it is deleted only afterwards.
    let (_, made) = run([from(1, Request::Reflect(TARGET))], []);
    let answer = Message::success([0; 4]).with_capability(TARGET);
    let expected = [
        Made::Recv(with(FIRST)),
        Made::Reply(FIRST, answer),
        Made::Delete(TARGET),
        Made::Recv(with(FIRST)),
    ];
    assert_eq!(made, expected);

    // One that the server has taken is not there any more.
    let (_, made) = run([from(1, Request::Store(TARGET))], []);
    let expected = [
        Made::Recv(with(FIRST)),
        Made::Delete(GIFT),
        Made::Move(TARGET, GIFT),
        Made::ReplyRecv(with(FIRST), number(0)),
    ];
    assert_eq!(made, expected);
}

#[test]
fn a_capability_that_disappears_before_the_server_takes_it_is_missing() {
    let mut script = Script::default();
    script.received.push_back(from(1, Request::Store(TARGET)));
    script.moves.push_back(Err(Error::EmptySlot));
    Loop::new(SLOTS).run(&mut Tester::new(), &mut script);
    let missing = protocol::Error::InvalidArgument(protocol::Argument::Capability);
    let expected = [
        Made::Recv(with(FIRST)),
        Made::Delete(GIFT),
        Made::Move(TARGET, GIFT),
        Made::Reply(FIRST, missing.encode()),
        Made::Delete(TARGET),
        Made::Recv(with(FIRST)),
    ];
    assert_eq!(script.made, expected);
}

#[test]
fn a_loop_can_go_on_after_an_error() {
    let mut script = Script::default();
    script.received.push_back(from(1, Request::Echo(7)));
    let mut server_loop = Loop::new(SLOTS);
    for _ in 0..2 {
        let error = server_loop.run(&mut Tester::new(), &mut script);
        assert_eq!(error, Error::Cancelled);
    }
    let expected = [
        Made::Recv(with(FIRST)),
        Made::ReplyRecv(with(FIRST), number(7)),
        // The answer is not sent again.
        Made::Recv(with(FIRST)),
    ];
    assert_eq!(script.made, expected);
}
