//! Faults as messages. See `docs/spec/messages.md`, "Faults", `docs/spec/threads.md`,
//! "Faults", and slot 3 in "attach" of `docs/spec/syscalls.md`.

use abi::Error;
use kcore::cap::Rights;

use super::READ;
use super::scene::{
    BADGED, BELL, CLIENT, ENDPOINT, Message, OTHER, REPLIES, SERVER, SPARE, call, destroy, faults,
    message, objects, recv, reply, reply_recv, run, scene, send, set_handler, state, succeeds,
    sweep_all, waits,
};
use crate::common::model::{Held, Kind, SLOT, State};
use crate::common::{Os, Request, at, check_messages, of_thread, own};

/// A page fault: its number, the address, the error code, and the instruction.
const PAGE_FAULT: [u64; 4] = [14, 0x7000_1234, 6, 0x40_1000];

/// What the handler gets.
fn about(badge: u64, words: [u64; 4]) -> Message {
    Message {
        result: Ok(()),
        badge,
        label: 0xfa17,
        words,
        capability: 0,
        arrived: 0,
    }
}

/// "If the Thread causes a fault, the kernel sends a message there for it, as if the
/// Thread had used `call`", with the parts from the table. Whoever comes first.
#[test]
fn a_fault_arrives_as_a_message() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let [endpoint, object] = objects(os, [ENDPOINT, REPLIES[0]]);
        set_handler(os, CLIENT, BADGED);
        for handler_first in [true, false] {
            if handler_first {
                waits(os, server, recv(ENDPOINT, REPLIES[0]));
                faults(os, client, PAGE_FAULT);
            } else {
                faults(os, client, PAGE_FAULT);
                let faulting = State::Faulting {
                    at: endpoint,
                    badge: 42,
                    words: PAGE_FAULT,
                };
                assert_eq!(state(os, client), faulting);
                assert_eq!(os.waiting_at(endpoint), [client]);
                succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            }
            assert_eq!(message(os, server), about(42, PAGE_FAULT));
            let awaiting = State::AwaitingFaultAnswer { reply: object };
            assert_eq!(state(os, client), awaiting);
            assert_eq!(os.user_of(object), Some(client));
            succeeds(os, server, reply(REPLIES[0], 0));
            assert_eq!(state(os, client), State::Ready);
        }
    });
}

/// "If its label is 0, the Thread continues at that address with the registers it had."
/// Not even the result of a call changes, although the answer has words and a
/// capability.
#[test]
fn an_answer_of_0_lets_the_thread_go_on() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        set_handler(os, CLIENT, BADGED);
        run(os, client);
        let registers = core::array::from_fn(|index| 0x77 + u64::try_from(index).unwrap());
        os.save_registers(registers);
        for both in [false, true] {
            faults(os, client, PAGE_FAULT);
            succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            let answer = Request {
                capability: BELL,
                ..if both {
                    reply_recv(ENDPOINT, REPLIES[0], 99)
                } else {
                    reply(REPLIES[0], 99)
                }
            };
            run(os, server);
            assert_eq!(os.ask(&answer).is_none(), both);
            assert_eq!(state(os, client), State::Ready);
            assert_eq!(os.thread(client).registers, registers);
            if both {
                assert_eq!(os.stop(SERVER), Ok(()));
            }
            run(os, client);
        }
        assert_eq!(os.children(at(BELL)).len(), 1, "nothing was sent");
    });
}

/// "With any other label, it is Stopped." It can be started again later.
#[test]
fn any_other_answer_stops_the_thread() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        set_handler(os, CLIENT, BADGED);
        for label in [1, 0xfa17, u64::MAX, 1 << 32] {
            faults(os, client, PAGE_FAULT);
            let before = os.thread(client).registers;
            succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            let answer = Request {
                label,
                ..reply(REPLIES[0], 0)
            };
            succeeds(os, server, answer);
            assert_eq!(state(os, client), State::Stopped);
            assert_eq!(os.thread(client).registers, before);
            assert_eq!(os.set_registers(CLIENT, 0x1000, 0, 0), Ok(()));
            assert_eq!(os.start(CLIENT), Ok(()));
        }
    });
}

/// "If slot 3 holds no Endpoint with the Write right, the Thread is Stopped, and nobody
/// is told." No call can put one without it there, but the rule holds all the same.
#[test]
fn a_fault_without_a_handler_stops_the_thread() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        waits(os, server, recv(ENDPOINT, REPLIES[0]));
        let weak = Rights {
            write: false,
            ..Rights::ALL
        };
        for rights in [None, Some(READ), Some(weak)] {
            if let Some(rights) = rights {
                let copied = os.copy(own(BADGED), of_thread(CLIENT, 3), rights, 0);
                assert_eq!(copied, Ok(()));
            }
            run(os, client);
            let before = os.thread(client).registers;
            assert!(!os.fault(PAGE_FAULT));
            assert_eq!(state(os, client), State::Stopped);
            assert_eq!(os.current(), None);
            assert_eq!(os.thread(client).registers, before);
            assert!(state(os, server).waits());
            assert_eq!(os.delete(of_thread(CLIENT, 3)), Ok(()));
            assert_eq!(os.start(CLIENT), Ok(()));
        }
    });
}

/// Without the Extra right, a fault is reported all the same: it carries nothing.
#[test]
fn a_handler_needs_only_the_write_right() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let write = Rights {
            write: true,
            ..Rights::NONE
        };
        assert_eq!(os.copy(own(ENDPOINT), own(SPARE), write, 5), Ok(()));
        set_handler(os, CLIENT, SPARE);
        faults(os, client, PAGE_FAULT);
        succeeds(os, server, recv(ENDPOINT, 0));
        assert_eq!(message(os, server), about(5, PAGE_FAULT));
    });
}

/// "The same happens […] if the handler receives without a Reply." The handler has the
/// message, so somebody was told.
#[test]
fn a_handler_without_a_reply_stops_the_thread() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        set_handler(os, CLIENT, BADGED);
        for handler_first in [true, false] {
            if handler_first {
                waits(os, server, recv(ENDPOINT, 0));
                faults(os, client, PAGE_FAULT);
            } else {
                faults(os, client, PAGE_FAULT);
                succeeds(os, server, recv(ENDPOINT, 0));
            }
            assert_eq!(message(os, server), about(42, PAGE_FAULT));
            assert_eq!(state(os, client), State::Stopped);
            assert_eq!(os.start(CLIENT), Ok(()));
        }
    });
}

/// "The same happens if the Endpoint or the Reply dies". No register changes.
#[test]
fn a_fault_nobody_can_answer_stops_the_thread() {
    check_messages(|os| {
        for reply_dies in [false, true] {
            let [server, client, _] = scene(os);
            set_handler(os, CLIENT, BADGED);
            faults(os, client, PAGE_FAULT);
            let before = os.thread(client).registers;
            if reply_dies {
                succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
                destroy(os, REPLIES[0]);
            } else {
                destroy(os, ENDPOINT);
                sweep_all(os);
            }
            assert_eq!(state(os, client), State::Stopped);
            assert_eq!(os.thread(client).registers, before);
            assert_eq!(os.revoke(own(crate::common::ROOMY)), Ok(()));
        }
    });
}

/// The badge is "That of the capability in slot 3. The handler gives each Thread its own."
#[test]
fn each_thread_has_its_own_badge() {
    check_messages(|os| {
        let [server, one, two] = scene(os);
        let copied = os.copy(own(ENDPOINT), own(SPARE), Rights::ALL, 77);
        assert_eq!(copied, Ok(()));
        set_handler(os, CLIENT, BADGED);
        set_handler(os, OTHER, SPARE);
        faults(os, two, [3, 0, 0, 9]);
        faults(os, one, PAGE_FAULT);
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        assert_eq!(message(os, server), about(77, [3, 0, 0, 9]));
        succeeds(os, server, reply_recv(ENDPOINT, REPLIES[0], 0));
        assert_eq!(message(os, server), about(42, PAGE_FAULT));
    });
}

/// "It puts a copy of `source` into slot `index` of the Thread. If that slot held
/// something, it is deleted first." And: "An Endpoint has the Write right:
/// `MissingRight`", which is the last check.
#[test]
fn attach_gives_a_thread_its_handler() {
    check_messages(|os| {
        let [_, client, _] = scene(os);
        let slot = client + 3 * SLOT;
        assert_eq!(os.held(slot), Held::Empty);
        for (source, badge) in [(ENDPOINT, 0), (BADGED, 42), (BADGED, 42), (ENDPOINT, 0)] {
            set_handler(os, CLIENT, source);
            let (copy, original) = (os.cap(slot), os.cap(at(source)));
            assert_eq!(copy, original);
            assert_eq!(copy.badge, badge);
            assert!(os.children(at(source)).contains(&slot));
        }
        assert_eq!(os.copy(own(ENDPOINT), own(SPARE), READ, 0), Ok(()));
        let mut fails = |thread, source| os.attach(thread, 3, source).unwrap_err();
        assert_eq!(fails(SPARE + 1, SPARE), Error::EmptySlot);
        assert_eq!(fails(ENDPOINT, SPARE), Error::WrongKind);
        assert_eq!(fails(CLIENT, SPARE + 1), Error::EmptySlot);
        assert_eq!(fails(CLIENT, BELL), Error::WrongKind);
        assert_eq!(fails(CLIENT, SPARE), Error::MissingRight);
        // A call that fails keeps the old one.
        assert_eq!(os.cap(slot).badge, 0);
        // "so revoking `source` takes it away again."
        assert_eq!(os.revoke(own(ENDPOINT)), Ok(()));
        assert_eq!(os.held(slot), Held::Empty);
        run(os, client);
        assert!(!os.fault(PAGE_FAULT));
    });
}

/// The capability in slot 3 can be the last one for the Endpoint, and it can be replaced
/// while the Thread waits there. Then the Endpoint dies, and the Thread stops.
#[test]
fn a_thread_can_lose_its_handler_while_it_waits() {
    check_messages(|os| {
        let [_, client, _] = scene(os);
        super::make(os, Kind::Endpoint, 1, SPARE);
        set_handler(os, CLIENT, SPARE);
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        let object = os.cap(client + 3 * SLOT).address;
        faults(os, client, PAGE_FAULT);
        assert!(state(os, client).waits());
        set_handler(os, CLIENT, ENDPOINT);
        assert_eq!(os.dying(), [object]);
        assert!(state(os, client).waits());
        sweep_all(os);
        assert_eq!(state(os, client), State::Stopped);
        // The next fault goes to the new one.
        assert_eq!(os.start(CLIENT), Ok(()));
        faults(os, client, PAGE_FAULT);
        let [endpoint] = objects(os, [ENDPOINT]);
        assert_eq!(os.waiting_at(endpoint), [client]);
    });
}

/// "Other programs can send a message with the label `0xfa17` too. A handler must use
/// the badge to tell them apart".
#[test]
fn only_the_badge_shows_a_real_fault() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        set_handler(os, CLIENT, BADGED);
        faults(os, client, PAGE_FAULT);
        let fake = Request {
            label: 0xfa17,
            words: PAGE_FAULT,
            ..call(ENDPOINT, 0)
        };
        waits(os, other, fake);
        for badge in [42, 0] {
            succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
            assert_eq!(message(os, server), about(badge, PAGE_FAULT));
            succeeds(os, server, reply(REPLIES[0], 0));
        }
    });
}

/// "If the kernel finds that a Thread would continue at an address that no program can
/// use, it reports fault number 256." The design: "If the handler answers 0 without
/// changing anything, the fault comes back at once. The two take turns like other
/// Threads that wake each other."
#[test]
fn a_fault_that_comes_back_does_not_stop_the_others() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        set_handler(os, CLIENT, BADGED);
        let end = 0x7fff_ffff_f000;
        let words = [256, end, 0, end];
        waits(os, server, recv(ENDPOINT, REPLIES[0]));
        faults(os, client, words);
        let mut entries = 0;
        while os.schedule() != Some(other) {
            entries += 1;
            assert!(entries < 5000, "the third Thread never runs");
            let current = os.current().unwrap();
            // Every entry takes some time, however little.
            os.charge(10);
            if current == server {
                assert_eq!(message(os, server).words, words);
                assert_eq!(os.ask(&reply_recv(ENDPOINT, REPLIES[0], 0)), None);
            } else {
                assert!(os.fault(words));
            }
        }
        assert!(entries > 2);
    });
}

/// threads.md: "All other Threads keep running."
#[test]
fn a_fault_changes_no_other_thread() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        set_handler(os, CLIENT, BADGED);
        waits(os, other, send(BADGED, 1));
        run(os, client);
        let before = [server, other].map(|thread| os.thread(thread));
        faults(os, client, PAGE_FAULT);
        assert_eq!([server, other].map(|thread| os.thread(thread)), before);
        assert_eq!(os.schedule(), Some(server));
    });
}

/// Without a current Thread, there is no fault to report.
#[test]
fn nobody_faults_without_a_current_thread() {
    check_messages(|os: &mut Os| {
        scene(os);
        set_handler(os, CLIENT, BADGED);
        assert_eq!(os.current(), None);
        assert!(!os.fault(PAGE_FAULT));
    });
}
