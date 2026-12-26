//! Who pays for the work on a request: "Requests" in `processor-time.md`, rule by rule and row
//! by row.

use crate::numbers::*;
use crate::os::*;

const CLIENT: usize = 1;
const SERVER: usize = 2;
const SECOND: usize = 3;
const OTHER: usize = 4;

/// Thread n uses share n with this amount, or none.
type Amounts = [Option<u64>; 4];

const ALL: Amounts = [Some(300), Some(100), Some(100), Some(100)];

/// The server waits at Endpoint 0 with Reply 0, and the second one at Endpoint 1 with Reply 1.
/// The other one waits at Notification 1. The client runs, and has the lowest priority. Its
/// faults go to Endpoint 0.
fn serving(amounts: Amounts, test: impl Fn(&mut Os)) {
    let mut scene = scene(&[10, 30, 30, 20]);
    scene.handlers = vec![(CLIENT, 0)];
    check(&scene, |os| {
        let shares: Vec<(u64, u64)> = { (1..).zip(amounts) }
            .filter_map(|(share, amount)| Some((share, amount?)))
            .collect();
        let mut threads: Vec<(usize, Option<u64>)> = { (1..).zip(1..).zip(amounts) }
            .map(|((thread, share), amount)| (thread, amount.map(|_| share)))
            .collect();
        threads.sort_by_key(|(_, share)| share.is_some());
        os.begin(&shares, &threads);
        // Each Thread prepares itself when its turn comes.
        while let Some(current) = os.seen.current {
            os.asks(match current {
                CLIENT => wait(0),
                SERVER => recv(0, 0),
                SECOND => recv(1, 1),
                _ => wait(1),
            });
        }
        os.interrupt();
        os.is_running(CLIENT);
        test(os);
    });
}

/// Returns which of these shares pays for the current Thread.
#[track_caller]
fn payer(os: &mut Os, shares: impl IntoIterator<Item = u64>) -> Option<u64> {
    let mut found = None;
    for share in shares {
        let before = os.used(share);
        os.pass(2);
        match os.used(share) - before {
            0 => {}
            3 => {
                assert_eq!(found, None, "two shares pay");
                found = Some(share);
            }
            other => panic!("share {share} pays for {other} of 3 ticks"),
        }
    }
    found
}

/// Checks who runs, and which of the shares 1 to 4 pays for it.
#[track_caller]
fn is_paid_by(os: &mut Os, thread: usize, share: Option<u64>) {
    os.is_running(thread);
    assert_eq!(payer(os, 1..=4), share, "who pays for Thread {thread}?");
    os.is_running(thread);
}

/// Lets the current Thread run until a new period has begun. It must run all the time.
#[track_caller]
fn to_the_next_period(os: &mut Os) {
    let thread = os.seen.current;
    let runs = os.runs_for(PERIOD - os.now % PERIOD);
    assert!(runs.iter().all(|(other, _)| *other == thread), "{runs:?}");
}

// Rule 1.

/// "When a Thread receives a message from a `call`, it works on this request." The client pays
/// until somebody answers, and "from then on, the server pays for itself".
#[test]
fn the_client_pays_from_the_message_to_the_answer() {
    serving(ALL, |os| {
        os.asks(call(0));
        is_paid_by(os, SERVER, Some(1));
        // Calls that do not end the request change nothing.
        os.does(signal(2));
        os.does(yield_now());
        is_paid_by(os, SERVER, Some(1));
        os.does(reply(0));
        is_paid_by(os, SERVER, Some(2));
    });
}

/// The same if the message has waited, so that `recv` returns at once.
#[test]
fn the_client_pays_also_if_its_message_has_waited() {
    check(&scene(&[30, 20]), |os| {
        os.begin(&[(1, 300), (2, 100)], &[(1, Some(1)), (2, Some(2))]);
        os.asks(call(0));
        is_paid_by(os, 2, Some(2));
        os.does(recv(0, 0));
        is_paid_by(os, 2, Some(1));
    });
}

/// `reply_recv` ends one request, and the next message begins the next one.
#[test]
fn reply_recv_can_begin_the_next_request() {
    serving(ALL, |os| {
        os.asks(call(0));
        os.does(signal(1));
        os.asks(wait(0));
        os.is_running(OTHER);
        os.asks(call(0));
        os.interrupt();
        is_paid_by(os, SERVER, Some(1));
        assert!(os.asks(reply_recv(0, 0)));
        is_paid_by(os, SERVER, Some(4));
    });
}

/// "If the caller works on a request itself, both have the same client."
#[test]
fn a_server_of_a_server_has_the_same_client() {
    serving(ALL, |os| {
        os.asks(call(0));
        os.asks(call(1));
        is_paid_by(os, SECOND, Some(1));
        os.asks(reply_recv(1, 1));
        is_paid_by(os, SERVER, Some(1));
        os.does(reply(0));
        is_paid_by(os, SERVER, Some(2));
    });
}

/// "Also if the caller pays for itself at the moment."
#[test]
fn a_server_that_pays_for_itself_hands_on_its_client() {
    serving([Some(50), Some(1000), Some(100), Some(100)], |os| {
        os.asks(call(0));
        // The share of the client is used up, and the next period does not change that the
        // server pays for itself.
        to_the_next_period(os);
        is_paid_by(os, SERVER, Some(2));
        os.asks(call(1));
        is_paid_by(os, SECOND, Some(1));
    });
}

/// "Otherwise […] the caller is the client, with its own share": a server that has answered
/// pays for what it asks others.
#[test]
fn a_server_without_a_request_is_a_client_itself() {
    serving(ALL, |os| {
        os.asks(call(0));
        os.does(reply(0));
        os.asks(call(1));
        is_paid_by(os, SECOND, Some(2));
    });
}

/// "The caller is the client, with its own share, […] if no share was noted because that client
/// used none." Also the row "The client uses no share: the server pays for itself".
#[test]
fn if_the_client_uses_no_share_the_caller_is_the_client() {
    serving([None, Some(100), Some(100), Some(100)], |os| {
        os.asks(call(0));
        is_paid_by(os, SERVER, Some(2));
        os.asks(call(1));
        is_paid_by(os, SECOND, Some(2));
    });
}

/// The same if the client gets a share after the server has got the message: none was noted.
#[test]
fn a_share_that_the_client_gets_later_is_not_noted() {
    serving([None, Some(100), Some(100), Some(100)], |os| {
        os.asks(call(0));
        os.does(use_share(CLIENT, 4));
        is_paid_by(os, SERVER, Some(2));
        os.asks(call(1));
        is_paid_by(os, SECOND, Some(2));
        os.asks(reply_recv(1, 1));
        is_paid_by(os, SERVER, Some(2));
    });
}

/// "Or if the noted share has lost its users by `set_share`."
#[test]
fn if_the_client_has_lost_its_share_the_caller_is_the_client() {
    serving(ALL, |os| {
        os.asks(call(0));
        os.does(set_share(1, 300));
        // A new share does not count, because the message has arrived before.
        os.does(use_share(CLIENT, 4));
        is_paid_by(os, SERVER, Some(2));
        os.asks(call(1));
        is_paid_by(os, SECOND, Some(2));
    });
}

/// "All its servers have the same one, also if the client gets another share meanwhile."
#[test]
fn all_servers_have_the_share_that_was_noted_first() {
    serving(ALL, |os| {
        os.asks(call(0));
        os.does(use_share(CLIENT, 4));
        os.asks(call(1));
        is_paid_by(os, SECOND, Some(1));
    });
}

/// "The share of the client is noted when the first message of the chain arrives", and not when
/// it is sent. `syscalls.md`: "If it waits in `call`, the share counts that it uses when its
/// message arrives."
#[test]
fn the_share_counts_that_the_client_uses_when_the_message_arrives() {
    serving(ALL, |os| {
        os.asks(signal(1));
        os.is_running(OTHER);
        os.asks(wait(0));
        // Nobody receives at Endpoint 2 yet.
        os.asks(call(2));
        os.interrupt();
        os.is_running(OTHER);
        os.does(use_share(CLIENT, 3));
        os.does(recv(2, 2));
        is_paid_by(os, OTHER, Some(3));
        os.does(use_share(CLIENT, 1));
        is_paid_by(os, OTHER, Some(3));
    });
}

/// "A client has at most 8 servers in a chain. For a ninth one, the eighth one is the client."
/// So the tenth one works for the eighth too.
#[test]
fn the_ninth_server_in_a_chain_works_for_the_eighth() {
    const SERVERS: usize = 11;
    // Thread 1 is the client, and Thread n + 1 the server number n. Each uses the share with
    // its own number.
    let mut scene = scene(&[20; SERVERS + 1]);
    scene.endpoints = SERVERS;
    scene.replies = SERVERS;
    check(&scene, |os| {
        let shares: Vec<(u64, u64)> = (1..=12).map(|share| (share, 80)).collect();
        let threads: Vec<(usize, Option<u64>)> = (2..=12)
            .chain([1])
            .zip((2..=12).chain([1]))
            .map(|(thread, share)| (thread, Some(share)))
            .collect();
        os.begin(&shares, &threads);
        for server in 0..SERVERS {
            os.is_running(server + 2);
            os.asks(recv(server, server));
        }
        let eighth = 9;
        for server in 1..=SERVERS {
            os.is_running(server);
            os.asks(call(server - 1));
            os.is_running(server + 1);
            let expected = if server <= 8 { 1 } else { eighth };
            let shares = if cfg!(miri) {
                vec![expected]
            } else {
                vec![1, 8, 9, 10, 11, 12]
            };
            assert_eq!(payer(os, shares), Some(expected), "server {server}");
        }
        // On the way back, each is paid by the same client as before.
        for server in (1..SERVERS).rev() {
            os.asks(reply_recv(server, server));
            os.is_running(server + 1);
            let expected = if server <= 8 { 1 } else { eighth };
            assert_eq!(payer(os, [1, eighth]), Some(expected), "server {server}");
        }
    });
}

// Rule 2: when a request ends.

/// "The request ends when the caller stops waiting for the answer: when somebody answers, when
/// somebody stops the caller, or when the kernel ends the wait because the Reply or the
/// Endpoint has died." Destroying the caller stops it too.
#[test]
fn the_request_ends_when_the_caller_stops_waiting() {
    let ends = [
        reply(0),
        stop(CLIENT),
        destroy(Object::Reply(0)),
        destroy(Object::Endpoint(0)),
        destroy(Object::Thread(CLIENT)),
        delete(Object::Reply(0).slot()),
        delete(Object::Thread(CLIENT).slot()),
    ];
    for end in ends {
        serving(ALL, |os| {
            os.asks(call(0));
            is_paid_by(os, SERVER, Some(1));
            os.does(end.clone());
            is_paid_by(os, SERVER, Some(2));
        });
    }
}

/// "It also ends when the server calls `recv` […] again": also if the call returns a signal,
/// and although the caller goes on waiting. This is the row "A server keeps the Reply, and
/// answers later".
#[test]
fn the_request_ends_when_the_server_receives_again() {
    serving(ALL, |os| {
        os.asks(call(0));
        os.does(signal(2));
        os.does(recv(0, 2).or_bell(2));
        is_paid_by(os, SERVER, Some(2));
        // The caller still gets its answer.
        os.does(reply(0));
        os.asks(wait(2));
        os.is_running(CLIENT);
        assert_eq!(os.register(FORMAT.number), 0);
    });
}

/// "If the checks of that call succeed": a `recv` or `reply_recv` that fails ends nothing.
#[test]
fn a_recv_that_fails_does_not_end_the_request() {
    serving(ALL, |os| {
        os.asks(call(0));
        for (ask, error) in [
            (recv(0, 0), REPLY_IN_USE),
            (recv(0, 1), REPLY_IN_USE),
            (reply_recv(0, 1), REPLY_IN_USE),
            (recv(0, 2).or_bell(1), NOTIFICATION_IN_USE),
            (reply_recv(0, 0).or_bell(1), NOTIFICATION_IN_USE),
            (reply_recv(0, 0).sending(SPARE), EMPTY_SLOT),
        ] {
            os.fails(ask, error);
        }
        is_paid_by(os, SERVER, Some(1));
    });
}

/// `invariants.md`, rule 29: "A Stopped or dying Thread […] works on no request." So a server
/// that is stopped and started again pays for itself, although its caller still waits.
#[test]
fn a_server_that_is_stopped_works_on_no_request() {
    serving(ALL, |os| {
        os.asks(signal(1));
        os.asks(wait(0));
        os.asks(call(0));
        os.asks(wait(2));
        os.interrupt();
        os.is_running(OTHER);
        os.does(stop(SERVER));
        os.asks(start(SERVER));
        is_paid_by(os, SERVER, Some(2));
        os.does(reply(0));
    });
}

// Rule 2: the places in the queue.

/// The Thread with the highest priority, which waits for the interrupt.
const BOSS: usize = 5;

/// Threads for the tests about places: the client has the priority `client`, the server and two
/// others have 20, and the boss has 40. Thread n uses share n, and all shares have enough time.
/// The server works on the request of the client, and has yielded. So Thread 3 runs, and Thread
/// 4 and the server follow. Then the boss runs.
fn with_a_ready_server(client: u64, test: impl Fn(&mut Os)) {
    check(&scene(&[client, 20, 20, 20, 40]), |os| {
        let shares = [1, 2, 3, 4, 5].map(|share| (share, 200));
        os.begin(&shares, &[(BOSS, Some(5)), (CLIENT, Some(1))]);
        os.is_running(BOSS);
        os.asks(wait(0));
        os.asks(call(0));
        os.interrupt();
        for (thread, share) in [(SERVER, 2), (3, 3), (4, 4)] {
            os.does(use_share(thread, share));
            os.does(start(thread));
        }
        os.asks(wait(0));
        os.is_running(SERVER);
        os.does(recv(0, 0));
        os.asks(yield_now());
        os.is_running(3);
        os.interrupt();
        os.is_running(BOSS);
        test(os);
    });
}

/// Lets each Thread that runs yield, and returns in which order they come.
fn order(os: &mut Os, count: usize) -> Vec<usize> {
    let next = |_| {
        let current = os.seen.current.unwrap();
        os.asks(yield_now());
        current
    };
    (0..count).map(next).collect()
}

/// `syscalls.md`, `set_share`: "For servers that work for them, the share is used up from the
/// first step on, so they pay for themselves." So a Ready one goes to the front.
#[test]
fn a_ready_server_goes_to_the_front_when_the_client_loses_its_share() {
    with_a_ready_server(10, |os| {
        os.does(set_share(1, 200));
        os.asks(wait(0));
        is_paid_by(os, SERVER, Some(2));
        assert_eq!(order(os, 3), [SERVER, 3, 4]);
    });
}

/// `syscalls.md`, `set_share`: "Ready Threads that lose the share go to the back of their
/// queues, […] unless a client pays for them."
#[test]
fn a_server_that_loses_its_own_share_keeps_its_place() {
    with_a_ready_server(10, |os| {
        // The others go behind it.
        os.does(use_share(3, 3));
        os.does(use_share(4, 4));
        os.does(set_share(2, 200));
        os.asks(wait(0));
        is_paid_by(os, SERVER, Some(1));
        assert_eq!(order(os, 3), [SERVER, 3, 4]);
    });
}

/// `syscalls.md`, `set_share`: "These go to the front, also if they lose the share themselves."
#[test]
fn a_server_with_the_share_of_its_client_goes_to_the_front() {
    check(&scene(&[10, 20, 20, 20, 40]), |os| {
        // Threads 3 and 4 have no share, so they do not run before the server.
        let threads = [
            (3, None),
            (4, None),
            (SERVER, Some(1)),
            (BOSS, Some(5)),
            (CLIENT, Some(1)),
        ];
        os.begin(&[(1, 200), (5, 200)], &threads);
        os.asks(wait(0));
        os.asks(recv(0, 0));
        os.is_running(CLIENT);
        os.asks(call(0));
        os.is_running(SERVER);
        os.interrupt();
        // This puts the server behind the others.
        os.does(set_priority(SERVER, 20));
        os.does(set_share(1, 200));
        os.asks(wait(0));
        // Nobody is covered now, so only the places count.
        assert_eq!(order(os, 3), [SERVER, 3, 4]);
    });
}

/// "Where it was the client already, nothing changes." So the last server keeps its place.
#[test]
fn a_server_that_was_the_client_already_changes_nothing() {
    const LAST: usize = 3;
    const BUSY: usize = 4;
    check(&scene(&[10, 20, 20, 20, 40]), |os| {
        let shares = [1, 2, 3, 4, 5].map(|share| (share, 200));
        os.begin(&shares, &[(BOSS, Some(5)), (CLIENT, Some(1))]);
        os.asks(wait(0));
        os.asks(call(0));
        os.interrupt();
        for (thread, share) in [(LAST, 3), (SERVER, 2), (BUSY, 4)] {
            os.does(use_share(thread, share));
            os.does(start(thread));
        }
        os.asks(wait(0));
        os.is_running(LAST);
        os.asks(recv(1, 1));
        os.is_running(SERVER);
        os.does(recv(0, 0));
        // The client loses its share, so the server is the client of the last one.
        os.does(set_share(1, 200));
        os.asks(call(1));
        is_paid_by(os, LAST, Some(2));
        os.asks(yield_now());
        os.is_running(BUSY);
        os.interrupt();
        os.does(stop(CLIENT));
        os.asks(wait(0));
        os.is_running(BUSY);
        os.asks(yield_now());
        is_paid_by(os, LAST, Some(2));
    });
}

/// `syscalls.md`, `use_share`: "A Ready Thread goes to the back of its queue, unless a client
/// pays for it."
#[test]
fn use_share_leaves_a_server_in_its_place() {
    with_a_ready_server(10, |os| {
        // The others go behind it.
        os.does(use_share(3, 3));
        os.does(use_share(4, 4));
        os.does(use_share(SERVER, 2));
        os.asks(wait(0));
        assert_eq!(order(os, 3), [SERVER, 3, 4]);
    });
}

/// Without the end of a request, the places are as described above.
#[test]
fn a_server_keeps_its_place_during_the_request() {
    with_a_ready_server(10, |os| {
        os.asks(wait(0));
        assert_eq!(order(os, 3), [3, 4, SERVER]);
    });
}

/// "If the server is Ready at that moment, it goes to the front of its queue, like a Thread
/// that stops waiting."
#[test]
fn a_ready_server_goes_to_the_front_when_the_request_ends() {
    for end in [
        stop(CLIENT),
        reply(0),
        destroy(Object::Reply(0)),
        destroy(Object::Endpoint(0)),
        destroy(Object::Thread(CLIENT)),
    ] {
        with_a_ready_server(10, |os| {
            os.does(end.clone());
            os.asks(wait(0));
            is_paid_by(os, SERVER, Some(2));
            assert_eq!(order(os, 3), [SERVER, 3, 4]);
        });
    }
}

/// "If the caller is woken too, it goes in front of the server."
#[test]
fn a_caller_that_is_woken_goes_in_front_of_the_server() {
    for end in [
        reply(0),
        destroy(Object::Reply(0)),
        destroy(Object::Endpoint(0)),
    ] {
        with_a_ready_server(20, |os| {
            os.does(end.clone());
            os.asks(wait(0));
            assert_eq!(order(os, 5), [CLIENT, SERVER, 3, 4, CLIENT]);
        });
    }
}

// Rule 2: a new client in the middle of a chain.

/// Threads for the tests about a new client: the client has asked server 2, which has asked
/// server 3, which has asked server 4. All servers have the priority 20. Server 4 has yielded to
/// Thread 5, and the boss runs now. Thread n uses share n, and that of server 2 has the
/// given amount, or it uses none.
fn with_a_chain(second: Option<u64>, test: impl Fn(&mut Os)) {
    const BOSS: usize = 6;
    check(&scene(&[10, 20, 20, 20, 20, 40]), |os| {
        let shares = [1, 2, 3, 4, 5, 6].map(|share| (share, 150));
        os.begin(&shares, &[(BOSS, Some(6))]);
        for server in [2, 3, 4, 5, 1] {
            let share = u64::try_from(server).unwrap();
            os.does(use_share(server, share));
            os.does(start(server));
        }
        os.asks(wait(0));
        while os.seen.current != Some(1) {
            let current = os.seen.current.unwrap();
            os.asks(match current {
                5 => wait(1),
                server => recv(server - 2, server - 2),
            });
        }
        // The server loses its share by this.
        os.does(set_share(2, second.unwrap_or(0)));
        if second.is_some() {
            os.does(use_share(2, 2));
        }
        os.asks(call(0));
        os.is_running(2);
        os.asks(call(1));
        os.asks(call(2));
        assert_eq!(payer(os, 1..=4), Some(1));
        os.is_running(4);
        os.does(signal(1));
        os.asks(yield_now());
        os.is_running(5);
        os.interrupt();
        os.is_running(BOSS);
        test(os);
    });
}

/// "If the server itself waits for the answer of another one then, it is the client from now
/// on: for that one, and for all further down that had the same client." The last one is Ready,
/// so "it goes to the front of its queue".
#[test]
fn a_server_that_still_waits_becomes_the_client() {
    for end in [stop(1), reply(0), destroy(Object::Endpoint(0))] {
        with_a_chain(Some(150), |os| {
            os.does(end.clone());
            os.asks(wait(0));
            is_paid_by(os, 4, Some(2));
            os.asks(reply_recv(2, 2));
            is_paid_by(os, 3, Some(2));
            os.asks(reply_recv(1, 1));
            // This one works on no request any more.
            is_paid_by(os, 2, Some(2));
        });
    }
}

/// If a server in the middle is stopped, the next one becomes the client.
#[test]
fn a_chain_can_break_in_the_middle() {
    with_a_chain(Some(150), |os| {
        os.does(stop(2));
        os.asks(wait(0));
        is_paid_by(os, 4, Some(3));
        os.asks(reply_recv(2, 2));
        is_paid_by(os, 3, Some(3));
    });
}

/// "The last one of them can be Running […]. Then it is decided at once who pays for it."
#[test]
fn the_new_client_pays_for_a_running_server_at_once() {
    with_a_chain(Some(150), |os| {
        os.asks(wait(0));
        assert_eq!(order(os, 1), [5]);
        is_paid_by(os, 4, Some(1));
        os.does(stop(1));
        is_paid_by(os, 4, Some(2));
    });
}

/// If the new client has no time left, or no share, the last server pays for itself. It goes to
/// the front all the same.
#[test]
fn a_new_client_without_time_does_not_pay() {
    for second in [Some(0), None] {
        with_a_chain(second, |os| {
            os.does(stop(1));
            os.asks(wait(0));
            is_paid_by(os, 4, Some(4));
        });
    }
}

// Rule 3.

/// "If the client's share is used up, every server that works for it and is Running or Ready
/// pays for itself. The Ready ones go to the front of their queues, in the order that they
/// had."
#[test]
fn servers_go_to_the_front_when_the_share_of_the_client_is_used_up() {
    // Two clients and a hog use share 1. Servers 3 and 4 and Thread 5 have the same priority.
    const HOG: usize = 6;
    check(&scene(&[30, 30, 20, 20, 20, 40]), |os| {
        let shares = [(1, 100), (2, 200), (3, 200), (4, 200)];
        let uses = [(HOG, 1), (1, 1), (2, 1), (3, 2), (4, 3), (5, 4)];
        os.begin(&shares, &uses.map(|(thread, share)| (thread, Some(share))));
        os.asks(wait(0));
        os.asks(call(0));
        os.asks(call(1));
        for (server, endpoint) in [(3, 0), (4, 1)] {
            os.is_running(server);
            os.does(recv(endpoint, endpoint));
            os.asks(yield_now());
        }
        os.is_running(5);
        os.interrupt();
        os.is_running(HOG);
        // So far, share 1 has paid for 3 calls, and for the `yield` of each server.
        let left = 10 * MS - 5;
        assert_eq!(
            os.runs_for(left + 3 * TURN - 1),
            [
                (Some(HOG), left),
                (Some(3), TURN),
                (Some(4), TURN),
                // It has run for 1 tick already.
                (Some(5), TURN - 1),
            ]
        );
    });
}

/// A server that is Running when the share of its client is used up goes on with its own
/// share, in the same turn.
#[test]
fn a_running_server_goes_on_with_its_own_share() {
    serving([Some(50), Some(100), Some(1000), Some(100)], |os| {
        // Thread 4 has a lower priority, and time left. So a server that is not covered would
        // not go on.
        os.does(use_share(OTHER, 3));
        os.asks(call(0));
        os.does(signal(1));
        os.runs.clear();
        let runs = os.runs_for(20 * MS);
        // Of the 5 ms of the client, 4 ticks are gone: it has waited, made these two calls, and
        // paid for the signal. Of the 10 ms of the server, its `recv` has taken 1 tick.
        let covered = 15 * MS - 5;
        assert_eq!(
            runs,
            [(Some(SERVER), covered), (Some(OTHER), 20 * MS - covered)]
        );
    });
}

// Rule 4.

/// "The client pays if its share has time left at that moment, and otherwise the server pays
/// for itself." A new period alone does not change that.
#[test]
fn if_nothing_is_left_the_server_pays_for_itself() {
    serving([Some(50), Some(1000), Some(100), Some(100)], |os| {
        os.pass(5 * MS);
        os.asks(call(0));
        is_paid_by(os, SERVER, Some(2));
        to_the_next_period(os);
        is_paid_by(os, SERVER, Some(2));
    });
}

/// "Whenever it stops waiting for something in the middle of one, this is decided again."
#[test]
fn it_is_decided_again_when_the_server_stops_waiting() {
    serving([Some(50), Some(1000), Some(100), Some(100)], |os| {
        os.pass(5 * MS);
        os.asks(call(0));
        // It does not wait if the bits are set already, so nothing is decided.
        to_the_next_period(os);
        os.does(signal(2));
        os.does(wait(2));
        is_paid_by(os, SERVER, Some(2));
        os.asks(wait(0));
        os.interrupt();
        is_paid_by(os, SERVER, Some(1));
        // The other way round: the share is used up while the server waits.
        os.does(signal(1));
        os.asks(wait(0));
        os.does(use_share(OTHER, 1));
        os.pass(5 * MS);
        os.interrupt();
        is_paid_by(os, SERVER, Some(2));
    });
}

/// "It is also decided again when a running server has used up its own share. So it goes on
/// with the client's share if that has got its next amount."
#[test]
fn it_is_decided_again_when_the_own_share_is_used_up() {
    serving([Some(300), Some(20), Some(1000), Some(100)], |os| {
        os.does(use_share(OTHER, 3));
        os.pass(30 * MS);
        os.asks(call(0));
        // It is alone, so it runs in spare time when both shares are used up.
        to_the_next_period(os);
        is_paid_by(os, SERVER, Some(2));
        os.does(signal(1));
        // 2 ms of its own, 30 ms of the client, and then Thread 4 is better.
        let so_far = os.now % PERIOD;
        let covered = 32 * MS - so_far;
        let runs = os.runs_for(40 * MS);
        assert_eq!(
            runs,
            [(Some(SERVER), covered), (Some(OTHER), 40 * MS - covered)]
        );
    });
}

/// "Whenever the kernel is entered and finds that a running server pays for itself, but has no
/// share or one with nothing left": also if its share has the amount 0.
#[test]
fn it_is_decided_again_without_an_own_share() {
    for own in [None, Some(0)] {
        serving([Some(50), own, Some(100), Some(100)], |os| {
            os.pass(5 * MS);
            os.asks(call(0));
            // Nobody else wants to run, so the server has spare time.
            is_paid_by(os, SERVER, own.map(|_| 2));
            // The kernel looks at the limits before it begins the period, so it finds the next
            // amount of the client one entry later.
            to_the_next_period(os);
            is_paid_by(os, SERVER, Some(1));
        });
    }
}

/// The same if another Thread has used up the share of the server.
#[test]
fn it_is_decided_again_if_others_have_used_up_the_own_share() {
    serving([Some(50), Some(100), Some(100), Some(100)], |os| {
        os.pass(5 * MS);
        os.asks(call(0));
        to_the_next_period(os);
        os.does(use_share(OTHER, 2));
        os.does(set_priority(SERVER, 15));
        os.asks(signal(1));
        os.is_running(OTHER);
        os.pass(10 * MS);
        os.is_running(OTHER);
        os.asks(wait(1));
        is_paid_by(os, SERVER, Some(1));
    });
}

/// "A server can always go on, although slowly if its own share is small."
#[test]
fn a_server_with_a_small_share_finishes() {
    serving([Some(0), Some(1), Some(999), Some(0)], |os| {
        os.asks(call(0));
        // Thread 4 has a higher priority and takes all that the server does not get.
        os.does(use_share(OTHER, 3));
        os.does(set_priority(SERVER, 5));
        os.asks(signal(1));
        os.is_running(OTHER);
        os.pass(PERIOD - os.now % PERIOD);
        for _ in some(0..5) {
            let runs = os.runs_for(PERIOD);
            let of_server: u64 = { runs.iter() }
                .filter(|(thread, _)| *thread == Some(SERVER))
                .map(|(_, time)| time)
                .sum();
            assert_eq!(of_server, PART);
        }
    });
}

// The table.

/// The row "A message about a fault: as for `call`". The client pays for the handler, whatever
/// the answer is.
#[test]
fn a_fault_is_a_request() {
    for (label, goes_on) in some([(0, true), (1, false)]) {
        serving(ALL, |os| {
            os.faults();
            os.is_running(SERVER);
            assert_eq!(os.register(FORMAT.label), FAULT);
            is_paid_by(os, SERVER, Some(1));
            os.does(reply(0).labelled(label));
            is_paid_by(os, SERVER, Some(2));
            os.asks(wait(2));
            assert_eq!(os.seen.current, goes_on.then_some(CLIENT));
        });
    }
}

/// The row "The receiver has passed no Reply: the caller gets `NoReply` at once. So there is no
/// request, and the receiver pays for itself."
#[test]
fn without_a_reply_there_is_no_request() {
    serving(ALL, |os| {
        os.does(stop(SERVER));
        os.asks(start(SERVER));
        os.asks(recv_without_reply(0));
        os.asks(call(0));
        is_paid_by(os, SERVER, Some(2));
        os.asks(wait(2));
        os.is_running(CLIENT);
        assert_eq!(os.register(FORMAT.number), NO_REPLY);
    });
}

/// The row "A message from `send`, a signal or an interrupt: the same."
#[test]
fn a_message_from_send_and_a_signal_are_no_requests() {
    serving(ALL, |os| {
        os.asks(send(0));
        is_paid_by(os, SERVER, Some(2));
        os.asks(recv(0, 0).or_bell(2));
        os.is_running(CLIENT);
        os.asks(signal(2));
        is_paid_by(os, SERVER, Some(2));
        os.asks(recv(0, 0).or_bell(0));
        os.is_running(CLIENT);
        os.interrupt();
        is_paid_by(os, SERVER, Some(2));
    });
}

/// The row "A server gives the Reply to another Thread: the one that has received the message
/// goes on working on it. The other one pays for itself."
#[test]
fn who_answers_does_not_matter() {
    serving(ALL, |os| {
        os.asks(call(0));
        os.does(signal(1));
        os.asks(wait(0));
        os.is_running(OTHER);
        is_paid_by(os, OTHER, Some(4));
        os.interrupt();
        is_paid_by(os, SERVER, Some(1));
        os.asks(wait(2));
        os.does(reply(0));
        os.asks(signal(2));
        is_paid_by(os, SERVER, Some(2));
    });
}

/// The row "Somebody uses `set_share` for the client's share: the same, from then on."
#[test]
fn set_share_for_the_client_ends_its_payments() {
    serving(ALL, |os| {
        os.asks(call(0));
        is_paid_by(os, SERVER, Some(1));
        os.does(set_share(1, 300));
        is_paid_by(os, SERVER, Some(2));
        // Also later: the client has lost the share.
        os.does(use_share(CLIENT, 1));
        os.asks(wait(0));
        os.interrupt();
        is_paid_by(os, SERVER, Some(2));
    });
}

/// "A share with the amount 0 covers nobody, also no requests."
#[test]
fn a_share_with_the_amount_0_pays_for_no_request() {
    serving([Some(0), Some(100), Some(100), Some(100)], |os| {
        os.asks(call(0));
        is_paid_by(os, SERVER, Some(2));
    });
}

/// `syscalls.md`, `use_share`: "If it works on a request, the client goes on paying."
#[test]
fn a_new_share_of_a_server_counts_after_the_request() {
    serving(ALL, |os| {
        os.asks(call(0));
        os.does(use_share(SERVER, 4));
        is_paid_by(os, SERVER, Some(1));
        os.does(reply(0));
        is_paid_by(os, SERVER, Some(4));
    });
}

// What hostile programs can do.

/// "What a hostile server can do: use up the share of a client that waits for it, in every
/// period until the client has an answer."
#[test]
fn a_hostile_server_uses_up_the_share_of_its_client() {
    serving([Some(300), Some(20), Some(1000), Some(100)], |os| {
        os.does(use_share(OTHER, 3));
        os.asks(call(0));
        os.does(signal(1));
        os.pass(PERIOD - os.now % PERIOD);
        for _ in some(0..3) {
            // It gets 2 ms of its own too, but not more.
            let runs = os.runs_for(PERIOD);
            assert_eq!(runs, [(Some(SERVER), 32 * MS), (Some(OTHER), 68 * MS)]);
        }
    });
}

/// "Whoever sends to a server with `send` […] does not pay", "the server pays for this work,
/// and needs work ÷ its amount periods": 25 periods for 500 ms and an amount of 200. The same
/// goes for a client that is stopped after it has asked, and "a server with the amount 20 needs
/// 5 s for 100 ms of work".
#[test]
fn a_server_that_pays_for_itself_needs_work_by_amount_periods() {
    for (amount, work, periods) in [(200, 500 * MS, 25), (20, 100 * MS, 50)] {
        for is_stopped in some([true, false]) {
            serving(
                [Some(0), Some(amount), Some(1000 - amount), Some(0)],
                |os| {
                    // Thread 4 takes all the time that the share of the server leaves.
                    os.does(use_share(OTHER, 3));
                    if is_stopped {
                        os.asks(call(0));
                        os.does(stop(CLIENT));
                    } else {
                        os.asks(send(0));
                    }
                    os.does(signal(1));
                    os.pass(PERIOD - os.now % PERIOD);
                    let mut done = 0;
                    for period in some(1..=periods) {
                        for (thread, time) in os.runs_for(PERIOD) {
                            done += if thread == Some(SERVER) { time } else { 0 };
                        }
                        assert_eq!(done, work * period / periods);
                    }
                },
            );
        }
    }
}

/// "If two servers use the same one, the first can use it up in every period, and the second
/// then never finishes a request that it pays for itself."
#[test]
fn two_servers_with_one_share_can_starve_each_other() {
    serving([Some(0), Some(100), Some(900), Some(0)], |os| {
        os.does(use_share(OTHER, 3));
        os.does(use_share(SECOND, 2));
        // Both servers get a message to which nobody waits for an answer.
        os.asks(send(0));
        os.is_running(SERVER);
        os.does(set_priority(SERVER, 25));
        os.does(signal(1));
        os.asks(send(1));
        os.is_running(SECOND);
        os.pass(PERIOD - os.now % PERIOD);
        for _ in some(0..5) {
            let runs = os.runs_for(PERIOD);
            assert_eq!(runs, [(Some(SECOND), 10 * MS), (Some(OTHER), 90 * MS)]);
        }
    });
}
