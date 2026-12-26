//! `check_all` must report the rules 14, 15, 17 and 18, and what is new in rule 16,
//! when they are broken for a Thread that waits. As in `breaking`, these tests write
//! into the RAM of the core, behind its back, and undo it again.
//!
//! Some changes leave a state that is possible too, and no check can see them: a
//! `Sending` Thread that becomes `Calling`, one that awaits the answer to a call and
//! then to a fault, or a ring that starts at another of its Threads.

use super::breaking::{breaks, is_fine};
use super::scene::{
    BADGED, BELL, CLIENT, ENDPOINT, REPLIES, SPARE, call, faults, objects, recv, scene, send,
    set_handler, succeeds, wait, waits,
};
use super::threads::started;
use super::{make, object_in};
use crate::common::kernel::offset;
use crate::common::model::{Kind, SLOT, State};
use crate::common::{Os, Request, at, of_thread, on_core, own};

/// A Thread in each state in which it waits, and one that is Ready:
///
/// | Where | Who waits |
/// |---|---|
/// | The Endpoint in slot 20 | One in `send`, one in `call`, one after a fault |
/// | The Endpoint in slot 30 | One in `recv` with the Reply in slot 31, one without |
/// | The Notification in slot 24 | Two in `wait` |
/// | The Replies in the slots 22 and 23 | One after `call`, one after a fault. Both are callers of the Endpoint in slot 20 |
struct Waiting {
    sends: u64,
    calls: u64,
    faulted: u64,
    receives: [u64; 2],
    signals: [u64; 2],
    answers: [u64; 2],
    ready: u64,
    endpoints: [u64; 2],
    bell: u64,
    /// Those of the receiver, the caller and the Thread after a fault.
    replies: [u64; 3],
    unused_reply: u64,
}

impl Waiting {
    /// Every Thread that waits.
    fn threads(&self) -> [u64; 9] {
        let ([a, b], [c, d], [e, f]) = (self.receives, self.signals, self.answers);
        [self.sends, self.calls, self.faulted, a, b, c, d, e, f]
    }
}

fn everybody_waits(os: &mut Os) -> Waiting {
    let [ready, asks, fails] = scene(os);
    make(os, Kind::Endpoint, 1, SPARE);
    make(os, Kind::Reply, 2, SPARE + 1);
    // Two are answered later, so somebody has to receive from them first.
    waits(os, asks, call(BADGED, 1));
    succeeds(os, ready, recv(ENDPOINT, REPLIES[0]));
    set_handler(os, 12, BADGED);
    faults(os, fails, [14, 5, 6, 7]);
    succeeds(os, ready, recv(ENDPOINT, REPLIES[1]));

    let others = [13, 14, 15, 16, 17, 18, 19].map(|slot| started(os, slot, 5));
    let [sends, calls, faulted, first, second, one, two] = others;
    waits(os, sends, send(BADGED, 1));
    waits(os, calls, call(BADGED, 1));
    set_handler(os, 15, BADGED);
    faults(os, faulted, [14, 5, 6, 7]);
    waits(os, first, recv(SPARE, SPARE + 1));
    waits(os, second, recv(SPARE, 0));
    waits(os, one, wait(BELL));
    waits(os, two, wait(BELL));
    let [endpoint, other, bell] = objects(os, [ENDPOINT, SPARE, BELL]);
    let [with_receiver, with_caller, with_fault, unused_reply] =
        objects(os, [SPARE + 1, REPLIES[0], REPLIES[1], SPARE + 2]);
    Waiting {
        sends,
        calls,
        faulted,
        receives: [first, second],
        signals: [one, two],
        answers: [asks, fails],
        ready,
        endpoints: [endpoint, other],
        bell,
        replies: [with_receiver, with_caller, with_fault],
        unused_reply,
    }
}

/// Tries several values for a word. Skips the one it has.
#[track_caller]
fn wrong(os: &Os, word: u64, values: &[u64], rules: &[u8]) {
    let now = os.ram().unwrap().read(word);
    for value in values.iter().filter(|value| **value != now) {
        breaks(os, word, *value, rules);
    }
}

/// The states and their numbers, as the design lists them.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn each_state_has_the_number_of_the_design() {
    on_core(|os| {
        let all = everybody_waits(os);
        let ram = os.ram().unwrap();
        let numbers = all.threads().map(|thread| ram.read(thread + offset::STATE));
        assert_eq!(numbers, [3, 4, 5, 6, 6, 9, 9, 7, 8]);
        assert_eq!(os.thread(all.answers[0]).state.name(), "AwaitingAnswer");
        assert_eq!(os.check_all(), Ok(()));
    });
}

/// "A waiting Thread is where its state says." Every number that means something else.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_state_breaks_a_rule() {
    on_core(|os| {
        let all = everybody_waits(os);
        let ram = os.ram().unwrap();
        for thread in all.threads() {
            let now = ram.read(thread + offset::STATE);
            for other in (0..=10).chain([u64::MAX]) {
                // With the same fields, these cannot be told apart.
                let is_possible = matches!((now, other), (3 | 4, 3..=5) | (7 | 8, 7 | 8));
                if other != now && !is_possible {
                    breaks(os, thread + offset::STATE, other, &[16, 17, 18]);
                }
            }
        }
        // And one that does not wait.
        for other in 3..=9 {
            breaks(os, all.ready + offset::STATE, other, &[16, 17, 18]);
        }
    });
}

/// "The Thread names that object, which is live or dying. No other Thread names one".
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_object_breaks_rule_17() {
    on_core(|os| {
        let all = everybody_waits(os);
        make(os, Kind::Endpoint, 1, 40);
        let gone = object_in(os, 40);
        assert_eq!(os.delete(own(40)), Ok(()));
        let [one, two] = all.endpoints;
        let objects = [one, two, all.bell, all.replies[0], all.ready, gone];
        let objects = objects.map(|object| object + 1);
        for thread in all.threads() {
            wrong(os, thread + offset::AT, &[0], &[17]);
            wrong(os, thread + offset::AT, &objects, &[17]);
        }
        wrong(os, all.ready + offset::AT, &objects, &[17]);
    });
}

/// "in the queue of one Endpoint, […] exactly once", and "The links of a queue agree in
/// both directions." The queues are rings, so a link of 0 is wrong too.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_link_in_a_ring_breaks_rule_17() {
    on_core(|os| {
        let all = everybody_waits(os);
        let stopped = started(os, 41, 5);
        assert_eq!(os.stop(41), Ok(()));
        for thread in all.threads() {
            // The senders and the callers of one Endpoint are in two rings.
            let stranger = if all.answers.contains(&thread) {
                all.sends
            } else {
                all.answers[0]
            };
            let strangers = [all.ready + 1, stranger + 1, 0];
            for link in [offset::NEXT, offset::PREVIOUS] {
                wrong(os, thread + link, &strangers, &[16, 17]);
                // Itself, which is right only if nobody else is in the ring.
                wrong(os, thread + link, &[thread + 1], &[16, 17]);
                // Somebody in another ring.
                let other = if all.signals.contains(&thread) {
                    all.sends
                } else {
                    all.signals[0]
                };
                wrong(os, thread + link, &[other + 1], &[16, 17]);
            }
        }
        // "A Thread in no queue and in no list of callers has no links."
        for link in [offset::NEXT, offset::PREVIOUS] {
            wrong(os, stopped + link, &[stopped + 1, all.sends + 1], &[16]);
        }
    });
}

/// The first Thread of a ring is in the Endpoint or Notification.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_first_thread_breaks_rule_17() {
    on_core(|os| {
        let all = everybody_waits(os);
        make(os, Kind::Endpoint, 1, 40);
        make(os, Kind::Notification, 1, 41);
        let [one, two] = all.endpoints;
        let first = |object| object + offset::FIRST;
        let [answers, ready, signals] = [all.answers[0], all.ready, all.signals[0]];
        for object in [one, two] {
            wrong(
                os,
                first(object),
                &[0, answers + 1, ready + 1, signals + 1],
                &[17],
            );
        }
        wrong(os, first(one), &[all.receives[0] + 1], &[17]);
        wrong(os, first(two), &[all.sends + 1], &[17]);
        wrong(os, first(all.bell), &[0, all.sends + 1, ready + 1], &[17]);
        // Objects where nobody waits.
        for slot in [40, 41] {
            let object = object_in(os, slot);
            for thread in [ready, answers, all.sends, all.receives[0], signals] {
                wrong(os, first(object), &[thread + 1], &[17]);
            }
        }
        // A ring has no beginning of its own, so this is only another order.
        is_fine(os, first(one), all.calls + 1);
    });
}

/// "One that waits for an answer is in the list of callers of one Endpoint, exactly once:
/// the one through which its message came." The first caller is in the last word of the
/// Endpoint.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_first_caller_breaks_rule_17() {
    on_core(|os| {
        let all = everybody_waits(os);
        make(os, Kind::Endpoint, 1, 40);
        let quiet = object_in(os, 40);
        let [one, two] = all.endpoints;
        let [answers, other] = all.answers;
        let first = |object| object + offset::CALLERS;
        assert_eq!(os.callers_of(one), all.answers);
        let strangers = [all.ready, all.sends, all.receives[0], all.signals[0]];
        let strangers = strangers.map(|thread| thread + 1);
        wrong(os, first(one), &[0, 1, u64::MAX, answers + 65], &[17]);
        for object in [one, two, quiet] {
            wrong(os, first(object), &strangers, &[17]);
        }
        for object in [two, quiet] {
            wrong(os, first(object), &[answers + 1, other + 1], &[17]);
        }
        // Only another order.
        is_fine(os, first(one), other + 1);
    });
}

/// "In a dying Endpoint, the callers are at the end of the queue instead, behind all
/// others."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_caller_before_a_sender_at_a_dying_endpoint_breaks_rule_17() {
    on_core(|os| {
        let all = everybody_waits(os);
        for slot in [12, 15] {
            assert_eq!(os.delete(of_thread(slot, 3)), Ok(()));
        }
        super::scene::destroy(os, ENDPOINT);
        let [endpoint, _] = all.endpoints;
        let queue = [all.sends, all.calls, all.faulted];
        let expected = [&queue[..], &all.answers].concat();
        assert_eq!(os.dying(), [endpoint]);
        assert_eq!(os.waiting_at(endpoint), expected);
        let others = expected[1..].iter().map(|thread| thread + 1);
        let others: Vec<u64> = others.collect();
        wrong(os, endpoint + offset::FIRST, &others, &[17]);
        for thread in all.answers {
            wrong(os, thread + offset::AT, &[0, all.bell + 1], &[17]);
            wrong(os, thread + offset::NEXT, &[0, thread + 1], &[16, 17]);
        }
        // Without the others, either caller can be the first one.
        let _ = os.sweep(3);
        assert_eq!(os.waiting_at(endpoint), all.answers);
        is_fine(os, endpoint + offset::FIRST, all.answers[1] + 1);
    });
}

/// "The queue of an Endpoint holds only senders or only receivers". A receiver joins the
/// senders, with all links right.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_mixed_queue_breaks_rule_17() {
    on_core(|os| {
        let [receiver, sender, _] = scene(os);
        make(os, Kind::Endpoint, 1, SPARE);
        waits(os, sender, send(ENDPOINT, 1));
        waits(os, receiver, recv(SPARE, 0));
        let [endpoint, other] = objects(os, [ENDPOINT, SPARE]);
        let ram = os.ram().unwrap();
        let changes = [
            (sender + offset::NEXT, receiver + 1),
            (sender + offset::PREVIOUS, receiver + 1),
            (receiver + offset::NEXT, sender + 1),
            (receiver + offset::PREVIOUS, sender + 1),
            (receiver + offset::AT, endpoint + 1),
            (other + offset::FIRST, 0),
        ];
        for (word, value) in changes {
            ram.write(word, value);
        }
        let found = os.check_all().unwrap_err();
        assert!(found.starts_with("check_all: rule 17 is broken"), "{found}");
        // Two senders can share an Endpoint, so nothing else was wrong.
        ram.write(receiver + offset::STATE, 3);
        assert_eq!(os.check_all(), Ok(()));
    });
}

/// "While a Thread waits at a live Notification, none of its bits is set." Without one,
/// any bits are fine.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn bits_and_a_waiting_thread_break_rule_17() {
    on_core(|os| {
        let all = everybody_waits(os);
        make(os, Kind::Notification, 1, 40);
        let quiet = object_in(os, 40);
        for bits in [1, 1 << 63, u64::MAX] {
            breaks(os, all.bell + offset::BITS, bits, &[17]);
            is_fine(os, quiet + offset::BITS, bits);
        }
    });
}

/// The design: "Every other field in this table must be 0, and `check_all` tests that as
/// a part of rule 17."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_field_that_the_state_does_not_use_breaks_rule_17() {
    on_core(|os| {
        let all = everybody_waits(os);
        make(os, Kind::Notification, 1, 40);
        let quiet = object_in(os, 40);
        let everybody = all.threads().into_iter().chain([all.ready]);
        for thread in everybody {
            let sender = [all.sends, all.calls, all.faulted].contains(&thread);
            if sender {
                // Any badge is possible.
                is_fine(os, thread + offset::BADGE, 0);
            } else {
                breaks(os, thread + offset::BADGE, 42, &[17]);
            }
            for word in (offset::WORDS..offset::NOTIFICATION).step_by(8) {
                if thread == all.faulted {
                    is_fine(os, thread + word, 1);
                } else {
                    breaks(os, thread + word, 1, &[17]);
                }
            }
            let uses_reply = all.answers.contains(&thread) || all.receives.contains(&thread);
            if !uses_reply {
                let reply = all.unused_reply + 1;
                breaks(os, thread + offset::REPLY, reply, &[17, 18]);
            }
            // Only a receiver can name one, and this one does not name it back.
            let names = thread + offset::NOTIFICATION;
            breaks(os, names, quiet + 1, &[17, 18]);
            breaks(os, names, all.bell + 1, &[17, 18]);
        }
    });
}

/// "The same goes for a Notification and its receiver: […] The Thread names the
/// Notification, and waits to receive. The other way round, a Thread that names a
/// Notification in this way is named by it."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_notification_and_a_receiver_that_disagree_break_a_rule() {
    on_core(|os| {
        let [_, server, other] = scene(os);
        make(os, Kind::Endpoint, 1, SPARE);
        make(os, Kind::Notification, 1, 40);
        let get = Request {
            notification: BELL,
            ..recv(ENDPOINT, REPLIES[0])
        };
        waits(os, server, get);
        waits(os, other, recv(ENDPOINT, 0));
        let [bell, quiet, endpoint] = objects(os, [BELL, 40, ENDPOINT]);
        let ram = os.ram().unwrap();
        assert_eq!(ram.read(bell + offset::FIRST), server + 1);
        assert_eq!(ram.read(server + offset::NOTIFICATION), bell + 1);
        // Nobody, somebody else, and no Thread at all.
        for value in [0, other + 1, bell + 1, u64::MAX] {
            breaks(os, bell + offset::FIRST, value, &[17, 18]);
        }
        for value in [0, quiet + 1, endpoint + 1, 5, u64::MAX] {
            breaks(os, server + offset::NOTIFICATION, value, &[17, 18]);
        }
        breaks(os, other + offset::NOTIFICATION, bell + 1, &[18]);
        breaks(os, quiet + offset::FIRST, server + 1, &[18]);
        breaks(os, bell + offset::BITS, 1, &[17]);
        for state in (0..=9).filter(|state| *state != 6) {
            breaks(os, server + offset::STATE, state, &[16, 17, 18]);
        }
        // The other receiver can have one too, if both agree.
        ram.write(quiet + offset::FIRST, other + 1);
        ram.write(other + offset::NOTIFICATION, quiet + 1);
        assert_eq!(os.check_all(), Ok(()));
    });
}

/// "A Reply names at most one Thread, and that Thread names the Reply […]. The other way
/// round, a Thread that names a Reply is named by it, and that Reply is live. Every
/// Thread that waits for an answer names one."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_reply_and_a_thread_that_disagree_break_rule_18() {
    on_core(|os| {
        let all = everybody_waits(os);
        make(os, Kind::Reply, 1, 40);
        let gone = object_in(os, 40);
        assert_eq!(os.delete(own(40)), Ok(()));
        let users = [all.receives[0], all.answers[0], all.answers[1]];
        for (reply, user) in all.replies.into_iter().zip(users) {
            // Nobody, a Thread that names another Reply or none, and the receiver that
            // has passed none.
            let threads = [0, all.ready + 1, all.sends + 1, all.receives[1] + 1];
            wrong(os, reply + offset::FIRST, &threads, &[18]);
            for other in users.into_iter().filter(|other| *other != user) {
                wrong(os, reply + offset::FIRST, &[other + 1], &[18]);
            }
            // None, others, one that does not exist any more, and what is no Reply.
            let mut names = all.replies.map(|other| other + 1).to_vec();
            names.extend([0, all.unused_reply + 1, gone + 1, all.bell + 1]);
            wrong(os, user + offset::REPLY, &names, &[18]);
        }
        for thread in all.threads() {
            breaks(os, all.unused_reply + offset::FIRST, thread + 1, &[18]);
        }
        // The receiver without a Reply can get one, if both agree.
        let ram = os.ram().unwrap();
        let receiver = all.receives[1];
        ram.write(all.unused_reply + offset::FIRST, receiver + 1);
        ram.write(receiver + offset::REPLY, all.unused_reply + 1);
        assert_eq!(os.check_all(), Ok(()));
    });
}

/// Rule 15: "So is […] every live Endpoint, Notification and Reply apart from the fields
/// that rules 17, 18 and 29 describe." Rule 29 describes the last word of a Reply.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_small_object_that_is_not_zero_breaks_rule_15() {
    on_core(|os| {
        let all = everybody_waits(os);
        make(os, Kind::Endpoint, 1, 40);
        make(os, Kind::Notification, 1, 41);
        let [quiet, bell] = objects(os, [40, 41]);
        let [endpoint, receivers] = all.endpoints;
        for object in [endpoint, receivers, all.bell, quiet, bell]
            .into_iter()
            .chain(all.replies)
            .chain([all.unused_reply])
        {
            for byte in (0..offset::FIRST).step_by(8) {
                breaks(os, object + byte, 1, &[15]);
            }
        }
        for object in all.replies.into_iter().chain([all.unused_reply]) {
            breaks(os, object + offset::BITS, 1, &[29]);
        }
    });
}

/// Rule 14: "The kernel's list of dying objects holds exactly the containers, and the
/// Endpoints and Notifications where a Thread waits, that no capability names". The words
/// at 40 and 56 of a header are its links in the list.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_dying_endpoint_outside_the_list_breaks_rule_14() {
    const OLDER: u64 = 40;
    const NEWER: u64 = 56;
    on_core(|os| {
        let [one, two, three] = scene(os);
        make(os, Kind::Endpoint, 1, SPARE);
        waits(os, one, send(ENDPOINT, 1));
        waits(os, two, recv(SPARE, 0));
        waits(os, three, wait(BELL));
        let [endpoint, other, bell, reply] = objects(os, [ENDPOINT, SPARE, BELL, REPLIES[0]]);
        assert_eq!(os.delete(own(BADGED)), Ok(()));
        assert_eq!(os.delete(own(super::scene::BADGED_BELL)), Ok(()));
        for slot in [ENDPOINT, SPARE, BELL] {
            assert_eq!(os.delete(own(slot)), Ok(()));
        }
        let mut dying = vec![endpoint, other, bell];
        dying.sort_unstable();
        assert_eq!(os.dying(), dying);
        for object in dying.iter().copied() {
            let others = dying.iter().copied().filter(|other| *other != object);
            let mut values: Vec<u64> = others.map(|other| other + 1).collect();
            // None, itself, and something that is not dying.
            values.extend([0, object + 1, reply + 1]);
            for link in [OLDER, NEWER] {
                wrong(os, object + link, &values, &[14]);
            }
        }
    });
}

/// The rules 17 and 18 hold for dying objects too: "which is live or dying".
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_queue_of_a_dying_object_breaks_rule_17() {
    on_core(|os| {
        let [one, two, three] = scene(os);
        waits(os, one, send(ENDPOINT, 1));
        waits(os, two, send(ENDPOINT, 1));
        waits(os, three, wait(BELL));
        let [endpoint, bell] = objects(os, [ENDPOINT, BELL]);
        for slot in [ENDPOINT, BELL] {
            super::scene::destroy(os, slot);
        }
        assert_eq!(os.dying().len(), 2);
        let first = |object| object + offset::FIRST;
        wrong(os, first(endpoint), &[0, three + 1], &[17]);
        wrong(os, first(bell), &[0, one + 1], &[17]);
        for thread in [one, two] {
            wrong(os, thread + offset::AT, &[0, bell + 1], &[17]);
            wrong(os, thread + offset::NEXT, &[0, three + 1], &[16, 17]);
            wrong(os, thread + offset::PREVIOUS, &[0, three + 1], &[16, 17]);
        }
        wrong(os, three + offset::AT, &[0, endpoint + 1], &[17]);
    });
}

/// "A dying Thread is Stopped", so it waits for nothing.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_dying_thread_that_waits_breaks_a_rule() {
    on_core(|os| {
        let [_, client, _] = scene(os);
        let [endpoint, reply, bell] = objects(os, [ENDPOINT, REPLIES[0], BELL]);
        waits(os, client, send(ENDPOINT, 1));
        assert_eq!(os.delete(own(CLIENT)), Ok(()));
        assert_eq!(os.dying(), [client]);
        for state in 3..=9 {
            breaks(os, client + offset::STATE, state, &[16, 17, 18]);
        }
        breaks(os, client + offset::AT, endpoint + 1, &[16, 17]);
        breaks(os, client + offset::REPLY, reply + 1, &[16, 17, 18]);
        for object in [endpoint, bell] {
            breaks(os, object + offset::FIRST, client + 1, &[16, 17]);
        }
        breaks(os, reply + offset::FIRST, client + 1, &[18]);
    });
}

/// Rule 12 for the copy in slot 3 of a Thread: "A copy never gains power." It is like any
/// other copy, so its badge must be the one of its parent.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_badge_in_slot_3_breaks_rule_12() {
    on_core(|os| {
        let [_, client, _] = scene(os);
        set_handler(os, CLIENT, BADGED);
        let slot = client + 3 * SLOT;
        assert_eq!(os.cap(slot).badge, os.cap(at(BADGED)).badge);
        let ram = os.ram().unwrap();
        let words = (0..SLOT).step_by(8).map(|byte| slot + byte);
        let badge = { words }.find(|word| ram.read(*word) == 42).unwrap();
        breaks(os, badge, 43, &[12]);
        breaks(os, badge, 0, &[12]);
        assert_eq!(os.thread(client).state, State::Ready);
    });
}
