//! Replies: who can answer whom, and when. See `docs/spec/messages.md`, "Answers",
//! and `docs/spec/syscalls.md`, "reply and reply_recv".

use abi::Error;
use kcore::cap::Rights;

use super::make;
use super::scene::{
    BADGED, CLIENT, ENDPOINT, OTHER, REPLIES, SERVER, SPARE, TARGET, answered, call, destroy,
    message, objects, recv, reply, reply_recv, result, returns, run, scene, send, sent, state,
    succeeds, waits,
};
use super::threads::started;
use crate::common::model::{Kind, State};
use crate::common::{Os, PLENTY, Request, SMALL, check_messages, inside, own, revoke};

/// "A server with several Replies can answer in any order, and receive more messages
/// in between."
#[test]
fn a_server_can_answer_in_any_order() {
    check_messages(|os| {
        let [server, one, two] = scene(os);
        let three = started(os, 13, 5);
        waits(os, one, call(ENDPOINT, 10));
        waits(os, two, call(ENDPOINT, 20));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        succeeds(os, server, recv(ENDPOINT, REPLIES[1]));
        assert_eq!(message(os, server), sent(0, 20));
        // Another message in between, without an answer.
        waits(os, three, send(ENDPOINT, 30));
        succeeds(os, server, recv(ENDPOINT, 0));
        assert_eq!(message(os, server), sent(0, 30));

        succeeds(os, server, reply(REPLIES[1], 21));
        assert_eq!(message(os, two), answered(21));
        assert!(state(os, one).waits());
        succeeds(os, server, reply(REPLIES[0], 11));
        assert_eq!(message(os, one), answered(11));
    });
}

/// The label of an answer means what the programs want, also if it is not 0: only for a
/// fault does the kernel look at it.
#[test]
fn an_answer_can_have_any_label() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        for label in [1, 0xfa17, u64::MAX] {
            waits(os, client, call(ENDPOINT, 1));
            succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            let answer = Request {
                label,
                ..reply(REPLIES[0], 2)
            };
            succeeds(os, server, answer);
            let mut expected = answered(2);
            expected.label = label;
            assert_eq!(message(os, client), expected);
            assert_eq!(state(os, client), State::Ready);
        }
    });
}

/// "A Reply is connected to at most one Thread. `recv` refuses one that is still
/// connected to a caller." Even if nobody would have to wait.
#[test]
fn a_connected_reply_is_refused() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        let [object] = objects(os, [REPLIES[0]]);
        waits(os, client, call(ENDPOINT, 10));
        waits(os, other, call(ENDPOINT, 20));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        returns(
            os,
            server,
            recv(ENDPOINT, REPLIES[0]),
            Err(Error::ReplyInUse),
        );
        assert_eq!(os.user_of(object), Some(client));
        succeeds(os, server, reply(REPLIES[0], 0));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        assert_eq!(os.user_of(object), Some(other));
    });
}

/// "or another Thread waits to receive with it". Such a Reply has no caller.
#[test]
fn a_reply_of_a_receiver_is_refused() {
    check_messages(|os| {
        let [server, other, client] = scene(os);
        let [object, endpoint] = objects(os, [REPLIES[0], ENDPOINT]);
        waits(os, server, recv(ENDPOINT, REPLIES[0]));
        for (asks, error) in [
            (recv(ENDPOINT, REPLIES[0]), Error::ReplyInUse),
            (reply_recv(ENDPOINT, REPLIES[0], 0), Error::ReplyInUse),
            (reply(REPLIES[0], 0), Error::NoCaller),
        ] {
            returns(os, other, asks, Err(error));
        }
        assert_eq!(os.waiting_at(endpoint), [server]);
        assert_eq!(os.user_of(object), Some(server));
        // The capability can still go through the other Reply.
        waits(os, other, recv(ENDPOINT, REPLIES[1]));
        waits(os, client, call(ENDPOINT, 1));
        assert_eq!(os.user_of(object), Some(client));
    });
}

/// AMBIGUOUS: `reply_recv` "first makes the checks 1 and 2 of `recv`, then those of
/// `reply`", and `ReplyInUse` takes the place of a missing caller, which is the last
/// check of `reply`. So a wrong capability comes before it.
#[test]
fn reply_recv_checks_the_capability_before_the_reply_is_in_use() {
    check_messages(|os| {
        let [server, other, _] = scene(os);
        waits(os, server, recv(ENDPOINT, REPLIES[0]));
        for (capability, error) in [
            (SPARE, Error::EmptySlot),
            (SMALL, Error::CannotCopy),
            (ENDPOINT, Error::ReplyInUse),
        ] {
            let asks = Request {
                capability,
                ..reply_recv(ENDPOINT, REPLIES[0], 0)
            };
            returns(os, other, asks, Err(error));
        }
    });
}

/// "`reply_recv` […] is `reply` followed by `recv` with the same Reply, in one call."
/// If somebody has already sent, it does not wait.
#[test]
fn reply_recv_answers_and_receives() {
    check_messages(|os| {
        let [server, one, two] = scene(os);
        let [object] = objects(os, [REPLIES[0]]);
        waits(os, one, call(ENDPOINT, 10));
        waits(os, two, call(BADGED, 20));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        succeeds(os, server, reply_recv(ENDPOINT, REPLIES[0], 11));
        assert_eq!(message(os, one), answered(11));
        assert_eq!(message(os, server), sent(42, 20));
        assert_eq!(os.user_of(object), Some(two));
        // Now nobody has sent.
        waits(os, server, reply_recv(ENDPOINT, REPLIES[0], 21));
        assert_eq!(message(os, two), answered(21));
        assert_eq!(os.user_of(object), Some(server));
        // The next message comes from somebody who was answered before.
        waits(os, one, call(ENDPOINT, 12));
        assert_eq!(message(os, server), sent(0, 12));
    });
}

/// "A missing caller is not an error here, because a caller can disappear at any time
/// and the server must go on."
#[test]
fn reply_recv_goes_on_without_a_caller() {
    check_messages(|os| {
        for how in 0..3 {
            let [server, client, other] = scene(os);
            // At first there never was one.
            waits(os, server, reply_recv(ENDPOINT, REPLIES[0], 1));
            waits(os, client, call(ENDPOINT, 10));
            waits(os, other, call(ENDPOINT, 20));
            match how {
                0 => assert_eq!(os.stop(CLIENT), Ok(())),
                1 => destroy(os, CLIENT),
                // Somebody has answered already.
                _ => succeeds(os, server, reply(REPLIES[0], 1)),
            }
            returns(os, server, reply(REPLIES[0], 0), Err(Error::NoCaller));
            succeeds(os, server, reply_recv(ENDPOINT, REPLIES[0], 11));
            assert_eq!(message(os, server), sent(0, 20));
            assert_eq!(os.revoke(own(crate::common::ROOMY)), Ok(()));
            assert_eq!(os.dying(), []);
        }
    });
}

/// "If any check fails, nothing has been sent." With a caller that waits.
#[test]
fn a_reply_recv_that_fails_sends_nothing() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        assert_eq!(
            os.copy(
                own(ENDPOINT),
                own(SPARE),
                Rights {
                    read: false,
                    ..Rights::ALL
                },
                0
            ),
            Ok(())
        );
        waits(os, client, call(ENDPOINT, 10));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        let before = os.thread(client);
        let good = reply_recv(ENDPOINT, REPLIES[0], 1);
        let bad = [
            (Request { first: 35, ..good }, Error::EmptySlot),
            (
                Request {
                    first: REPLIES[0],
                    ..good
                },
                Error::WrongKind,
            ),
            (
                Request {
                    first: SPARE,
                    ..good
                },
                Error::MissingRight,
            ),
            (Request { reply: 0, ..good }, Error::InvalidSlot),
            (Request { reply: 35, ..good }, Error::EmptySlot),
            (
                Request {
                    reply: ENDPOINT,
                    ..good
                },
                Error::WrongKind,
            ),
            (
                Request {
                    capability: 35,
                    ..good
                },
                Error::EmptySlot,
            ),
            (
                Request {
                    capability: SMALL,
                    ..good
                },
                Error::CannotCopy,
            ),
            (
                Request {
                    capability: 1000,
                    ..good
                },
                Error::InvalidSlot,
            ),
        ];
        for (asks, error) in bad {
            returns(os, server, asks, Err(error));
            assert_eq!(os.thread(client), before);
        }
        waits(os, server, good);
        assert_eq!(message(os, client), answered(1));
    });
}

/// The table of exceptions: "`reply_recv` with `Cancelled`: the answer has been
/// sent."
#[test]
fn a_cancelled_reply_recv_has_answered() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        waits(os, client, call(ENDPOINT, 10));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        waits(os, server, reply_recv(ENDPOINT, REPLIES[0], 7));
        let before = os.thread(server).registers;
        assert_eq!(os.stop(SERVER), Ok(()));
        assert_eq!(result(os, server), Err(Error::Cancelled));
        assert_eq!(message(os, client), answered(7));
        // "If the call fails, only `rax` changes", so also not the register for a
        // capability to send.
        let number = os.layout.machine.registers.number;
        let mut after = os.thread(server).registers;
        after[number] = before[number];
        assert_eq!(after, before);
    });
}

/// "The capability for the Reply is the permission to answer. The server can move it
/// to another Thread, which then answers." Here it goes to a table that only the
/// other Thread uses.
#[test]
fn a_moved_reply_answers() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        assert_eq!(
            os.retype(own(SMALL), Kind::CapTable, 9, 1, own(SPARE)),
            Ok(())
        );
        assert_eq!(os.attach(OTHER, 1, SPARE), Ok(()));
        waits(os, client, call(ENDPOINT, 10));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        assert_eq!(os.move_cap(own(REPLIES[0]), inside(SPARE, 3)), Ok(()));
        returns(os, server, reply(REPLIES[0], 0), Err(Error::EmptySlot));
        succeeds(os, other, reply(3, 8));
        assert_eq!(message(os, client), answered(8));
    });
}

/// "A *copy* stays valid for later messages too, so the server must revoke it before
/// it uses the Reply again."
#[test]
fn a_copied_reply_answers_later_messages_too() {
    check_messages(|os| {
        let [server, client, helper] = scene(os);
        let copied = os.copy(own(REPLIES[0]), own(SPARE), Rights::NONE, 0);
        assert_eq!(copied, Ok(()));
        for word in [1, 2] {
            waits(os, client, call(ENDPOINT, 10));
            succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            // Either one answers, and then neither can.
            succeeds(os, helper, reply(SPARE, word));
            assert_eq!(message(os, client), answered(word));
            returns(os, helper, reply(SPARE, 0), Err(Error::NoCaller));
            returns(os, server, reply(REPLIES[0], 0), Err(Error::NoCaller));
        }
        // Revoking the copy keeps the Reply and its caller.
        waits(os, client, call(ENDPOINT, 10));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        assert_eq!(os.revoke(own(REPLIES[0])), Ok(()));
        assert!(state(os, client).waits());
        returns(os, helper, reply(SPARE, 0), Err(Error::EmptySlot));
        succeeds(os, server, reply(REPLIES[0], 3));
        assert_eq!(message(os, client), answered(3));
    });
}

/// "If a Reply dies, its caller gets the error `NoReply`." With its last capability,
/// whatever slot that is in, and not before.
#[test]
fn a_reply_dies_with_its_last_capability() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        assert_eq!(
            os.copy(own(REPLIES[0]), own(SPARE), Rights::NONE, 0),
            Ok(())
        );
        waits(os, client, call(ENDPOINT, 10));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        let before = os.thread(client).registers;
        assert_eq!(os.delete(own(REPLIES[0])), Ok(()));
        assert!(state(os, client).waits());
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        // "Reply: finished at once."
        assert_eq!(os.dying(), []);
        assert_eq!(state(os, client), State::Ready);
        let mut expected = before;
        expected[os.layout.machine.registers.number] = Error::NoReply.number();
        assert_eq!(os.thread(client).registers, expected);
    });
}

/// "If a Reply dies while a Thread waits to receive with it, that Thread goes on
/// waiting without a Reply." Then every sender finds a receiver without one.
#[test]
fn a_receiver_goes_on_waiting_without_its_reply() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        let [endpoint] = objects(os, [ENDPOINT]);
        waits(os, server, recv(ENDPOINT, REPLIES[0]));
        waits(os, other, recv(ENDPOINT, REPLIES[1]));
        let before = os.thread(server);
        assert_eq!(os.delete(own(REPLIES[0])), Ok(()));
        // It keeps its place, and no register changes.
        assert_eq!(os.waiting_at(endpoint), [server, other]);
        let mut expected = before;
        expected.state = State::Receiving {
            at: endpoint,
            reply: None,
        };
        assert_eq!(os.thread(server), expected);
        returns(os, client, call(ENDPOINT, 1), Err(Error::NoReply));
        assert_eq!(message(os, server), sent(0, 1));
        // The other one has kept its own.
        waits(os, client, call(ENDPOINT, 2));
        succeeds(os, other, reply(REPLIES[1], 3));
        assert_eq!(message(os, client), answered(3));
    });
}

/// "A Reply whose last capability is in a dying CapTable has to wait for that table."
/// Until then, its caller waits.
#[test]
fn a_reply_in_a_dying_table_has_to_wait() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        assert_eq!(
            os.retype(own(SMALL), Kind::CapTable, 9, 1, own(SPARE)),
            Ok(())
        );
        waits(os, client, call(ENDPOINT, 1));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        assert_eq!(os.move_cap(own(REPLIES[0]), inside(SPARE, 4)), Ok(()));
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        for _ in 0..3 {
            assert!(state(os, client).waits());
            let _ = os.sweep(1);
        }
        assert!(state(os, client).waits());
        // The fourth step empties slot 4.
        let _ = os.sweep(1);
        assert_eq!(state(os, client), State::Ready);
        assert_eq!(result(os, client), Err(Error::NoReply));
    });
}

/// A caller that is gone frees the Reply, which then connects to the next one and not
/// to the old one.
#[test]
fn a_reply_forgets_a_caller_that_is_gone() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        let [object] = objects(os, [REPLIES[0]]);
        for kills in [false, true] {
            waits(os, client, call(ENDPOINT, 1));
            succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            if kills {
                destroy(os, CLIENT);
            } else {
                assert_eq!(os.stop(CLIENT), Ok(()));
                assert_eq!(result(os, client), Err(Error::NoReply));
            }
            assert_eq!(os.user_of(object), None);
            waits(os, other, call(ENDPOINT, 2));
            succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            assert_eq!(os.user_of(object), Some(other));
            succeeds(os, server, reply(REPLIES[0], 3));
            assert_eq!(message(os, other), answered(3));
            if !kills {
                assert_eq!(state(os, client), State::Stopped);
                assert_eq!(os.start(CLIENT), Ok(()));
            }
        }
    });
}

/// The RAM of a Reply that dies can be used again, and the new Reply is free.
#[test]
fn a_new_reply_is_free() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        assert_eq!(os.retype(own(SMALL), Kind::Reply, 0, 1, own(SPARE)), Ok(()));
        for _ in 0..2 {
            waits(os, client, call(ENDPOINT, 1));
            succeeds(os, server, recv(ENDPOINT, SPARE));
            assert_eq!(os.finish(&revoke(own(SMALL)), PLENTY), Ok(()));
            assert_eq!(result(os, client), Err(Error::NoReply));
            assert_eq!(os.retype(own(SMALL), Kind::Reply, 0, 1, own(SPARE)), Ok(()));
            returns(os, server, reply(SPARE, 0), Err(Error::NoCaller));
        }
    });
}

/// "`reply(reply, message, capability)` answers the caller that is connected to a
/// Reply. It never waits." A Thread needs nothing but the Reply for it.
#[test]
fn a_reply_needs_no_endpoint() {
    check_messages(|os: &mut Os| {
        let [server, client, helper] = scene(os);
        make(os, Kind::Reply, 1, TARGET);
        waits(os, client, call(ENDPOINT, 1));
        succeeds(os, server, recv(ENDPOINT, TARGET));
        // The helper has no capability for the Endpoint, which lives on.
        assert_eq!(
            os.retype(own(SMALL), Kind::CapTable, 9, 1, own(SPARE)),
            Ok(())
        );
        assert_eq!(os.attach(OTHER, 1, SPARE), Ok(()));
        assert_eq!(os.move_cap(own(TARGET), inside(SPARE, 1)), Ok(()));
        succeeds(os, helper, reply(1, 6));
        assert_eq!(message(os, client), answered(6));
        run(os, client);
    });
}
