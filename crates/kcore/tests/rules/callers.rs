//! The callers of an Endpoint: Threads that wait for the answer to a message that came
//! through it, and what happens to them when it dies. See `docs/spec/messages.md`,
//! "Answers" and "When waiting ends early", and `docs/design/messages.md`, "The callers
//! of an Endpoint".

use abi::Error;
use kcore::cap::Rights;
use kcore::machine::REGISTERS;
use kcore::ops::Progress;

use super::scene::{
    BADGED, CLIENT, ENDPOINT, OTHER, REPLIES, SERVER, SPARE, answered, call, destroy, faults,
    message, objects, recv, reply, reply_recv, result, returns, scene, send, sent, set_handler,
    state, succeeds, sweep_all, sweep_in_steps, wait, waits,
};
use super::threads::started;
use super::{make, object_in};
use crate::common::model::{Kind, State};
use crate::common::{
    Os, PLENTY, ROOMY, Request, SMALL, SMALL_START, at, check_messages, inside, own, retype,
    revoke, some,
};

/// The slot of the Endpoint in the small Untyped. It is the only child there.
const PORT: u64 = 50;

/// The slots of three Replies that live on when that Endpoint dies.
const LENT: [u64; 3] = [51, 52, 53];

/// The slots of the Threads that call.
const CALLERS: [u64; 3] = [13, 14, 15];

/// Three Threads call through the Endpoint in slot [`PORT`], the last one by a fault. The
/// server receives each message with another one of the [`LENT`] Replies. Returns the
/// server and the three.
fn three_callers(os: &mut Os) -> (u64, [u64; 3]) {
    let server = started(os, SERVER, 5);
    assert_eq!(
        os.retype(own(SMALL), Kind::Endpoint, 0, 1, own(PORT)),
        Ok(())
    );
    make(os, Kind::Reply, 3, LENT[0]);
    let callers = CALLERS.map(|slot| started(os, slot, 5));
    set_handler(os, CALLERS[2], PORT);
    for (number, caller) in callers.into_iter().enumerate() {
        if number == 2 {
            faults(os, caller, [14, 1, 2, 3]);
        } else {
            waits(os, caller, call(PORT, 10));
        }
        succeeds(os, server, recv(PORT, LENT[number]));
    }
    assert_eq!(os.callers_of(SMALL_START), callers);
    assert_eq!(os.waiting_at(SMALL_START), []);
    (server, callers)
}

/// Takes away everything that the tests here make.
fn clean_up(os: &mut Os) {
    for untyped in [SMALL, ROOMY] {
        assert_eq!(os.revoke(own(untyped)), Ok(()));
    }
    sweep_all(os);
}

fn registers(os: &Os, threads: [u64; 3]) -> [[u64; REGISTERS]; 3] {
    threads.map(|thread| os.thread(thread).registers)
}

/// Checks that the wait of caller `number` is over because no answer will come, and that
/// only the result of a call has changed.
#[track_caller]
fn is_over(os: &Os, callers: [u64; 3], number: usize, before: [[u64; REGISTERS]; 3]) {
    let mut expected = before[number];
    let after = if number == 2 {
        State::Stopped
    } else {
        expected[os.layout.machine.registers.number] = Error::NoReply.number();
        State::Ready
    };
    assert_eq!(state(os, callers[number]), after);
    assert_eq!(os.thread(callers[number]).registers, expected);
}

/// protocol.md: "Each waiting `call` returns". The server has received the message with a
/// Reply that another program has lent to it. The server ends: its Thread is destroyed
/// and the Untyped of its Endpoint revoked. The other program goes on, and never answers.
#[test]
fn a_client_does_not_wait_for_the_friend_of_a_server_that_has_ended() {
    check_messages(|os| {
        let friend = started(os, OTHER, 5);
        let client = started(os, CLIENT, 5);
        let server = started(os, SERVER, 5);
        // The friend has the first capability for the Reply, and the server a copy.
        make(os, Kind::Reply, 1, LENT[0]);
        make(os, Kind::Endpoint, 1, SPARE);
        let lent = os.copy(own(LENT[0]), own(LENT[1]), Rights::ALL, 0);
        assert_eq!(lent, Ok(()));
        assert_eq!(
            os.retype(own(SMALL), Kind::Endpoint, 0, 1, own(PORT)),
            Ok(())
        );
        waits(os, client, call(PORT, 1));
        succeeds(os, server, recv(PORT, LENT[1]));
        let before = os.thread(client).registers;

        destroy(os, SERVER);
        assert!(state(os, client).waits());
        assert_eq!(os.revoke(own(SMALL)), Ok(()));
        assert_eq!(state(os, client), State::Ready);
        let mut expected = before;
        expected[os.layout.machine.registers.number] = Error::NoReply.number();
        assert_eq!(os.thread(client).registers, expected);

        // "The Reply is then free, as after an answer."
        let [object] = objects(os, [LENT[0]]);
        assert_eq!(os.user_of(object), None);
        returns(os, friend, reply(LENT[0], 5), Err(Error::NoCaller));
        assert_eq!(os.thread(client).registers, expected);
        // Both can go on with something else.
        waits(os, friend, recv(SPARE, LENT[0]));
        waits(os, client, call(SPARE, 2));
        assert_eq!(message(os, friend), sent(0, 2));
        succeeds(os, friend, reply(LENT[0], 6));
        assert_eq!(message(os, client), answered(6));
    });
}

/// "A Thread that waits for an answer is in the list of callers of one Endpoint […]: the
/// one through which its message came." In the order in which the messages arrived,
/// whoever came first, and whatever badge the caller has used.
#[test]
fn each_endpoint_has_a_list_of_its_own() {
    check_messages(|os| {
        let [server, one, two] = scene(os);
        make(os, Kind::Endpoint, 1, SPARE);
        make(os, Kind::Reply, 1, SPARE + 1);
        let three = started(os, 13, 5);
        let [endpoint, other] = objects(os, [ENDPOINT, SPARE]);
        waits(os, server, recv(ENDPOINT, REPLIES[0]));
        waits(os, one, call(BADGED, 1));
        assert_eq!(os.callers_of(endpoint), [one]);
        waits(os, two, call(SPARE, 1));
        assert_eq!(os.callers_of(other), []);
        succeeds(os, server, recv(SPARE, REPLIES[1]));
        waits(os, three, call(ENDPOINT, 1));
        succeeds(os, server, recv(ENDPOINT, SPARE + 1));
        assert_eq!(os.callers_of(endpoint), [one, three]);
        assert_eq!(os.callers_of(other), [two]);

        destroy(os, SPARE);
        sweep_all(os);
        assert_eq!(result(os, two), Err(Error::NoReply));
        assert_eq!(os.callers_of(endpoint), [one, three]);
        succeeds(os, server, reply(SPARE + 1, 7));
        assert_eq!(message(os, three), answered(7));
        assert_eq!(os.callers_of(endpoint), [one]);
    });
}

/// Who sends without waiting for an answer, or gets none, is no caller.
#[test]
fn only_those_that_wait_for_an_answer_are_callers() {
    check_messages(|os| {
        let [server, one, two] = scene(os);
        let [endpoint] = objects(os, [ENDPOINT]);
        waits(os, one, send(ENDPOINT, 1));
        waits(os, two, call(ENDPOINT, 1));
        assert_eq!(os.callers_of(endpoint), []);
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        assert_eq!(os.callers_of(endpoint), []);
        succeeds(os, server, recv(ENDPOINT, 0));
        assert_eq!(result(os, two), Err(Error::NoReply));
        assert_eq!(os.callers_of(endpoint), []);
        destroy(os, ENDPOINT);
        assert_eq!(os.dying(), []);
    });
}

/// How a caller can leave while its Endpoint lives, or before the kernel comes to it.
#[derive(Clone, Copy, Debug)]
enum Leaves {
    ByReply,
    /// The Reply is used again at once, at another Endpoint.
    ByReplyRecv,
    ReplyDies,
    IsStopped,
    IsDestroyed,
}

impl Leaves {
    const ALL: [Self; 5] = [
        Self::ByReply,
        Self::ByReplyRecv,
        Self::ReplyDies,
        Self::IsStopped,
        Self::IsDestroyed,
    ];

    /// Lets the caller with this number leave. The Endpoint in slot [`SPARE`] is the
    /// other one.
    fn carry_out(self, os: &mut Os, server: u64, number: usize) {
        match self {
            Self::ByReply => succeeds(os, server, reply(LENT[number], 9)),
            Self::ByReplyRecv => {
                waits(os, server, reply_recv(SPARE, LENT[number], 9));
                assert_eq!(os.stop(SERVER), Ok(()));
                assert_eq!(os.start(SERVER), Ok(()));
            }
            Self::ReplyDies => destroy(os, LENT[number]),
            Self::IsStopped => assert_eq!(os.stop(CALLERS[number]), Ok(())),
            Self::IsDestroyed => assert_eq!(os.delete(own(CALLERS[number])), Ok(())),
        }
    }

    /// Checks what the caller finds.
    #[track_caller]
    fn check(self, os: &Os, callers: [u64; 3], number: usize, before: [[u64; REGISTERS]; 3]) {
        let caller = callers[number];
        match self {
            Self::ByReply | Self::ByReplyRecv => {
                assert_eq!(state(os, caller), State::Ready);
                if number == 2 {
                    // The label 0 lets it go on after its fault.
                    assert_eq!(os.thread(caller).registers, before[2]);
                } else {
                    assert_eq!(message(os, caller), answered(9));
                }
            }
            Self::ReplyDies => is_over(os, callers, number, before),
            Self::IsStopped => {
                assert_eq!(state(os, caller), State::Stopped);
                if number < 2 {
                    assert_eq!(result(os, caller), Err(Error::NoReply));
                }
            }
            Self::IsDestroyed => {}
        }
    }
}

/// Every way out of the list of a live Endpoint, for the first, the middle and the last
/// one. The others stay, in their order, and the death of the Endpoint reaches them and
/// nobody else.
#[test]
fn a_caller_leaves_the_list_in_every_way() {
    check_messages(|os| {
        for (way, number) in some(
            Leaves::ALL
                .map(|way| [0, 1, 2].map(|number| (way, number)))
                .concat(),
        ) {
            let (server, callers) = three_callers(os);
            make(os, Kind::Endpoint, 1, SPARE);
            let before = registers(os, callers);
            way.carry_out(os, server, number);
            way.check(os, callers, number, before);
            let mut others = vec![0, 1, 2];
            others.remove(number);
            let left: Vec<u64> = others.iter().map(|other| callers[*other]).collect();
            assert_eq!(os.callers_of(SMALL_START), left, "{way:?}");

            destroy(os, PORT);
            sweep_all(os);
            for other in others {
                is_over(os, callers, other, before);
            }
            way.check(os, callers, number, before);
            clean_up(os);
        }
    });
}

/// The same at a dying Endpoint. "Until then, whoever has the Reply can still answer a
/// caller of a dying Endpoint."
#[test]
fn a_caller_leaves_a_dying_endpoint_in_every_way() {
    check_messages(|os| {
        for (way, number) in some(
            Leaves::ALL
                .map(|way| [0, 1, 2].map(|number| (way, number)))
                .concat(),
        ) {
            let (server, callers) = three_callers(os);
            make(os, Kind::Endpoint, 1, SPARE);
            let before = registers(os, callers);
            destroy(os, PORT);
            assert_eq!(os.dying(), [SMALL_START]);
            assert_eq!(os.waiting_at(SMALL_START), callers);
            way.carry_out(os, server, number);
            way.check(os, callers, number, before);
            let mut others = vec![0, 1, 2];
            others.remove(number);
            let left: Vec<u64> = others.iter().map(|other| callers[*other]).collect();
            assert_eq!(os.waiting_at(SMALL_START), left, "{way:?}");
            sweep_all(os);
            for other in others {
                is_over(os, callers, other, before);
            }
            way.check(os, callers, number, before);
            clean_up(os);
        }
    });
}

/// "If all Threads have left on their own, the next step only finishes it."
#[test]
fn an_endpoint_whose_callers_have_all_left_needs_one_step() {
    check_messages(|os| {
        let (server, _) = three_callers(os);
        destroy(os, PORT);
        for slot in [LENT[1], LENT[0], LENT[2]] {
            assert_eq!(os.dying(), [SMALL_START]);
            succeeds(os, server, reply(slot, 0));
        }
        assert_eq!(os.waiting_at(SMALL_START), []);
        assert_eq!(os.dying(), [SMALL_START]);
        let _ = os.sweep(1);
        assert_eq!(os.dying(), []);
    });
}

/// One step ends one wait: first those in the queue, which get `Cancelled`, and then the
/// callers. `delete` itself wakes nobody, and the last step finishes the Endpoint.
#[test]
fn each_step_ends_the_wait_of_one_caller() {
    check_messages(|os| {
        for in_queue in some([0, 1, 3]) {
            let (_, callers) = three_callers(os);
            let queue: Vec<u64> = (0..in_queue)
                .map(|number| {
                    let sender = started(os, 20 + number, 5);
                    waits(os, sender, call(PORT, 1));
                    sender
                })
                .collect();
            let before = registers(os, callers);
            destroy(os, PORT);
            let mut left = [&queue[..], &callers].concat();
            while !left.is_empty() {
                assert_eq!(os.dying(), [SMALL_START]);
                assert_eq!(os.waiting_at(SMALL_START), left);
                assert!(left.iter().all(|thread| state(os, *thread).waits()));
                let first = left.remove(0);
                let _ = os.sweep(1);
                match callers.iter().position(|caller| *caller == first) {
                    Some(number) => is_over(os, callers, number, before),
                    None => assert_eq!(result(os, first), Err(Error::Cancelled)),
                }
            }
            assert_eq!(os.dying(), []);
            clean_up(os);
        }
    });
}

/// A receiver can wait at the Endpoint while others wait for an answer. Both waits end,
/// and the Replies of both are free.
#[test]
fn receivers_and_callers_wait_at_one_endpoint() {
    check_messages(|os| {
        let (server, callers) = three_callers(os);
        make(os, Kind::Reply, 1, SPARE);
        waits(os, server, recv(PORT, SPARE));
        let before = registers(os, callers);
        assert_eq!(os.waiting_at(SMALL_START), [server]);
        assert_eq!(os.callers_of(SMALL_START), callers);
        destroy(os, PORT);
        let _ = os.sweep(1);
        assert_eq!(result(os, server), Err(Error::Cancelled));
        assert_eq!(os.waiting_at(SMALL_START), callers);
        sweep_all(os);
        for number in 0..3 {
            is_over(os, callers, number, before);
        }
        for slot in [SPARE, LENT[0], LENT[1], LENT[2]] {
            let object = object_in(os, slot);
            assert_eq!(os.user_of(object), None);
        }
    });
}

/// "If the Endpoint and the Reply both die, the caller gets the same error, whichever dies
/// first." After a fault, the Thread is Stopped. Also if the second one dies before the
/// kernel has ended the wait.
#[test]
fn the_order_of_dying_makes_no_difference() {
    check_messages(|os| {
        for (endpoint_first, sweeps) in
            some([(true, true), (true, false), (false, true), (false, false)])
        {
            let (_, callers) = three_callers(os);
            let before = registers(os, callers);
            for is_endpoint in [endpoint_first, !endpoint_first] {
                if is_endpoint {
                    destroy(os, PORT);
                } else {
                    for slot in LENT {
                        destroy(os, slot);
                    }
                }
                if sweeps {
                    sweep_all(os);
                }
            }
            for number in 0..3 {
                is_over(os, callers, number, before);
            }
            sweep_all(os);
            for number in 0..3 {
                is_over(os, callers, number, before);
            }
            clean_up(os);
        }
    });
}

/// One `revoke` takes back an Untyped with both. It meets them in the order of their
/// addresses.
#[test]
fn an_untyped_with_the_endpoint_and_the_reply_is_revoked() {
    check_messages(|os| {
        for (first, second) in [(Kind::Endpoint, Kind::Reply), (Kind::Reply, Kind::Endpoint)] {
            for steps in some([1, 2, 3, PLENTY]) {
                let [server, client, _] = scene(os);
                for (kind, slot) in [(first, PORT), (second, LENT[0])] {
                    assert_eq!(os.retype(own(SMALL), kind, 0, 1, own(slot)), Ok(()));
                }
                let (port, lent) = if first == Kind::Endpoint {
                    (PORT, LENT[0])
                } else {
                    (LENT[0], PORT)
                };
                waits(os, client, call(port, 1));
                succeeds(os, server, recv(port, lent));
                assert_eq!(os.finish(&revoke(own(SMALL)), steps), Ok(()));
                assert_eq!(os.dying(), []);
                assert_eq!(state(os, client), State::Ready);
                assert_eq!(result(os, client), Err(Error::NoReply));
                clean_up(os);
            }
        }
    });
}

/// "It is also Stopped if the Endpoint or the Reply dies before the answer […]. For the
/// Endpoint, it does not matter whether the message has arrived already." No register
/// changes, so the Thread can be started again and causes the same fault.
#[test]
fn the_endpoint_of_a_handler_dies_after_the_message_has_arrived() {
    check_messages(|os| {
        for has_arrived in [false, true] {
            let [handler, thread, _] = scene(os);
            make(os, Kind::Endpoint, 1, PORT);
            set_handler(os, CLIENT, PORT);
            faults(os, thread, [14, 1, 2, 3]);
            if has_arrived {
                succeeds(os, handler, recv(PORT, REPLIES[0]));
            }
            let before = os.thread(thread).registers;
            destroy(os, PORT);
            assert!(state(os, thread).waits());
            sweep_all(os);
            assert_eq!(state(os, thread), State::Stopped);
            assert_eq!(os.thread(thread).registers, before);
            // The handler comes too late.
            returns(os, handler, reply(REPLIES[0], 0), Err(Error::NoCaller));
            assert_eq!(state(os, thread), State::Stopped);
            // With another handler, it can go on.
            set_handler(os, CLIENT, ENDPOINT);
            assert_eq!(os.start(CLIENT), Ok(()));
            faults(os, thread, [14, 1, 2, 3]);
            succeeds(os, handler, recv(ENDPOINT, REPLIES[0]));
            succeeds(os, handler, reply(REPLIES[0], 0));
            assert_eq!(state(os, thread), State::Ready);
            clean_up(os);
        }
    });
}

/// "Endpoint […]: finished at once if no Thread is in its queue, and for an Endpoint, if
/// no Thread waits for the answer". While it is dying, its RAM cannot be used again, and
/// everything that empties a dying object ends these waits, with any budget.
#[test]
fn an_endpoint_with_callers_dies_slowly() {
    check_messages(|os| {
        let calls = [
            None,
            Some(revoke(own(SMALL))),
            Some(retype(own(SMALL), Kind::Page, 0, 2, own(30))),
        ];
        for (call, steps) in some(
            calls
                .iter()
                .flat_map(|call| [1, 2, 3, 4, PLENTY].map(move |steps| (call, steps))),
        ) {
            let (_, callers) = three_callers(os);
            let before = registers(os, callers);
            destroy(os, PORT);
            assert_eq!(os.dying(), [SMALL_START]);
            assert_eq!(os.children(at(SMALL)), [SMALL_START]);
            match call {
                None => sweep_in_steps(os, steps),
                Some(call) => assert_eq!(os.finish(call, steps), Ok(())),
            }
            assert_eq!(os.dying(), []);
            for number in 0..3 {
                is_over(os, callers, number, before);
            }
            clean_up(os);
        }
    });
}

/// "Deleting or revoking one capability for an Endpoint does not end the wait of a Thread
/// that used it, as long as the Endpoint lives."
#[test]
fn callers_wait_until_the_last_capability_is_gone() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let [endpoint] = objects(os, [ENDPOINT]);
        waits(os, client, call(BADGED, 1));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        assert_eq!(os.delete(own(BADGED)), Ok(()));
        assert_eq!(os.callers_of(endpoint), [client]);
        // The last one is in a dying table.
        let made = os.retype(own(SMALL), Kind::CapTable, 9, 1, own(SPARE));
        assert_eq!(made, Ok(()));
        assert_eq!(os.move_cap(own(ENDPOINT), inside(SPARE, 2)), Ok(()));
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        let _ = os.sweep(1);
        assert_eq!(os.callers_of(endpoint), [client]);
        let _ = os.sweep(1);
        assert_eq!(os.waiting_at(endpoint), [client]);
        assert!(state(os, client).waits());
        sweep_all(os);
        assert_eq!(result(os, client), Err(Error::NoReply));
    });
}

/// The current Thread takes away the Endpoint through which it has received, and answers
/// before the kernel comes to it. `reply_recv` at another Endpoint does the same.
#[test]
fn a_server_can_answer_after_its_endpoint_has_died() {
    check_messages(|os| {
        for both in [false, true] {
            let [server, client, _] = scene(os);
            make(os, Kind::Endpoint, 1, PORT);
            waits(os, client, call(PORT, 1));
            succeeds(os, server, recv(PORT, REPLIES[0]));
            destroy(os, PORT);
            if both {
                waits(os, server, reply_recv(ENDPOINT, REPLIES[0], 3));
            } else {
                succeeds(os, server, reply(REPLIES[0], 3));
            }
            assert_eq!(message(os, client), answered(3));
            sweep_all(os);
            assert_eq!(message(os, client), answered(3));
            assert_eq!(state(os, client), State::Ready);
            clean_up(os);
        }
    });
}

/// `reply_recv` with a caller that the death of the Endpoint has taken: "A missing caller
/// is not an error here". It receives at another Endpoint.
#[test]
fn reply_recv_goes_on_after_the_endpoint_has_died() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        make(os, Kind::Endpoint, 1, PORT);
        waits(os, client, call(PORT, 1));
        succeeds(os, server, recv(PORT, REPLIES[0]));
        destroy(os, PORT);
        sweep_all(os);
        waits(os, other, call(ENDPOINT, 20));
        succeeds(os, server, reply_recv(ENDPOINT, REPLIES[0], 3));
        assert_eq!(result(os, client), Err(Error::NoReply));
        assert_eq!(message(os, server), sent(0, 20));
        let [endpoint] = objects(os, [ENDPOINT]);
        assert_eq!(os.callers_of(endpoint), [other]);
    });
}

/// Once its wait is over, a Thread can wait for anything again, and its links are its own.
#[test]
fn a_woken_caller_can_wait_again() {
    check_messages(|os| {
        let (server, callers) = three_callers(os);
        make(os, Kind::Notification, 1, SPARE);
        make(os, Kind::Endpoint, 1, SPARE + 1);
        destroy(os, PORT);
        let _ = os.sweep(1);
        // The others are still callers of the dying Endpoint.
        waits(os, callers[0], wait(SPARE));
        assert_eq!(os.waiting_at(SMALL_START), callers[1..]);
        let _ = os.sweep(1);
        waits(os, callers[1], call(SPARE + 1, 4));
        succeeds(os, server, recv(SPARE + 1, LENT[1]));
        let [endpoint] = objects(os, [SPARE + 1]);
        assert_eq!(os.callers_of(endpoint), [callers[1]]);
        assert_eq!(os.waiting_at(SMALL_START), callers[2..]);
        assert_eq!(os.sweep(PLENTY), Progress::Done);
        assert!(state(os, callers[1]).waits());
        let asks = Request {
            label: 3,
            ..reply(LENT[1], 0)
        };
        succeeds(os, server, asks);
        assert_eq!(message(os, callers[1]).label, 3);
    });
}
