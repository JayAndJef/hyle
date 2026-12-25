//! The rules of `docs/spec/protocol.md` that the loop carries out for every server, seen by
//! clients through the stand-in.

use crate::common::{Answer, GIFT, Odd, Request, Tester, listener};
use protocol::{Argument, Error, Failure, Message, ProgramNumber, ThreadNumber, TypedRequest};
use runtime::server::{AfterFault, Fault, Server};
use runtime::stand_in::StandIn;

const fn number(number: u64) -> Option<Result<Answer, Failure>> {
    Some(Ok(Answer::Number(number)))
}

const fn failure(error: Error) -> Option<Result<Answer, Failure>> {
    Some(Err(Failure::Error(error)))
}

const NO_CAPABILITY: Failure = Failure::Error(Error::InvalidArgument(Argument::Capability));

/// Checks that a server with 2 Replies still has both.
fn assert_all_free<S: Server>(stand_in: &StandIn<S, 2>) {
    let probe = stand_in.client(1000);
    let kept = probe.begin(Request::Wait(9));
    assert_eq!(kept.result(), None, "no Reply is free to keep a request");
    assert_eq!(probe.ask(Request::Echo(3)), Ok(Answer::Number(3)));
    assert_eq!(kept.result(), failure(Error::Gone));
}

#[test]
fn a_kept_request_is_answered_during_another_one() {
    let stand_in = StandIn::new(Tester::new());
    let first = stand_in.client(1).begin(Request::Wait(10));
    let second = stand_in.client(2).begin(Request::Wait(20));
    // The server answers others in between.
    let echo = stand_in.client(3).ask(Request::Echo(7));
    assert_eq!(echo, Ok(Answer::Number(7)));
    assert_eq!((first.result(), second.result()), (None, None));

    let finish = stand_in.client(3).ask(Request::Finish);
    assert_eq!(finish, Ok(Answer::Number(2)));
    assert_eq!((first.result(), second.result()), (number(10), number(20)));
}

#[test]
fn kept_requests_are_answered_during_a_signal() {
    let stand_in = StandIn::new(Tester::new());
    let first = stand_in.client(1).begin(Request::Wait(10));
    let second = stand_in.client(2).begin(Request::Wait(20));
    stand_in.signal(0b101);
    assert_eq!((first.result(), second.result()), (number(5), number(5)));
    assert_eq!(stand_in.server().signals, [0b101]);
}

#[test]
fn a_program_has_at_most_one_kept_request() {
    let stand_in = StandIn::new(Tester::new());
    let client = stand_in.client(1);
    let other = stand_in.client(2).begin(Request::Wait(20));
    let first = client.begin(Request::Wait(10));
    let second = client.begin(Request::Wait(11));
    assert_eq!(first.result(), failure(Error::Gone));
    assert_eq!((second.result(), other.result()), (None, None));
    assert_eq!(stand_in.server().given_up, [1]);

    // Any other message does the same, also one that fails or that nobody waits for.
    let unknown = Message {
        label: 0x1_0010,
        words: [0; 4],
        capability: None,
    };
    let answer = stand_in.message(1, unknown);
    assert_eq!(answer, Some(Error::UnknownOperation.encode()));
    assert_eq!(second.result(), failure(Error::Gone));

    let third = client.begin(Request::Wait(12));
    client.send(&Request::Echo(0));
    assert_eq!(third.result(), failure(Error::Gone));
    assert_eq!(stand_in.server().given_up, [1, 1, 1]);
    assert_eq!(other.result(), None);
}

#[test]
fn a_late_answer_never_reaches_a_newer_request() {
    let stand_in = StandIn::<_, 2>::with_replies(Tester::new());
    stand_in.server().ignores_given_up = true;
    let client = stand_in.client(1);
    let first = client.begin(Request::Wait(10));
    // Both use the same Reply, one after the other.
    assert_eq!(client.ask(Request::Echo(0)), Ok(Answer::Number(0)));
    let old = stand_in.server().waiting.pop();
    let second = client.begin(Request::Wait(11));
    let new = stand_in.server().waiting.pop();
    stand_in.server().waiting.extend(old);
    stand_in.signal(1);
    assert_eq!(first.result(), failure(Error::Gone));
    assert_eq!(second.result(), None, "it has the answer to the first one");
    stand_in.server().waiting.extend(new);
    stand_in.signal(2);
    assert_eq!(second.result(), number(2));
}

#[test]
fn a_late_answer_never_reaches_the_request_that_is_being_handled() {
    let stand_in = StandIn::<_, 2>::with_replies(Tester::new());
    stand_in.server().ignores_given_up = true;
    let client = stand_in.client(1);
    let first = client.begin(Request::Wait(10));
    let second = client.begin(Request::Wait(11));
    // This request has the Reply that the first one had.
    let finish = stand_in.client(2).ask(Request::Finish);
    assert_eq!(finish, Ok(Answer::Number(2)));
    assert_eq!(first.result(), failure(Error::Gone));
    assert_eq!(second.result(), number(11));
}

#[test]
fn one_reply_always_stays_free() {
    let stand_in = StandIn::<_, 3>::with_replies(Tester::new());
    let first = stand_in.client(1).begin(Request::Wait(10));
    let second = stand_in.client(2).begin(Request::Wait(20));
    let third = stand_in.client(3).begin(Request::Wait(30));
    assert_eq!(third.result(), failure(Error::LimitReached));
    // It still answers what needs no waiting.
    let echo = stand_in.client(3).ask(Request::Echo(7));
    assert_eq!(echo, Ok(Answer::Number(7)));
    // Its older request ends first, so a client that waits already can always wait again.
    let again = stand_in.client(2).begin(Request::Wait(21));
    assert_eq!(second.result(), failure(Error::Gone));
    assert_eq!((first.result(), again.result()), (None, None));

    stand_in.signal(1);
    let third = stand_in.client(3).begin(Request::Wait(31));
    assert_eq!(third.result(), None);
}

#[test]
fn a_program_that_only_sends_cannot_use_up_the_replies() {
    let stand_in = StandIn::<_, 2>::with_replies(Tester::new());
    for round in 0..10 {
        stand_in.client(1).send(&Request::Wait(round));
    }
    // Its last request is kept, and only that one.
    assert_eq!(stand_in.server().waiting.len(), 1);
    stand_in.signal(1);
    assert_all_free(&stand_in);
}

#[test]
fn with_one_reply_nothing_is_kept() {
    let stand_in = StandIn::<_, 1>::with_replies(Tester::new());
    let client = stand_in.client(1);
    let limit = Err(Failure::Error(Error::LimitReached));
    assert_eq!(client.ask(Request::Wait(10)), limit);
    assert_eq!(client.ask(Request::Echo(7)), Ok(Answer::Number(7)));
}

#[test]
fn a_strange_badge_is_refused() {
    let stand_in = StandIn::new(Tester::new());
    let kept = stand_in.client(12).begin(Request::Wait(10));
    let echo = Request::Echo(7).encode();
    let refused = Some(Error::NotAllowed.encode());
    let fault = 1 << 63;
    // No number, a number with a Thread but no fault, and a fault with another label.
    for badge in [0, 1 << 48, 12 | 1 << 48, fault, fault | 12] {
        assert_eq!(stand_in.message(badge, echo), refused, "{badge:#x}");
    }
    // None of them comes from program 12.
    assert_eq!(kept.result(), None);
    assert!(stand_in.server().faults.is_empty());
    // The label of a fault does not make one.
    let label = Message {
        label: abi::FAULT,
        ..echo
    };
    let unknown = Some(Error::UnknownOperation.encode());
    assert_eq!(stand_in.message(13, label), unknown);
}

#[test]
fn a_capability_that_nobody_asked_for_is_deleted() {
    let stand_in = StandIn::new(Tester::new());
    let gift = stand_in.capability();
    let with_gift = |request: Request| request.encode().with_capability(gift);
    // The request is carried out as if it had not come.
    let echo = stand_in.message(1, with_gift(Request::Echo(7)));
    assert_eq!(echo, Some(Message::success([7, 0, 0, 0])));
    assert_eq!(stand_in.held(gift), 0);
    // The same if the server keeps the request, refuses it, or does not understand it.
    assert_eq!(stand_in.message(1, with_gift(Request::Wait(7))), None);
    assert_eq!(stand_in.held(gift), 0);
    let mut unknown = with_gift(Request::Echo(7));
    unknown.label = 0;
    let refused = Some(Error::UnknownOperation.encode());
    assert_eq!(stand_in.message(1, unknown), refused);
    let refused = Some(Error::NotAllowed.encode());
    assert_eq!(stand_in.message(0, with_gift(Request::Echo(7))), refused);
    assert_eq!(stand_in.held(gift), 0);
    // The slot is empty for one that is asked for.
    let store = stand_in.client(1).ask(Request::Store(gift));
    assert_eq!(store, Ok(Answer::Number(0)));
    assert_eq!(stand_in.held(gift), 1);
}

#[test]
fn an_answer_brings_a_capability() {
    let stand_in = StandIn::new(Tester::new());
    let gift = stand_in.capability();
    stand_in.give(gift, GIFT);
    let client = stand_in.client(1);
    assert_eq!(client.ask(Request::Fetch), Ok(Answer::Capability(gift)));
    // The server has it still.
    assert_eq!(stand_in.held(gift), 1);

    // Also the one that has come with the request. The server does not keep that.
    let mirror = stand_in.capability();
    let answer = client.ask(Request::Reflect(mirror));
    assert_eq!(answer, Ok(Answer::Capability(mirror)));
    assert_eq!(stand_in.held(mirror), 0);
}

#[test]
fn an_answer_without_its_capability_becomes_an_error() {
    let stand_in = StandIn::new(Tester::new());
    let client = stand_in.client(1);
    let gone = Err(Failure::Error(Error::Gone));
    assert_eq!(client.ask(Request::Fetch), gone);
    let gift = stand_in.capability();
    stand_in.give(gift, GIFT);
    stand_in.revoke(gift);
    assert_eq!(client.ask(Request::Fetch), gone);
    assert_eq!(client.ask(Request::Store(gift)), Err(NO_CAPABILITY));
}

#[test]
fn a_new_capability_replaces_the_old_one() {
    let stand_in = StandIn::new(Tester::new());
    let [old, new] = [(); 2].map(|()| stand_in.capability());
    let client = stand_in.client(1);
    for gift in [old, new] {
        assert_eq!(client.ask(Request::Store(gift)), Ok(Answer::Number(0)));
    }
    assert_eq!((stand_in.held(old), stand_in.held(new)), (0, 1));
    assert_eq!(client.ask(Request::Fetch), Ok(Answer::Capability(new)));
}

#[test]
fn a_client_that_has_disappeared_costs_nobody_an_answer() {
    let stand_in = StandIn::<_, 3>::with_replies(Tester::new());
    let gone = stand_in.client(1);
    let lost = gone.begin(Request::Wait(10));
    let other = stand_in.client(2).begin(Request::Wait(20));
    gone.end();
    let finish = stand_in.client(3).ask(Request::Finish);
    assert_eq!(finish, Ok(Answer::Number(2)));
    assert_eq!((lost.result(), other.result()), (None, number(20)));
    // Both Replies can be used again.
    let again = [4, 5].map(|client| stand_in.client(client).begin(Request::Wait(client)));
    stand_in.signal(1);
    assert_eq!(again.map(|kept| kept.result()), [number(1), number(1)]);
}

#[test]
fn a_client_is_signalled_until_it_takes_the_notification_back() {
    let stand_in = StandIn::new(Tester::new());
    let first = stand_in.notification();
    let client = stand_in.client(1);
    assert_eq!(client.ask(Request::Listen(first)), Ok(Answer::Number(0)));
    assert_eq!(stand_in.signals(first), 1, "the signal at the start");
    stand_in.signal(1);
    stand_in.signal(1);
    assert_eq!(stand_in.signals(first), 3);

    // Something else is refused, and the first one stays.
    let wrong = stand_in.capability();
    assert_eq!(client.ask(Request::Listen(wrong)), Err(NO_CAPABILITY));
    assert_eq!((stand_in.held(wrong), stand_in.held(first)), (0, 1));

    stand_in.server().listeners.clear();
    let second = stand_in.notification();
    assert_eq!(client.ask(Request::Listen(second)), Ok(Answer::Number(0)));
    assert_eq!((stand_in.held(first), stand_in.held(second)), (0, 1));
    stand_in.signal(1);
    assert_eq!((stand_in.signals(first), stand_in.signals(second)), (3, 2));

    // The server notices it at the next signal, and empties the slot.
    stand_in.revoke(second);
    stand_in.signal(1);
    assert!(stand_in.server().listeners.is_empty());

    // The same if the slot holds something that nobody can signal.
    let program = ProgramNumber::new(1).unwrap();
    stand_in.give(wrong, listener(program));
    stand_in.server().listeners.push(program);
    stand_in.signal(1);
    assert_eq!(stand_in.held(wrong), 0);
}

#[test]
fn a_server_learns_at_once_whether_its_answer_has_arrived() {
    // It works also while no other Reply is free.
    let stand_in = StandIn::<_, 2>::with_replies(Tester::new());
    let waiting = stand_in.client(1).begin(Request::Wait(10));
    let client = stand_in.client(2);
    let now = Request::Odd(Odd::AnswerNow);
    assert_eq!(client.ask(now), Ok(Answer::Number(7)));
    // This time, nobody waits for it.
    client.send(&now);
    assert_eq!(client.ask(now), Ok(Answer::Number(7)));
    assert_eq!(stand_in.server().arrived, [true, false, true]);
    assert_eq!(waiting.result(), None);
}

/// What the server says about a request, and what it does with it, can disagree.
#[test]
fn a_confused_server_still_answers_once_and_loses_no_reply() {
    let expected = [
        (Odd::NoAnswer, failure(Error::Gone)),
        (Odd::OnlySaysKept, failure(Error::Gone)),
        (Odd::KeepAndAnswer, number(5)),
        (Odd::KeepAndRefuse, failure(Error::NotFound)),
        (Odd::KeepAndFinish, number(6)),
        (Odd::AnswerNow, number(7)),
    ];
    for (odd, expected) in expected {
        for uses_kept in [false, true] {
            let stand_in = StandIn::<_, 2>::with_replies(Tester::new());
            let pending = stand_in.client(1).begin(Request::Odd(odd));
            assert_eq!(pending.result(), expected, "{odd:?}");
            // What it has kept is worth nothing now.
            if uses_kept {
                stand_in.signal(1);
                assert_eq!(pending.result(), expected, "{odd:?}");
            }
            assert_all_free(&stand_in);
        }
    }
}

const PAGE_FAULT: Fault = Fault {
    program: ProgramNumber::new(12).unwrap(),
    thread: ThreadNumber::new(3).unwrap(),
    number: 14,
    address: 0x1000,
    code: 4,
    instruction: 0x40_0000,
};

#[test]
fn a_fault_has_an_answer_of_its_own() {
    let stand_in = StandIn::new(Tester::new());
    let waiting = stand_in.client(12).begin(Request::Wait(10));
    for decision in [AfterFault::Continue, AfterFault::Stop, AfterFault::NoAnswer] {
        stand_in.server().after_fault = decision;
        assert_eq!(stand_in.fault(PAGE_FAULT), decision);
    }
    assert_eq!(stand_in.server().faults, [PAGE_FAULT; 3]);
    // The Thread can only have caused it while the program does not wait, but another one
    // can wait in its name.
    assert_eq!(waiting.result(), None);

    // The kernel lets a Thread continue only after the label 0.
    let message = Message {
        label: abi::FAULT,
        words: [14, 0x5000, 6, 0x40_1234],
        capability: None,
    };
    let badge = 1 << 63 | 5 << 48 | 12;
    stand_in.server().after_fault = AfterFault::Continue;
    let answer = stand_in.message(badge, message);
    assert_eq!(answer, Some(Message::success([0; 4])));
    // The order of the words is that of the kernel.
    let expected = Fault {
        program: ProgramNumber::new(12).unwrap(),
        thread: ThreadNumber::new(5).unwrap(),
        number: 14,
        address: 0x5000,
        code: 6,
        instruction: 0x40_1234,
    };
    assert_eq!(stand_in.server().faults.last(), Some(&expected));
    for decision in [AfterFault::Stop, AfterFault::NoAnswer] {
        stand_in.server().after_fault = decision;
        let answer = stand_in.message(badge, message).unwrap();
        assert_ne!(answer.label, 0);
        assert_eq!((answer.words, answer.capability), ([0; 4], None));
    }
}

#[test]
fn a_server_that_knows_no_faults_refuses_them() {
    let stand_in = StandIn::new(runtime::example::ExampleServer::<1>::new());
    assert_eq!(stand_in.fault(PAGE_FAULT), AfterFault::Stop);
}

#[test]
#[should_panic(expected = "would wait for ever")]
fn asking_for_something_that_waits_is_a_mistake_in_the_test() {
    let stand_in = StandIn::new(Tester::new());
    let _ = stand_in.client(1).ask(Request::Wait(1));
}
