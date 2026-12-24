//! Who runs after a message or a signal, and who pays for the time. See
//! `docs/spec/messages.md`, "Who runs next", and `docs/spec/threads.md`, "Priorities".

use abi::Error;

use super::scene::{
    BADGED, BELL, CLIENT, ENDPOINT, OTHER, REPLIES, SERVER, answered, call, destroy, faults,
    message, objects, recv, reply, reply_recv, result, run, scene, send, sent, set_handler, signal,
    state, succeeds, sweep_all, wait, waits,
};
use super::threads::started;
use crate::common::model::State;
use crate::common::{Os, Request, check_messages, own, some};

fn turn(os: &Os) -> u64 {
    os.layout.machine.turn
}

fn left(os: &Os, thread: u64) -> u64 {
    os.thread(thread).left.unwrap()
}

/// One entry into the kernel as threads.md and the design describe it: the caller is
/// charged, makes its call, and the kernel chooses who runs.
fn enter(os: &mut Os, used: u64, asks: &Request) -> Option<u64> {
    os.charge(used);
    let _ = os.ask(asks);
    os.schedule()
}

/// "A Thread that is woken goes to the front of the queue of its priority and keeps the
/// rest of its turn." So "if a client calls a server, the server runs next".
#[test]
fn a_woken_thread_runs_next() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        let turn = turn(os);
        assert_eq!(os.schedule(), Some(server));
        assert_eq!(enter(os, 30, &recv(ENDPOINT, REPLIES[0])), Some(client));
        assert_eq!(left(os, server), turn - 30);
        assert_eq!(os.queue(5), [other]);
        assert_eq!(enter(os, 7, &call(ENDPOINT, 1)), Some(server));
        assert_eq!(left(os, server), turn - 30);
        assert_eq!(os.queue(5), [other]);
        let answers = reply_recv(ENDPOINT, REPLIES[0], 2);
        assert_eq!(enter(os, 1, &answers), Some(client));
        assert_eq!((left(os, client), left(os, server)), (turn - 7, turn - 31));
        assert_eq!(message(os, client), answered(2));
        assert_eq!(os.queue(5), [other]);
    });
}

/// "If nothing is left of its turn, it goes to the back with a new one."
#[test]
fn a_thread_woken_with_nothing_left_goes_to_the_back() {
    check_messages(|os| {
        let [first, second, other] = scene(os);
        let turn = turn(os);
        // It uses up its turn in the very entry in which it starts to wait.
        for used in [turn, turn + 5] {
            run(os, first);
            os.charge(used);
            assert_eq!(os.ask(&recv(ENDPOINT, 0)), None);
            assert_eq!(left(os, first), 0);
            run(os, second);
            assert_eq!(os.ask(&send(ENDPOINT, 1)), Some(Ok(())));
            assert_eq!(state(os, first), State::Ready);
            assert_eq!(os.queue(5), [other, first]);
            assert_eq!(left(os, first), turn);
        }
    });
}

/// The same holds for every way to be woken: by an answer, a signal, or an object that
/// dies.
#[test]
fn every_way_to_wake_keeps_the_rest_of_the_turn() {
    check_messages(|os| {
        for way in some(0..6) {
            for uses_all in [false, true] {
                let [server, client, other] = scene(os);
                set_handler(os, CLIENT, BADGED);
                let turn = turn(os);
                run(os, client);
                os.charge(if uses_all { turn } else { 9 });
                let rest = left(os, client);
                match way {
                    0 | 1 => assert_eq!(os.ask(&call(ENDPOINT, 1)), None),
                    2 => assert!(os.fault([14, 0, 0, 0])),
                    3 => assert_eq!(os.ask(&wait(BELL)), None),
                    _ => assert_eq!(os.ask(&send(ENDPOINT, 1)), None),
                }
                assert_eq!(left(os, client), rest);
                run(os, server);
                match way {
                    0 | 2 => {
                        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
                        succeeds(os, server, reply(REPLIES[0], 0));
                    }
                    1 => {
                        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
                        destroy(os, REPLIES[0]);
                    }
                    3 => succeeds(os, server, signal(BELL)),
                    4 => succeeds(os, server, recv(ENDPOINT, 0)),
                    _ => {
                        destroy(os, ENDPOINT);
                        sweep_all(os);
                    }
                }
                assert_eq!(state(os, client), State::Ready, "way {way}");
                let (queue, expected) = if uses_all {
                    ([other, client], turn)
                } else {
                    ([client, other], rest)
                };
                assert_eq!(os.queue(5), queue, "way {way}");
                assert_eq!(left(os, client), expected);
                assert_eq!(os.revoke(own(crate::common::ROOMY)), Ok(()));
                sweep_all(os);
            }
        }
    });
}

/// "Its turn does not get longer by waiting."
#[test]
fn waiting_does_not_make_a_turn_longer() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let turn = turn(os);
        let mut used = 0;
        while used + 20 < turn {
            run(os, server);
            // `run` lets others yield, never the server, so it keeps its turn.
            os.charge(20);
            used += 20;
            assert_eq!(os.ask(&wait(BELL)), None);
            assert_eq!(left(os, server), turn - used);
            run(os, client);
            os.charge(60);
            assert_eq!(os.ask(&signal(BELL)), Some(Ok(())));
            assert_eq!(left(os, server), turn - used);
        }
    });
}

/// The design: without charging a Thread before its call, "Two Threads that wake each
/// other would keep the processor for ever." They must use up their turns, so that a
/// third one of the same priority runs, and it gets its fair share.
#[test]
fn threads_that_wake_each_other_use_up_their_turns() {
    check_messages(|os| {
        let [one, two, third] = scene(os);
        let turn = turn(os);
        // A server and a client that never stop.
        assert_eq!(os.schedule(), Some(one));
        let mut next = enter(os, 1, &recv(ENDPOINT, REPLIES[0]));
        let mut time = [0, 0, 0];
        let step = turn / 10;
        while time.iter().sum::<u64>() < 12 * turn {
            let current = next.unwrap();
            let at = [one, two, third]
                .iter()
                .position(|t| *t == current)
                .unwrap();
            let asks = match at {
                0 => reply_recv(ENDPOINT, REPLIES[0], 1),
                1 => call(ENDPOINT, 1),
                _ => {
                    // It only computes.
                    os.charge(step);
                    time[2] += step;
                    next = os.schedule();
                    continue;
                }
            };
            time[at] += step;
            next = enter(os, step, &asks);
        }
        // Of 12 turns, each Thread would get 4.
        assert!(time[2] >= 3 * turn, "{time:?}");
        assert!(time[0] >= 3 * turn && time[1] >= 3 * turn, "{time:?}");
    });
}

/// The same with entries that take almost no time: each costs at least 1. "The timer
/// counts every tick of its clock, so that short runs are not lost."
#[test]
fn even_the_shortest_entry_costs_something() {
    check_messages(|os| {
        let [one, two, third] = scene(os);
        assert_eq!(os.schedule(), Some(one));
        // Two Notifications: each Thread signals the other one and waits.
        super::make(os, crate::common::model::Kind::Notification, 1, 30);
        let mut entries = 0;
        let mut signalled = [false; 2];
        for thread in [one, two] {
            run(os, thread);
            // `run` lets only others yield, so each has 10 units left.
            os.charge(turn(os) - 10);
            assert_eq!(os.ask(&wait(if thread == one { BELL } else { 30 })), None);
        }
        for thread in [one, two] {
            let slot = if thread == one { BELL } else { 30 };
            succeeds(os, third, signal(slot));
        }
        os.yield_now();
        while os.schedule() != Some(third) {
            entries += 1;
            assert!(entries <= 2 * 10 + 2, "the third one never runs");
            let current = os.current().unwrap();
            let at = usize::from(current == two);
            let bells = [BELL, 30];
            os.charge(0);
            let asks = if signalled[at] {
                wait(bells[at])
            } else {
                signal(bells[1 - at])
            };
            signalled[at] = !signalled[at];
            let _ = os.ask(&asks);
        }
        assert!(entries > 2);
    });
}

/// "unless a Thread with a higher priority is Ready", and "If the woken Thread has a
/// higher priority than the one that woke it, it runs at once."
#[test]
fn a_woken_thread_runs_at_once_only_with_a_higher_priority() {
    check_messages(|os| {
        for (priority, runs) in [(4, false), (5, false), (6, true)] {
            let [server, client, _] = scene(os);
            waits(os, server, recv(ENDPOINT, 0));
            assert_eq!(os.set_priority(SERVER, priority), Ok(()));
            run(os, client);
            assert_eq!(os.ask(&send(ENDPOINT, 1)), Some(Ok(())));
            // Nobody else is chosen before the kernel asks.
            assert_eq!(os.current(), Some(client));
            let next = if runs { server } else { client };
            assert_eq!(os.schedule(), Some(next));
            if runs {
                // "The Thread it displaces goes to the front of its queue".
                assert_eq!(os.queue(5)[0], client);
            }
            assert_eq!(os.queue(priority).contains(&server), !runs);
            assert_eq!(os.revoke(own(crate::common::ROOMY)), Ok(()));
        }
    });
}

/// "A server should have a higher priority than its clients." Then it serves a client
/// as soon as that one calls, and "a client with a low priority can use up time at a
/// high one", which counts for the server.
#[test]
fn a_server_above_its_clients_pays_for_its_own_time() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        let turn = turn(os);
        assert_eq!(os.set_priority(SERVER, 9), Ok(()));
        assert_eq!(os.schedule(), Some(server));
        let mut next = enter(os, 1, &recv(ENDPOINT, REPLIES[0]));
        for round in 0..3 {
            assert_eq!(next, Some(client));
            assert_eq!(enter(os, 2, &call(ENDPOINT, round)), Some(server));
            assert_eq!(message(os, server), sent(0, round));
            let answers = reply_recv(ENDPOINT, REPLIES[0], round);
            next = enter(os, 5, &answers);
            assert_eq!(left(os, server), turn - 1 - 5 * (round + 1));
            assert_eq!(left(os, client), turn - 2 * (round + 1));
        }
        assert_eq!(os.queue(5), [other]);
    });
}

/// Several woken Threads: each goes to the front, so the last one woken runs first.
#[test]
fn the_last_one_woken_is_first() {
    check_messages(|os| {
        let [one, two, waker] = scene(os);
        let last = started(os, 13, 5);
        for thread in [one, two] {
            waits(os, thread, wait(BELL));
        }
        run(os, waker);
        for _ in 0..2 {
            assert_eq!(os.ask(&signal(BELL)), Some(Ok(())));
        }
        assert_eq!(os.queue(5), [two, one, last]);
        assert_eq!(os.schedule(), Some(waker));
    });
}

/// The current Thread goes on after `send`, also if the receiver was waiting, and
/// after `recv`, although the sender is woken.
#[test]
fn the_current_thread_goes_on() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        waits(os, client, send(ENDPOINT, 1));
        run(os, server);
        assert_eq!(os.ask(&recv(ENDPOINT, 0)), Some(Ok(())));
        assert_eq!(os.schedule(), Some(server));
        assert_eq!(os.queue(5), [client, other]);
    });
}

/// A client whose server is gone, and one that nobody ever answers. "A Thread that sends
/// to a server that never answers waits for ever." Nothing but the end of the Endpoint
/// or the Reply wakes it.
#[test]
fn nobody_runs_when_everybody_waits() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        set_handler(os, OTHER, BADGED);
        waits(os, client, call(ENDPOINT, 1));
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        faults(os, other, [14, 0, 0, 0]);
        waits(os, server, wait(BELL));
        for _ in 0..3 {
            assert_eq!(os.schedule(), None);
            let _ = os.sweep(100);
        }
        let [endpoint] = objects(os, [ENDPOINT]);
        assert_eq!(os.waiting_at(endpoint), [other]);
        destroy(os, REPLIES[0]);
        assert_eq!(os.schedule(), Some(client));
        assert_eq!(result(os, client), Err(Error::NoReply));
    });
}

/// `schedule` ends a turn that is used up, also if a Thread with a higher priority was
/// woken by the same entry. Then the caller is at the back, not at the front.
#[test]
fn a_caller_that_used_up_its_turn_goes_to_the_back() {
    check_messages(|os| {
        let [server, client, other] = scene(os);
        let turn = turn(os);
        waits(os, server, recv(ENDPOINT, 0));
        assert_eq!(os.set_priority(SERVER, 9), Ok(()));
        run(os, client);
        assert_eq!(enter(os, turn, &send(ENDPOINT, 1)), Some(server));
        assert_eq!(os.queue(5), [other, client]);
        assert_eq!(left(os, client), turn);
    });
}
