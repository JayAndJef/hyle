//! Capabilities that travel with a message. See `docs/spec/messages.md`, "Sending a
//! capability".

use abi::Error;
use kcore::cap::Rights;

use super::scene::{
    BADGED, BELL, CLIENT, ENDPOINT, REPLIES, SERVER, SPARE, TARGET, call, destroy, faults, holds,
    message, objects, recv, reply, reply_recv, returns, scene, send, sent, set_handler, state,
    succeeds, waits,
};
use super::{ADDRESS, READ, make, map_three_tables, object_in};
use crate::common::model::{Held, Kind, SLOT};
use crate::common::{
    DEVICE, Os, Request, SMALL, SPACE, at, check_messages, inside, of_thread, own,
};

/// `recv` that offers a slot.
fn offers(target: u64) -> Request {
    Request {
        target,
        ..recv(ENDPOINT, REPLIES[0])
    }
}

/// `send` with a capability.
fn gives(capability: u64) -> Request {
    Request {
        capability,
        ..send(ENDPOINT, 1)
    }
}

/// Passes one message from the client to the server, in one of the two orders.
fn pass(os: &mut Os, threads: [u64; 3], sends: Request, receives: Request, sender_first: bool) {
    let [server, client, _] = threads;
    if sender_first {
        waits(os, client, sends);
        succeeds(os, server, receives);
    } else {
        waits(os, server, receives);
        succeeds(os, client, sends);
    }
}

/// "The kernel puts a copy there, as `copy` does. The copy is a child of the sender's
/// capability, so the sender can revoke it." Rights and badge stay the same.
#[test]
fn a_capability_arrives_as_a_child() {
    check_messages(|os| {
        let threads = scene(os);
        let rights = Rights {
            extra: false,
            ..Rights::ALL
        };
        assert_eq!(os.copy(own(BELL), own(SPARE), rights, 7), Ok(()));
        for sender_first in [false, true] {
            pass(os, threads, gives(SPARE), offers(TARGET), sender_first);
            let expected = os.cap(at(SPARE));
            assert_eq!(os.cap(at(TARGET)), expected);
            assert_eq!((expected.rights, expected.badge), (Some(rights), 7));
            assert_eq!(os.children(at(SPARE)), [at(TARGET)]);
            let got = message(os, threads[0]);
            let mut whole = sent(0, 1);
            whole.arrived = 1;
            assert_eq!(got, whole);
            assert_eq!(os.revoke(own(SPARE)), Ok(()));
            assert!(os.is_empty(TARGET));
        }
    });
}

/// "A capability that arrives can be of any kind". "What cannot be copied cannot be
/// sent: Untypeds and PageTables." The sender finds out before anything has passed.
#[test]
fn every_kind_that_can_be_copied_can_be_sent() {
    check_messages(|os| {
        let threads = scene(os);
        make(os, Kind::Page, 1, SPARE);
        make(os, Kind::PageTable, 1, SPARE + 1);
        for (slot, kind) in [
            (1, Kind::CapTable),
            (CLIENT, Kind::Thread),
            (ENDPOINT, Kind::Endpoint),
            (BELL, Kind::Notification),
            (REPLIES[1], Kind::Reply),
            (SPARE, Kind::Page),
            (SPACE, Kind::AddressSpace),
        ] {
            pass(os, threads, gives(slot), offers(TARGET), true);
            holds(os, TARGET, kind);
            assert_eq!(object_in(os, TARGET), object_in(os, slot));
            assert_eq!(message(os, threads[0]).arrived, 1);
            assert_eq!(os.delete(own(TARGET)), Ok(()));
        }
        waits(os, threads[0], offers(TARGET));
        for slot in [SMALL, DEVICE, SPARE + 1] {
            for asks in [
                gives(slot),
                Request {
                    capability: slot,
                    ..call(ENDPOINT, 1)
                },
            ] {
                returns(os, threads[1], asks, Err(Error::CannotCopy));
            }
        }
        assert!(state(os, threads[0]).waits());
    });
}

/// "The sender's capability for the Endpoint needs the Extra right." Without a
/// capability, it does not.
#[test]
fn sending_a_capability_needs_the_extra_right() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let write = Rights {
            write: true,
            ..Rights::NONE
        };
        assert_eq!(os.copy(own(ENDPOINT), own(SPARE), write, 9), Ok(()));
        waits(os, server, offers(TARGET));
        let weak = |request: Request| Request {
            first: SPARE,
            ..request
        };
        returns(os, client, weak(gives(BELL)), Err(Error::MissingRight));
        let calls = Request {
            capability: BELL,
            ..call(SPARE, 1)
        };
        returns(os, client, calls, Err(Error::MissingRight));
        succeeds(os, client, weak(gives(0)));
        assert_eq!(message(os, server), sent(9, 1));
        assert!(os.is_empty(TARGET));
    });
}

/// "A `reply` needs no right." The capability goes into the slot that the caller has
/// named in its `call`, also with `reply_recv`.
#[test]
fn an_answer_can_carry_a_capability() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        for both in [false, true] {
            let asks = Request {
                target: TARGET,
                ..call(ENDPOINT, 1)
            };
            waits(os, client, asks);
            if !both {
                succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
                let answer = Request {
                    capability: BELL,
                    ..reply(REPLIES[0], 2)
                };
                succeeds(os, server, answer);
            } else {
                succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
                let answer = Request {
                    capability: BELL,
                    ..reply_recv(ENDPOINT, REPLIES[0], 2)
                };
                waits(os, server, answer);
            }
            let got = message(os, client);
            assert_eq!((got.arrived, got.badge, got.words[0]), (1, 0, 2));
            holds(os, TARGET, Kind::Notification);
            assert_eq!(os.children(at(BELL)).first(), Some(&at(TARGET)));
            assert_eq!(os.delete(own(TARGET)), Ok(()));
        }
    });
}

/// "If the receiver named no slot, or one that is not empty, the message arrives
/// without the capability. The receiver learns whether one arrived. The sender does
/// not." syscalls.md: "`target` is not looked up in advance."
#[test]
fn a_capability_without_a_place_is_left_out() {
    check_messages(|os| {
        let threads = scene(os);
        // None, a full slot, and four that do not exist.
        for target in [0, BELL, 1000, 77 << 32 | 1, BELL << 32 | 1, u64::MAX] {
            for sender_first in [false, true] {
                pass(os, threads, gives(BADGED), offers(target), sender_first);
                assert_eq!(message(os, threads[0]), sent(0, 1), "{target:#x}");
                assert_eq!(super::scene::result(os, threads[1]), Ok(()));
                assert_eq!(os.children(at(BADGED)), []);
            }
        }
        // The other way round: a slot is offered and nothing comes.
        pass(os, threads, gives(0), offers(TARGET), true);
        assert_eq!(message(os, threads[0]), sent(0, 1));
        assert!(os.is_empty(TARGET));
    });
}

/// "The kernel looks at both slots when the message passes. If the sender's slot has
/// changed while it waited, that counts, as if it had sent later."
#[test]
fn the_slot_of_the_sender_counts_when_the_message_passes() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        make(os, Kind::Page, 1, SPARE + 1);
        assert_eq!(os.copy(own(BELL), own(SPARE), Rights::ALL, 3), Ok(()));
        // Another capability.
        waits(os, client, gives(SPARE));
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        assert_eq!(os.copy(own(SPARE + 1), own(SPARE), READ, 0), Ok(()));
        succeeds(os, server, offers(TARGET));
        holds(os, TARGET, Kind::Page);
        assert_eq!(os.children(at(SPARE)), [at(TARGET)]);
        assert_eq!(os.delete(own(TARGET)), Ok(()));
        // None.
        waits(os, client, gives(SPARE));
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        succeeds(os, server, offers(TARGET));
        assert_eq!(message(os, server), sent(0, 1));
        // One that cannot be copied.
        assert_eq!(os.copy(own(BELL), own(SPARE), Rights::ALL, 0), Ok(()));
        waits(os, client, gives(SPARE));
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        assert_eq!(os.move_cap(own(SMALL), own(SPARE)), Ok(()));
        succeeds(os, server, offers(TARGET));
        assert_eq!(message(os, server), sent(0, 1));
        assert!(os.is_empty(TARGET));
    });
}

/// The same for the slot of the receiver: it was empty and is not, or the other way
/// round.
#[test]
fn the_slot_of_the_receiver_counts_when_the_message_passes() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        waits(os, server, offers(TARGET));
        assert_eq!(os.copy(own(BELL), own(TARGET), Rights::ALL, 0), Ok(()));
        succeeds(os, client, gives(BADGED));
        assert_eq!(message(os, server), sent(0, 1));
        holds(os, TARGET, Kind::Notification);

        waits(os, server, offers(TARGET));
        assert_eq!(os.delete(own(TARGET)), Ok(()));
        succeeds(os, client, gives(BADGED));
        assert_eq!(message(os, server).arrived, 1);
        holds(os, TARGET, Kind::Endpoint);
    });
}

/// Each Thread names slots through its own CapTable, and that one can change or go
/// away while it waits.
#[test]
fn a_table_that_changes_while_its_thread_waits() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        assert_eq!(
            os.retype(own(SMALL), Kind::CapTable, 9, 2, own(SPARE)),
            Ok(())
        );
        for table in [SPARE, SPARE + 1] {
            let copied = os.copy(own(ENDPOINT), inside(table, 2), Rights::ALL, table);
            assert_eq!(copied, Ok(()));
        }
        // The client gets another table, in which slot 2 holds something else.
        assert_eq!(os.attach(CLIENT, 1, SPARE), Ok(()));
        let asks = Request {
            capability: 2,
            ..send(2, 1)
        };
        waits(os, client, asks);
        assert_eq!(os.attach(CLIENT, 1, SPARE + 1), Ok(()));
        succeeds(os, server, offers(TARGET));
        assert_eq!(message(os, server).badge, SPARE);
        assert_eq!(os.cap(at(TARGET)).badge, SPARE + 1);
        assert_eq!(os.delete(own(TARGET)), Ok(()));

        // Its table dies.
        waits(os, client, asks);
        destroy(os, SPARE + 1);
        assert_eq!(os.held(client + SLOT), Held::Empty);
        succeeds(os, server, offers(TARGET));
        let mut expected = sent(SPARE + 1, 1);
        assert_eq!(message(os, server), expected);

        // The receiver's table dies.
        assert_eq!(os.attach(CLIENT, 1, 1), Ok(()));
        assert_eq!(os.attach(SERVER, 1, SPARE), Ok(()));
        let receives = Request {
            first: 2,
            reply: 0,
            ..offers(5)
        };
        waits(os, server, receives);
        assert_eq!(os.delete(of_thread(SERVER, 1)), Ok(()));
        succeeds(os, client, gives(BELL));
        expected.badge = 0;
        assert_eq!(message(os, server), expected);
        let table = object_in(os, SPARE);
        assert_eq!(os.held(table + 5 * SLOT), Held::Empty);
    });
}

/// A dying CapTable still counts for its capabilities, but no Thread can name its
/// slots. So a capability in a table that died while the sender waited is lost.
#[test]
fn a_slot_in_a_dying_table_cannot_be_named() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        assert_eq!(
            os.retype(own(SMALL), Kind::CapTable, 9, 1, own(SPARE)),
            Ok(())
        );
        assert_eq!(os.copy(own(BELL), inside(SPARE, 1), Rights::ALL, 0), Ok(()));
        waits(os, client, gives(SPARE << 32 | 1));
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        assert_eq!(os.dying().len(), 1);
        succeeds(os, server, offers(TARGET));
        assert_eq!(message(os, server), sent(0, 1));
    });
}

/// "A copy of a Page capability starts unmapped", also when it was sent.
#[test]
fn a_page_arrives_unmapped() {
    check_messages(|os| {
        let threads = scene(os);
        make(os, Kind::PageTable, 3, SPARE);
        make(os, Kind::Page, 1, SPARE + 3);
        map_three_tables(os, SPARE, SPACE, ADDRESS);
        assert_eq!(os.map_page(SPARE + 3, SPACE, ADDRESS, READ), Ok(()));
        pass(os, threads, gives(SPARE + 3), offers(TARGET), false);
        assert!(os.cap(at(SPARE + 3)).mapped.is_some());
        assert_eq!(os.cap(at(TARGET)).mapped, None);
        let mapped = os.map_page(TARGET, SPACE, ADDRESS + 0x1000, READ);
        assert_eq!(mapped, Ok(()));
    });
}

/// abi.md: "`r12` becomes 0 so that a server that calls `reply_recv` in a loop does not
/// send a capability by accident."
#[test]
fn a_server_in_a_loop_sends_a_capability_once() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let asks = |target| Request {
            target,
            ..call(ENDPOINT, 1)
        };
        waits(os, client, asks(TARGET));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        let mut answer = Request {
            capability: BELL,
            ..reply_recv(ENDPOINT, REPLIES[0], 2)
        };
        waits(os, server, answer);
        assert_eq!(message(os, client).arrived, 1);
        // While it waits, the register has its old value.
        assert_eq!(message(os, server).capability, BELL);
        for round in 1..3 {
            waits(os, client, asks(TARGET + round));
            // The server goes on with what it finds in this register.
            answer.capability = message(os, server).capability;
            assert_eq!(answer.capability, 0);
            waits(os, server, answer);
            assert_eq!(message(os, client).arrived, 0);
            assert!(os.is_empty(TARGET + round));
        }
    });
}

/// A receiver whose message is about a fault gets no capability, whatever the faulting
/// Thread has in its registers.
#[test]
fn a_fault_carries_no_capability() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        set_handler(os, CLIENT, BADGED);
        for handler_first in [true, false] {
            // The client's registers name a capability from an earlier call.
            waits(os, client, gives(BELL));
            succeeds(os, server, recv(ENDPOINT, 0));
            if handler_first {
                waits(os, server, offers(TARGET));
                faults(os, client, [6, 0, 0, 0]);
            } else {
                faults(os, client, [6, 0, 0, 0]);
                succeeds(os, server, offers(TARGET));
            }
            let got = message(os, server);
            assert_eq!((got.label, got.arrived, got.capability), (0xfa17, 0, 0));
            assert!(os.is_empty(TARGET));
            succeeds(os, server, reply(REPLIES[0], 0));
        }
    });
}

/// A program may offer the slot that it sends from. It is full, so nothing arrives.
#[test]
fn a_slot_cannot_be_both_ends() {
    check_messages(|os| {
        let threads = scene(os);
        let [bell] = objects(os, [BELL]);
        pass(os, threads, gives(BELL), offers(BELL), true);
        assert_eq!(message(os, threads[0]), sent(0, 1));
        assert_eq!(object_in(os, BELL), bell);
    });
}
