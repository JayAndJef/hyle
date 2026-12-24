//! Endpoints and Notifications that die while Threads wait there. See
//! `docs/spec/objects.md`, "When an object dies" and "Who empties a dying object", and
//! `docs/design/messages.md`, "Dying with a queue".

use abi::Error;
use kcore::ops::Progress;

use super::scene::{
    CLIENT, SPARE, call, destroy, faults, message, objects, recv, result, run, send, sent,
    set_handler, state, succeeds, sweep_in_steps, wait, waits,
};
use super::threads::started;
use super::{make, thread};
use crate::common::model::{Held, Kind, State};
use crate::common::{
    LARGE, Os, PLENTY, ROOMY, Request, SMALL, SMALL_START, at, check_messages, inside, own, retype,
    revoke, some,
};

/// The slot of the object that dies. It is the only child of the small Untyped.
const OBJECT: u64 = 20;

/// The slot of the first Thread.
const FIRST: u64 = 10;

/// Makes an Endpoint or Notification and lets `count` Threads wait there.
fn waiting(os: &mut Os, kind: Kind, count: u64) -> Vec<u64> {
    let made = os.retype(own(SMALL), kind, 0, 1, own(OBJECT));
    assert_eq!(made, Ok(()));
    let slots = FIRST..FIRST + count;
    slots
        .map(|slot| {
            let object = started(os, slot, 5);
            let asks = if kind == Kind::Endpoint {
                send(OBJECT, slot)
            } else {
                wait(OBJECT)
            };
            waits(os, object, asks);
            object
        })
        .collect()
}

/// Returns how many of the Threads have got `Cancelled` and are Ready, and checks that
/// those are the first ones.
#[track_caller]
fn cancelled(os: &Os, threads: &[u64]) -> usize {
    let is_over = |thread: &&u64| state(os, **thread) == State::Ready;
    let count = threads.iter().take_while(is_over).count();
    for thread in &threads[..count] {
        assert_eq!(result(os, *thread), Err(Error::Cancelled));
    }
    for thread in &threads[count..] {
        assert!(state(os, *thread).waits());
        assert_eq!(result(os, *thread), Ok(()));
    }
    count
}

const KINDS: [Kind; 2] = [Kind::Endpoint, Kind::Notification];

/// "Endpoint, Notification: finished at once if no Thread waits there."
#[test]
fn an_object_without_waiting_threads_is_finished_at_once() {
    check_messages(|os| {
        for kind in KINDS {
            waiting(os, kind, 0);
            assert_eq!(os.delete(own(OBJECT)), Ok(()));
            assert_eq!(os.dying(), []);
            assert_eq!(os.children(at(SMALL)), []);
        }
    });
}

/// "Otherwise it is dying […]. The kernel ends the wait of its Threads one at a time,
/// and then finishes it." The design: "If the queue is empty after that, the same step
/// finishes the object." `delete` itself wakes nobody.
#[test]
fn each_step_ends_one_wait() {
    check_messages(|os| {
        for kind in KINDS {
            for count in some([1, 2, 5]) {
                let threads = waiting(os, kind, count);
                let length = threads.len();
                assert_eq!(os.delete(own(OBJECT)), Ok(()));
                assert_eq!(os.dying(), [SMALL_START]);
                assert_eq!(cancelled(os, &threads), 0);
                for done in 1..=length {
                    let _ = os.sweep(1);
                    assert_eq!(cancelled(os, &threads), done);
                    if done < length {
                        assert_eq!(os.dying(), [SMALL_START]);
                        assert_eq!(os.waiting_at(SMALL_START), threads[done..]);
                    }
                }
                assert_eq!(os.dying(), []);
                assert_eq!(os.sweep(1), Progress::Done);
                assert_eq!(os.revoke(own(ROOMY)), Ok(()));
            }
        }
    });
}

/// The three things that empty a dying object, each with every small budget. Their
/// steps differ, and the end is the same.
#[test]
fn a_dying_object_is_emptied_with_any_budget() {
    check_messages(|os| {
        let calls = [
            None,
            Some(revoke(own(SMALL))),
            Some(retype(own(SMALL), Kind::Page, 0, 2, own(30))),
        ];
        for kind in KINDS {
            for (call, steps) in some(
                calls
                    .iter()
                    .flat_map(|call| [1, 2, 3, 4, PLENTY].map(move |steps| (call, steps))),
            ) {
                let threads = waiting(os, kind, 4);
                assert_eq!(os.delete(own(OBJECT)), Ok(()));
                match call {
                    None => sweep_in_steps(os, steps),
                    Some(call) => assert_eq!(os.finish(call, steps), Ok(())),
                }
                assert_eq!(os.dying(), []);
                assert_eq!(cancelled(os, &threads), 4);
                // In the order in which they came, each at the front.
                let mut queue = os.queue(5);
                queue.reverse();
                assert_eq!(queue, threads);
                for untyped in [SMALL, ROOMY] {
                    assert_eq!(os.revoke(own(untyped)), Ok(()));
                }
            }
        }
    });
}

/// "A dying object takes the place of its last capability in the derivation tree. It
/// therefore still counts as a child of the Untyped it was made from, and that Untyped
/// cannot be reset."
#[test]
fn a_dying_endpoint_keeps_its_place_and_its_ram() {
    check_messages(|os| {
        for slot in [30, 31] {
            assert_eq!(os.retype(own(SMALL), Kind::Reply, 0, 1, own(slot)), Ok(()));
            if slot == 30 {
                waiting(os, Kind::Endpoint, 1);
            }
        }
        assert_eq!(os.delete(own(OBJECT)), Ok(()));
        let header = SMALL_START + 64;
        assert_eq!(os.children(at(SMALL)), [at(30), header, at(31)]);
        let held = Held::Dying {
            kind: Kind::Endpoint,
            bits: 6,
        };
        let tree = os.tree();
        assert!(
            tree.iter()
                .any(|(_, slot, here)| (*slot, *here) == (header, held))
        );
        for slot in [30, 31] {
            assert_eq!(os.delete(own(slot)), Ok(()));
        }
        // One Page fits without its RAM, and nobody is woken for that.
        assert_eq!(os.retype(own(SMALL), Kind::Page, 0, 1, own(32)), Ok(()));
        assert_eq!(os.dying(), [header]);
    });
}

/// "No other Thread can reach it any more", but the waiting ones can leave by
/// themselves. The design: "If all Threads have left on their own, the next step only
/// finishes it."
#[test]
fn threads_can_leave_a_dying_object() {
    check_messages(|os| {
        for kind in KINDS {
            for kills in some([false, true]) {
                let threads = waiting(os, kind, 3);
                assert_eq!(os.delete(own(OBJECT)), Ok(()));
                // The middle, the first, and the last one.
                for (slot, rest) in [
                    (FIRST + 1, vec![threads[0], threads[2]]),
                    (FIRST, vec![threads[2]]),
                    (FIRST + 2, vec![]),
                ] {
                    if kills {
                        assert_eq!(os.delete(own(slot)), Ok(()));
                    } else {
                        assert_eq!(os.stop(slot), Ok(()));
                    }
                    assert_eq!(os.waiting_at(SMALL_START), rest);
                    assert!(os.dying().contains(&SMALL_START));
                }
                let _ = os.sweep(1);
                assert!(!os.dying().contains(&SMALL_START));
                assert_eq!(os.revoke(own(ROOMY)), Ok(()));
            }
        }
    });
}

/// "It takes turns: each dying object gets one step, and then the next one. So a large
/// CapTable does not hold up the Threads that wait at an Endpoint."
#[test]
fn waiting_threads_do_not_wait_for_a_large_table() {
    check_messages(|os| {
        let made = os.retype(own(LARGE), Kind::CapTable, 14, 1, own(30));
        assert_eq!(made, Ok(()));
        for kind in KINDS {
            let threads = waiting(os, kind, 2);
            if kind == Kind::Endpoint {
                assert_eq!(os.delete(own(30)), Ok(()));
                // The kernel has begun with it.
                let _ = os.sweep(5);
            }
            let table = os.oldest_dying().unwrap();
            assert_eq!(os.delete(own(OBJECT)), Ok(()));
            assert_eq!(os.oldest_dying(), Some(table));
            // One step for the table before each of the two waits.
            let _ = os.sweep(4);
            assert_eq!(cancelled(os, &threads), 2);
            assert_eq!(os.dying(), [table]);
            assert_eq!(os.oldest_dying(), Some(table));
            assert_eq!(os.revoke(own(ROOMY)), Ok(()));
        }
        assert_eq!(os.sweep(PLENTY), Progress::Done);
    });
}

/// messages.md: "the waiting Threads can get their error later than the object dies". If
/// its last capability is in a dying CapTable, the kernel must first come to it.
#[test]
fn an_endpoint_in_a_dying_table_dies_later() {
    check_messages(|os| {
        let threads = waiting(os, Kind::Endpoint, 2);
        assert_eq!(os.retype(own(LARGE), Kind::CapTable, 9, 1, own(30)), Ok(()));
        assert_eq!(os.move_cap(own(OBJECT), inside(30, 3)), Ok(()));
        assert_eq!(os.delete(own(30)), Ok(()));
        let table = os.dying()[0];
        let _ = os.sweep(2);
        assert_eq!(os.dying(), [table]);
        let _ = os.sweep(1);
        // Now it is dying too, and takes turns with the rest of the table.
        assert_eq!(os.oldest_dying(), Some(SMALL_START));
        assert_eq!(cancelled(os, &threads), 0);
        let _ = os.sweep(3);
        assert_eq!(cancelled(os, &threads), 2);
        assert_eq!(os.dying(), [table]);
    });
}

/// A program that lets its own Endpoints die all the time cannot keep others from
/// being emptied.
#[test]
fn nobody_can_postpone_the_cleaning_up_of_others() {
    check_messages(|os| {
        let victims = waiting(os, Kind::Endpoint, 1);
        assert_eq!(os.delete(own(OBJECT)), Ok(()));
        for slot in 0..3 {
            // Each of these tables is dying, too, and joins after the Endpoint.
            let made = os.retype(own(LARGE), Kind::CapTable, 9, 1, own(30 + slot));
            assert_eq!(made, Ok(()));
            assert_eq!(os.delete(own(30 + slot)), Ok(()));
        }
        let _ = os.sweep(1);
        assert_eq!(cancelled(os, &victims), 1);
    });
}

/// Several dying objects at once. Which Endpoint comes first is left open, but each
/// ends all its waits.
#[test]
fn several_objects_can_die_at_once() {
    check_messages(|os| {
        make(os, Kind::Endpoint, 2, 30);
        make(os, Kind::Notification, 2, 32);
        let threads: Vec<u64> = (0..8).map(|n| started(os, FIRST + n, 5)).collect();
        for (number, thread) in (0..).zip(&threads) {
            let slot = 30 + number % 4;
            let asks = match slot {
                30 => send(slot, 0),
                31 => recv(slot, 0),
                _ => wait(slot),
            };
            waits(os, *thread, asks);
        }
        for slot in 30..34 {
            assert_eq!(os.delete(own(slot)), Ok(()));
        }
        assert_eq!(os.dying().len(), 4);
        let mut runs = 0;
        while os.sweep(1) == Progress::Unfinished {
            runs += 1;
            assert!(runs <= 8, "8 waits take 8 steps");
        }
        assert_eq!(cancelled(os, &threads), 8);
    });
}

/// A dying Endpoint with every kind of sender. "After a call `make_ready`, after a
/// fault Stopped".
#[test]
fn a_dying_endpoint_ends_each_wait_in_its_way() {
    check_messages(|os| {
        waiting(os, Kind::Endpoint, 0);
        let [sends, calls, fails] = [10, CLIENT, 12].map(|slot| started(os, slot, 5));
        set_handler(os, 12, OBJECT);
        waits(os, sends, send(OBJECT, 1));
        faults(os, fails, [14, 1, 2, 3]);
        waits(os, calls, call(OBJECT, 1));
        let before = os.thread(fails).registers;
        destroy(os, OBJECT);
        let _ = os.sweep(1);
        assert_eq!(result(os, sends), Err(Error::Cancelled));
        assert!(state(os, fails).waits() && state(os, calls).waits());
        let _ = os.sweep(1);
        assert_eq!(state(os, fails), State::Stopped);
        assert_eq!(os.thread(fails).registers, before);
        let _ = os.sweep(1);
        assert_eq!(result(os, calls), Err(Error::Cancelled));
        assert_eq!(os.queue(5), [calls, sends]);
    });
}

/// Receivers at a dying Endpoint let go of their Replies, which can then be used again.
#[test]
fn a_dying_endpoint_frees_the_replies_of_its_receivers() {
    check_messages(|os| {
        waiting(os, Kind::Endpoint, 0);
        make(os, Kind::Reply, 1, SPARE);
        make(os, Kind::Endpoint, 1, SPARE + 1);
        let [object] = objects(os, [SPARE]);
        let receiver = started(os, FIRST, 5);
        waits(os, receiver, recv(OBJECT, SPARE));
        assert_eq!(os.delete(own(OBJECT)), Ok(()));
        assert_eq!(os.user_of(object), Some(receiver));
        // While it is dying, the Reply can die too.
        let _ = os.sweep(1);
        assert_eq!(os.user_of(object), None);
        waits(os, receiver, recv(SPARE + 1, SPARE));
    });
}

/// A Reply that dies while its receiver waits at a dying Endpoint.
#[test]
fn a_reply_can_die_before_a_dying_endpoint() {
    check_messages(|os| {
        waiting(os, Kind::Endpoint, 0);
        make(os, Kind::Reply, 1, SPARE);
        let receiver = started(os, FIRST, 5);
        waits(os, receiver, recv(OBJECT, SPARE));
        assert_eq!(os.delete(own(OBJECT)), Ok(()));
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        let expected = State::Receiving {
            at: SMALL_START,
            reply: None,
        };
        assert_eq!(state(os, receiver), expected);
        let _ = os.sweep(1);
        assert_eq!(result(os, receiver), Err(Error::Cancelled));
        assert_eq!(os.dying(), []);
    });
}

/// threads.md: "If no Thread is Ready or Running, the kernel empties dying objects,
/// because that can wake a Thread." Here every Thread waits for a dying object, also
/// behind a table.
#[test]
fn emptying_dying_objects_can_wake_the_last_thread() {
    check_messages(|os| {
        let made = os.retype(own(LARGE), Kind::CapTable, 12, 1, own(30));
        assert_eq!(made, Ok(()));
        let threads = waiting(os, Kind::Endpoint, 1);
        let killer = started(os, 15, 9);
        assert_eq!(os.move_cap(own(OBJECT), inside(30, 60)), Ok(()));
        run(os, killer);
        assert_eq!(os.delete(own(30)), Ok(()));
        assert_eq!(os.stop(15), Ok(()));
        assert_eq!(os.schedule(), None);
        let mut runs = 0;
        while os.schedule().is_none() {
            assert!(os.oldest_dying().is_some(), "nobody was woken");
            let _ = os.sweep(10);
            runs += 1;
        }
        assert_eq!(runs, 7, "61 steps");
        assert_eq!(os.current(), Some(threads[0]));
    });
}

/// The RAM of a finished Endpoint is free for new objects, and a new Endpoint there has
/// no old Threads.
#[test]
fn a_new_endpoint_remembers_nothing_of_an_old_one() {
    check_messages(|os| {
        for kind in KINDS {
            let threads = waiting(os, kind, 2);
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
            assert_eq!(cancelled(os, &threads), 2);
            assert_eq!(os.revoke(own(ROOMY)), Ok(()));
        }
        waiting(os, Kind::Endpoint, 0);
        assert_eq!(os.waiting_at(SMALL_START), []);
        let [sender, receiver] = [10, 11].map(|slot| started(os, slot, 5));
        waits(os, sender, send(OBJECT, 3));
        succeeds(os, receiver, recv(OBJECT, 0));
        assert_eq!(message(os, receiver), sent(0, 3));
    });
}

/// A Thread and the Endpoint where it waits are revoked together, with any budget.
#[test]
fn a_thread_and_its_endpoint_can_die_together() {
    check_messages(|os| {
        for steps in some([1, 2, 3, 7, PLENTY]) {
            make(os, Kind::Endpoint, 1, 30);
            make(os, Kind::Reply, 1, 31);
            let threads = [10, 11, 12].map(|slot| started(os, slot, 5));
            make(os, Kind::Notification, 1, 32);
            waits(os, threads[0], recv(30, 31));
            waits(os, threads[1], call(30, 1));
            waits(os, threads[2], wait(32));
            assert_eq!(os.finish(&revoke(own(ROOMY)), steps), Ok(()));
            assert_eq!(os.dying(), []);
            assert_eq!(os.children(at(ROOMY)), []);
            assert_eq!(os.schedule(), None);
        }
    });
}

/// A long `revoke` by the only capability for a crowded Endpoint: other Threads run in
/// between, and a woken one with a higher priority than the caller too.
#[test]
fn others_run_while_a_revoke_ends_the_waits() {
    check_messages(|os| {
        let threads = waiting(os, Kind::Endpoint, 3);
        let caller = started(os, 15, 4);
        thread(os, 16, 0);
        assert_eq!(os.schedule(), Some(caller));
        assert_eq!(os.delete(own(OBJECT)), Ok(()));
        for (done, woken) in (1..).zip(&threads) {
            let run = os.run(&revoke(own(SMALL)), 1);
            assert!(run.is_ok());
            assert_eq!(cancelled(os, &threads[done - 1..=done - 1]), 1);
            assert_eq!(os.schedule(), Some(*woken));
            assert_eq!(os.stop(FIRST + u64::try_from(done).unwrap() - 1), Ok(()));
            assert_eq!(os.schedule(), Some(caller));
        }
        assert_eq!(os.finish(&revoke(own(SMALL)), 1), Ok(()));
        assert_eq!(os.dying(), []);
    });
}

/// While a message waits for its receiver, its Endpoint can die although the message
/// names a capability. Nothing is copied then.
#[test]
fn a_cancelled_message_passes_nothing_on() {
    check_messages(|os| {
        waiting(os, Kind::Endpoint, 0);
        let sender = started(os, FIRST, 5);
        let asks = Request {
            capability: 1,
            ..send(OBJECT, 1)
        };
        waits(os, sender, asks);
        let children = os.children(at(1));
        destroy(os, OBJECT);
        assert_eq!(os.sweep(PLENTY), Progress::Done);
        assert_eq!(os.children(at(1)), children);
    });
}
