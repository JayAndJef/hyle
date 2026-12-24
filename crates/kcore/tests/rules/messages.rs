//! Endpoints: who waits, who is served, and what arrives. See `docs/spec/messages.md`,
//! "A message", "Endpoints" and "Example".

use abi::Error;
use kcore::cap::Rights;

use super::scene::{
    BADGED, CLIENT, ENDPOINT, OTHER, REPLIES, SERVER, answered, call, destroy, faults, message,
    objects, recv, reply, reply_recv, result, returns, run, scene, send, sent, set_handler, state,
    succeeds, waits,
};
use super::threads::started;
use super::{READ, make};
use crate::common::model::{Held, Kind, SLOT, State};
use crate::common::{LARGE, Os, Request, SMALL, at, check_messages, inside, of_thread, own, some};

const WRITE: Rights = Rights {
    write: true,
    ..Rights::NONE
};

/// Sets up "Example": the server has the Endpoint in slot 10 and a Reply in slot 11.
/// The client has a table of its own, with the Endpoint in slot 7. Returns both
/// Threads, the client's last.
fn example(os: &mut Os) -> [u64; 2] {
    // The Reply comes from an Untyped of its own, in slot 9.
    assert_eq!(os.retype(own(SMALL), Kind::Untyped, 6, 1, own(9)), Ok(()));
    assert_eq!(os.retype(own(9), Kind::Reply, 0, 1, own(11)), Ok(()));
    make(os, Kind::Endpoint, 1, 10);
    let made = os.retype(own(LARGE), Kind::CapTable, 9, 1, own(8));
    assert_eq!(made, Ok(()));
    assert_eq!(os.copy(own(10), inside(8, 7), WRITE, 42), Ok(()));
    let server = started(os, 12, 5);
    let client = started(os, 13, 5);
    assert_eq!(os.attach(13, 1, 8), Ok(()));
    [server, client]
}

/// The table under "Example", line by line.
#[test]
fn the_example_with_a_client_and_a_server() {
    check_messages(|os| {
        let [server, client] = example(os);
        let [endpoint, slot] = objects(os, [10, 11]);
        assert_eq!(os.schedule(), Some(server));
        assert_eq!(os.ask(&recv(10, 11)), None);
        let waiting = State::Receiving {
            at: endpoint,
            reply: Some(slot),
        };
        assert_eq!(state(os, server), waiting);
        assert_eq!(os.waiting_at(endpoint), [server]);

        assert_eq!(os.schedule(), Some(client));
        let asks = Request {
            label: 1,
            words: [20, 22, 0, 0],
            ..call(7, 0)
        };
        assert_eq!(os.ask(&asks), None);
        // "Wakes with badge 42, label 1, words 20 and 22. Slot 11 is connected to the
        // client."
        let got = message(os, server);
        assert_eq!((got.result, got.badge, got.label), (Ok(()), 42, 1));
        assert_eq!(got.words, [20, 22, 0, 0]);
        assert_eq!(os.user_of(slot), Some(client));
        let awaiting = State::AwaitingAnswer {
            via: endpoint,
            reply: slot,
        };
        assert_eq!(state(os, client), awaiting);

        assert_eq!(os.schedule(), Some(server));
        assert_eq!(os.ask(&reply_recv(10, 11, 42)), None);
        assert_eq!(state(os, server), waiting);
        assert_eq!(os.user_of(slot), Some(server));
        assert_eq!(os.schedule(), Some(client));
        assert_eq!(message(os, client), answered(42));
    });
}

/// "If somebody revokes the Untyped of the Reply between steps 2 and 3, the client's
/// `call` returns `NoReply`."
#[test]
fn the_example_without_an_answer() {
    check_messages(|os| {
        let [server, client] = example(os);
        assert_eq!(os.schedule(), Some(server));
        assert_eq!(os.ask(&recv(10, 11)), None);
        assert_eq!(os.schedule(), Some(client));
        assert_eq!(os.ask(&call(7, 20)), None);
        assert_eq!(os.revoke(own(9)), Ok(()));
        assert_eq!(result(os, client), Err(Error::NoReply));
        assert_eq!(state(os, client), State::Ready);
        // The server cannot answer any more.
        returns(os, server, reply(11, 42), Err(Error::EmptySlot));
    });
}

/// "`send` and `call` wait until a Thread receives." And: "After `send`, the sender
/// continues as soon as somebody has received the message."
#[test]
fn a_sender_waits_for_a_receiver() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let [endpoint] = objects(os, [ENDPOINT]);
        waits(os, client, send(BADGED, 5));
        let sending = State::Sending {
            at: endpoint,
            badge: 42,
        };
        assert_eq!(state(os, client), sending);
        assert_eq!(os.waiting_at(endpoint), [client]);
        succeeds(os, server, recv(ENDPOINT, 0));
        assert_eq!(message(os, server), sent(42, 5));
        assert_eq!(state(os, client), State::Ready);
        assert_eq!(result(os, client), Ok(()));
        assert_eq!(os.waiting_at(endpoint), []);
    });
}

/// "`recv` waits until a Thread sends." Then the sender does not wait.
#[test]
fn a_receiver_waits_for_a_sender() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let [endpoint] = objects(os, [ENDPOINT]);
        waits(os, server, recv(ENDPOINT, 0));
        let receiving = State::Receiving {
            at: endpoint,
            reply: None,
        };
        assert_eq!(state(os, server), receiving);
        succeeds(os, client, send(ENDPOINT, 5));
        assert_eq!(message(os, server), sent(0, 5));
        assert_eq!(state(os, server), State::Ready);
        assert_eq!(state(os, client), State::Running);
    });
}

/// "After `call`, it goes on waiting until somebody answers." In both orders.
#[test]
fn a_caller_waits_for_the_answer() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let [endpoint, object] = objects(os, [ENDPOINT, REPLIES[0]]);
        for server_first in [true, false] {
            if server_first {
                waits(os, server, recv(ENDPOINT, REPLIES[0]));
                waits(os, client, call(BADGED, 7));
            } else {
                waits(os, client, call(BADGED, 7));
                let calling = State::Calling {
                    at: endpoint,
                    badge: 42,
                };
                assert_eq!(state(os, client), calling);
                succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            }
            assert_eq!(message(os, server), sent(42, 7));
            let awaiting = State::AwaitingAnswer {
                via: endpoint,
                reply: object,
            };
            assert_eq!(state(os, client), awaiting);
            assert_eq!(os.waiting_at(endpoint), []);
            assert_eq!(os.user_of(object), Some(client));
            succeeds(os, server, reply(REPLIES[0], 9));
            assert_eq!(message(os, client), answered(9));
            assert_eq!(state(os, client), State::Ready);
            assert_eq!(os.user_of(object), None);
        }
    });
}

/// "A server can receive without a Reply. A caller then gets `NoReply` at once,
/// although the message has arrived." In both orders.
#[test]
fn a_call_to_a_server_without_a_reply_fails() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        waits(os, server, recv(ENDPOINT, 0));
        returns(os, client, call(BADGED, 3), Err(Error::NoReply));
        assert_eq!(message(os, server), sent(42, 3));

        waits(os, client, call(BADGED, 6));
        succeeds(os, server, recv(ENDPOINT, 0));
        assert_eq!(message(os, server), sent(42, 6));
        assert_eq!(state(os, client), State::Ready);
        assert_eq!(result(os, client), Err(Error::NoReply));
    });
}

/// "They are served in the order in which they came, whatever their priority." Here
/// the senders differ in how they send, too.
#[test]
fn senders_are_served_in_their_order() {
    check_messages(|os| {
        let [server, first, second] = scene(os);
        let [endpoint] = objects(os, [ENDPOINT]);
        let third = started(os, 13, 5);
        waits(os, first, send(ENDPOINT, 10));
        waits(os, second, call(BADGED, 20));
        set_handler(os, 13, BADGED);
        faults(os, third, [14, 1, 2, 3]);
        for (slot, priority) in [(SERVER, 20), (CLIENT, 1), (OTHER, 7), (13, 9)] {
            assert_eq!(os.set_priority(slot, priority), Ok(()));
        }
        assert_eq!(os.waiting_at(endpoint), [first, second, third]);
        let expected = [(0, 1, 10), (42, 1, 20), (42, 0xfa17, 14)];
        for (badge, label, word) in expected {
            succeeds(os, server, recv(ENDPOINT, 0));
            let got = message(os, server);
            assert_eq!((got.badge, got.label, got.words[0]), (badge, label, word));
        }
        assert_eq!(os.waiting_at(endpoint), []);
    });
}

/// The same for receivers.
#[test]
fn receivers_are_served_in_their_order() {
    check_messages(|os| {
        let [first, sender, second] = scene(os);
        let third = started(os, 13, 5);
        let [endpoint] = objects(os, [ENDPOINT]);
        let receivers = [first, second, third];
        for receiver in receivers {
            waits(os, receiver, recv(ENDPOINT, 0));
        }
        for (slot, priority) in [(SERVER, 1), (OTHER, 3), (13, 4)] {
            assert_eq!(os.set_priority(slot, priority), Ok(()));
        }
        assert_eq!(os.waiting_at(endpoint), receivers);
        for (receiver, word) in receivers.into_iter().zip([10, 20, 30]) {
            succeeds(os, sender, send(ENDPOINT, word));
            assert_eq!(message(os, receiver), sent(0, word));
        }
    });
}

/// "Several Threads can wait at one Endpoint, all as senders or all as receivers."
/// The first, the middle and the last one leave, by being stopped or destroyed, and
/// the others keep their order.
#[test]
fn a_thread_can_leave_an_endpoint_from_anywhere() {
    check_messages(|os| {
        scene(os);
        let [endpoint] = objects(os, [ENDPOINT]);
        for kills in [false, true] {
            for leaves in some(0..3) {
                let threads = [13, 14, 15].map(|slot| started(os, slot, 5));
                for (thread, word) in threads.into_iter().zip([10, 20, 30]) {
                    waits(os, thread, send(ENDPOINT, word));
                }
                let slot = 13 + leaves;
                if kills {
                    assert_eq!(os.delete(own(slot)), Ok(()));
                } else {
                    assert_eq!(os.stop(slot), Ok(()));
                }
                let mut rest = threads.to_vec();
                rest.remove(usize::try_from(leaves).unwrap());
                assert_eq!(os.waiting_at(endpoint), rest);
                for slot in 13..16 {
                    assert_eq!(os.delete(own(slot)), Ok(()));
                }
                assert_eq!(os.waiting_at(endpoint), []);
            }
        }
    });
}

/// "`reply` […] wakes the caller and frees the Reply for the next message." After a
/// `send`, nobody waits for an answer, so the Reply is free at once.
#[test]
fn a_send_leaves_the_reply_free() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        let [object] = objects(os, [REPLIES[0]]);
        waits(os, server, recv(ENDPOINT, REPLIES[0]));
        assert_eq!(os.user_of(object), Some(server));
        succeeds(os, client, send(ENDPOINT, 1));
        assert_eq!(os.user_of(object), None);
        returns(os, server, reply(REPLIES[0], 0), Err(Error::NoCaller));
        // The sender came first.
        waits(os, client, send(ENDPOINT, 2));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        assert_eq!(os.user_of(object), None);
        waits(os, other, recv(ENDPOINT, REPLIES[0]));
    });
}

/// "The receiver also gets the badge of the capability that the sender used." The
/// badge counts from the moment of the call, even when that capability is gone: "a
/// message with an old badge can still arrive after the capability with it is gone."
#[test]
fn an_old_badge_can_still_arrive() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        for asks in [send(BADGED, 1), call(BADGED, 1)] {
            waits(os, client, asks);
            assert_eq!(os.revoke(own(ENDPOINT)), Ok(()));
            assert!(os.is_empty(BADGED));
            assert!(state(os, client).waits());
            succeeds(os, server, recv(ENDPOINT, 0));
            assert_eq!(message(os, server), sent(42, 1));
            let copied = os.copy(own(ENDPOINT), own(BADGED), Rights::ALL, 42);
            assert_eq!(copied, Ok(()));
        }
    });
}

/// "A Thread that waits in `recv` still gets the next message after its capability
/// has been revoked, and can answer it."
#[test]
fn a_receiver_without_a_capability_still_receives() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        assert_eq!(os.copy(own(ENDPOINT), own(30), READ, 0), Ok(()));
        waits(os, server, recv(30, REPLIES[0]));
        assert_eq!(os.revoke(own(ENDPOINT)), Ok(()));
        assert!(os.is_empty(30));
        waits(os, client, call(ENDPOINT, 4));
        assert_eq!(message(os, server), sent(0, 4));
        succeeds(os, server, reply(REPLIES[0], 5));
        assert_eq!(message(os, client), answered(5));
    });
}

/// "Deleting or revoking one capability for an Endpoint does not end the wait of a
/// Thread that used it, as long as the Endpoint lives." Only the last one counts, and
/// moving it changes nothing.
#[test]
fn an_endpoint_lives_until_its_last_capability_is_gone() {
    check_messages(|os| {
        let [_, client, _] = scene(os);
        let [endpoint] = objects(os, [ENDPOINT]);
        waits(os, client, send(BADGED, 1));
        assert_eq!(os.delete(own(BADGED)), Ok(()));
        assert_eq!(os.move_cap(own(ENDPOINT), own(30)), Ok(()));
        assert_eq!(os.waiting_at(endpoint), [client]);
        assert_eq!(os.dying(), []);
        assert_eq!(os.delete(own(30)), Ok(()));
        assert_eq!(os.dying(), [endpoint]);
    });
}

/// "To wake all clients, revoke the Untyped from which the Endpoint and the Replies
/// were made."
#[test]
fn a_service_can_be_taken_down() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        // Both objects come from an Untyped of 128 bytes in slot 30.
        assert_eq!(os.retype(own(SMALL), Kind::Untyped, 7, 1, own(30)), Ok(()));
        assert_eq!(os.retype(own(30), Kind::Endpoint, 0, 1, own(31)), Ok(()));
        assert_eq!(os.retype(own(30), Kind::Reply, 0, 1, own(32)), Ok(()));
        waits(os, server, recv(31, 32));
        waits(os, client, call(31, 1));
        waits(os, other, call(31, 2));
        // "Destroying the server's Thread does not end that."
        destroy(os, SERVER);
        assert!(state(os, client).waits() && state(os, other).waits());
        assert_eq!(os.revoke(own(30)), Ok(()));
        // One was received, and the other was not.
        assert_eq!(result(os, client), Err(Error::NoReply));
        assert_eq!(result(os, other), Err(Error::Cancelled));
        for thread in [client, other] {
            assert_eq!(state(os, thread), State::Ready);
        }
        assert_eq!(os.dying().len(), 1, "only the server's Thread");
    });
}

/// The rights decide who can do what. "Give clients only the Write right. Whoever has
/// Read can take the messages of others".
#[test]
fn each_right_allows_its_own_calls() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        assert_eq!(os.copy(own(ENDPOINT), own(30), READ, 0), Ok(()));
        assert_eq!(os.copy(own(ENDPOINT), own(31), WRITE, 0), Ok(()));
        for asks in [send(30, 0), call(30, 0)] {
            returns(os, client, asks, Err(Error::MissingRight));
        }
        for asks in [recv(31, 0), reply_recv(31, REPLIES[0], 0)] {
            returns(os, server, asks, Err(Error::MissingRight));
        }
        waits(os, server, recv(30, 0));
        succeeds(os, client, send(31, 8));
        assert_eq!(message(os, server), sent(0, 8));
    });
}

/// A Thread that waits is neither started nor given new registers. "For a Thread in
/// any other state, the call does nothing." And: "it is Stopped (`NotStopped`)."
#[test]
fn a_waiting_thread_is_left_alone() {
    check_messages(|os| {
        let [_, client, _] = scene(os);
        waits(os, client, send(ENDPOINT, 1));
        let before = os.thread(client);
        // Not even its slots are checked.
        for index in [1, 2] {
            assert_eq!(os.delete(of_thread(CLIENT, index)), Ok(()));
        }
        assert_eq!(os.start(CLIENT), Ok(()));
        let set = os.set_registers(CLIENT, 0x1000, 0, 0);
        assert_eq!(set, Err(Error::NotStopped));
        assert_eq!(os.thread(client), before);
        // Its new priority counts once it is woken.
        assert_eq!(os.set_priority(CLIENT, 8), Ok(()));
        let mut expected = before;
        expected.priority = 8;
        assert_eq!(os.thread(client), expected);
        assert_eq!(os.held(client + SLOT), Held::Empty);
    });
}

/// Two Endpoints do not disturb each other.
#[test]
fn each_endpoint_has_its_own_queue() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        make(os, Kind::Endpoint, 1, 30);
        waits(os, client, send(ENDPOINT, 1));
        waits(os, other, send(30, 2));
        let [one, two] = objects(os, [ENDPOINT, 30]);
        assert_eq!(
            (os.waiting_at(one), os.waiting_at(two)),
            (vec![client], vec![other])
        );
        succeeds(os, server, recv(30, 0));
        assert_eq!(message(os, server), sent(0, 2));
        waits(os, server, recv(30, 0));
        assert_eq!(os.waiting_at(one), [client]);
        assert_eq!(os.cap(at(30)).kind, Kind::Endpoint);
        run(os, other);
    });
}
