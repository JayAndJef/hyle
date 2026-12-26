//! Steps of bounded length: at most 64 servers are moved in each entry, and `set_share` can be
//! a long call.

use crate::model::Broken;
use crate::numbers::*;
use crate::os::*;

/// More servers than one entry moves.
const SERVERS: usize = 70;

/// Thread n asks, and Thread n + 70 is its server.
const CALLERS: usize = SERVERS;

/// Has the highest priority, and waits for the interrupt.
const HOG: usize = 2 * SERVERS + 1;

/// Has a higher priority than the hog, if a scene has it at all.
const GUARD: usize = HOG + 1;

/// The share of all clients, and of the hog.
const OF_CLIENTS: u64 = 1;

/// The share of all servers.
const OF_SERVERS: u64 = 2;

/// How many servers have the priority 30. The others have 20. So all have the same one, or
/// there are two.
const LAYOUTS: [usize; 2] = [SERVERS, 40];

fn many_servers(high: usize) -> Scene {
    let mut priorities = vec![35; CALLERS];
    priorities.extend((1..=SERVERS).map(|server| if server <= high { 30 } else { 20 }));
    priorities.push(40);
    let mut scene = scene(&priorities);
    scene.replies = SERVERS;
    scene
}

/// Afterwards all servers have a request and are Ready, and the hog runs. The share of the
/// clients has this amount.
fn give_all_a_request(os: &mut Os, amount: u64) {
    let servers = (1..=SERVERS).map(|server| (CALLERS + server, Some(OF_SERVERS)));
    // The hog waits until all servers wait for messages.
    let threads: Vec<(usize, Option<u64>)> = [(HOG, Some(OF_CLIENTS))]
        .into_iter()
        .chain(servers)
        .collect();
    os.begin(&[(OF_CLIENTS, amount), (OF_SERVERS, 500)], &threads);
    while let Some(current) = os.seen.current {
        os.asks(match current {
            HOG => wait(0),
            server => recv(0, server - CALLERS - 1),
        });
    }
    os.interrupt();
    for caller in 1..=CALLERS {
        os.does(use_share(caller, OF_CLIENTS));
        os.does(start(caller));
    }
    os.asks(wait(0));
    for caller in 1..=CALLERS {
        os.is_running(caller);
        os.asks(call(0));
    }
    os.interrupt();
    os.is_running(HOG);
}

/// Each Thread that runs waits then. Returns all in this order, each with the share that pays
/// for it.
fn retire(os: &mut Os) -> Vec<(usize, u64)> {
    let mut order = Vec::new();
    while let Some(current) = os.seen.current {
        let before = os.used(OF_CLIENTS);
        let paid = os.used(OF_CLIENTS) - before;
        let share = if paid == 1 { OF_CLIENTS } else { OF_SERVERS };
        order.push((current, share));
        os.asks(wait(1));
    }
    order
}

/// The servers from `last` down to `first`, each with the share that pays for it. The queues
/// have this order, because each one that gets its request goes to the front.
fn down(last: usize, first: usize, share: u64) -> Vec<(usize, u64)> {
    { (first..=last).rev() }
        .map(|server| (CALLERS + server, share))
        .collect()
}

/// All servers in the order that they had, when each pays for itself.
fn all_in_order(high: usize) -> Vec<(usize, u64)> {
    let mut order = down(high, 1, OF_SERVERS);
    order.extend(down(SERVERS, high + 1, OF_SERVERS));
    order
}

/// "The kernel moves 64 of them each time it is entered, or all if there are fewer. […] Until
/// it has moved all, it looks again after at most 50 microseconds, whatever runs."
#[test]
#[cfg_attr(miri, ignore = "it needs 141 Threads")]
fn the_kernel_looks_again_until_all_servers_are_moved() {
    for high in LAYOUTS {
        check(&many_servers(high), |os| {
            give_all_a_request(os, 200);
            // The hog uses the share up.
            while os.seen.current == Some(HOG) {
                os.pass_to_deadline();
            }
            // The first one of those that were moved runs. 6 others are left.
            let first = high.min(64);
            os.is_running(CALLERS + first);
            assert!(os.seen.deadline.unwrap() <= os.now + LOOK);
            os.pass_to_deadline();
            assert!(os.seen.deadline.unwrap() > os.now + LOOK);
            // It goes on, so those that were moved later come after it.
            let mut expected = all_in_order(high);
            let running = expected.remove(high - first);
            expected.insert(0, running);
            // The hog is not covered any more, so it comes after all servers.
            expected.push((HOG, OF_CLIENTS));
            assert_eq!(retire(os), expected);
        });
    }
}

/// "In the order that they had", also if the kernel needs several entries. Here no server runs
/// before all are moved, because the guard is woken at the moment when the share is used up. It
/// has a share of its own.
#[test]
#[cfg_attr(miri, ignore = "it needs 142 Threads")]
fn all_servers_keep_their_order_over_several_entries() {
    for high in LAYOUTS {
        let mut scene = many_servers(high);
        scene.threads.push(62);
        check(&scene, |os| {
            give_all_a_request(os, 200);
            os.does(set_share(3, 100));
            os.does(use_share(GUARD, 3));
            os.asks(start(GUARD));
            os.is_running(GUARD);
            os.asks(wait(0));
            os.is_running(HOG);
            // The question itself has cost a tick.
            let left = 200 * PART - os.used(OF_CLIENTS);
            os.pass(left - 1);
            os.is_running(HOG);
            os.interrupt();
            os.is_running(GUARD);
            assert!(os.seen.deadline.unwrap() <= os.now + LOOK, "6 are left");
            os.pass_to_deadline();
            os.is_running(GUARD);
            assert!(os.seen.deadline.unwrap() > os.now + LOOK);
            os.asks(wait(0));
            let mut expected = all_in_order(high);
            expected.push((HOG, OF_CLIENTS));
            assert_eq!(retire(os), expected);
        });
    }
}

/// Takes the share of the clients away with `set_share`, from the hog, which has a share of its
/// own. Returns whether the kernel looks again soon, because servers are left.
fn are_servers_left_after_set_share(os: &mut Os) -> bool {
    give_all_a_request(os, 200);
    os.does(set_share(3, 100));
    os.does(use_share(HOG, 3));
    os.does(set_share(OF_CLIENTS, 0));
    os.is_running(HOG);
    os.seen.deadline.unwrap() <= os.now + LOOK
}

/// `syscalls.md`, `set_share`: "The steps of the call move them." So the limit for each entry
/// does not count, and none is left when the call is done.
#[test]
#[cfg_attr(miri, ignore = "it needs 141 Threads")]
fn set_share_moves_all_servers() {
    for high in LAYOUTS {
        check(&many_servers(high), |os| {
            assert!(!are_servers_left_after_set_share(os));
            os.asks(wait(0));
            assert_eq!(retire(os), all_in_order(high));
        });
    }
}

/// Lets the share of the clients end at the same moment as the period, and returns who runs
/// then and who pays. The kernel looks at the limits once before it begins the next period. So
/// it moves only 64 servers.
fn order_after_one_entry(os: &mut Os) -> Vec<(usize, u64)> {
    // The share lasts for a period in which nobody else runs, and not longer.
    give_all_a_request(os, 1000);
    for _ in 0..2 {
        os.pass(PERIOD - os.now % PERIOD);
        os.is_running(HOG);
    }
    // The share has time again, so there is nothing to look for.
    assert!(os.seen.deadline.unwrap() > os.now + LOOK);
    os.asks(wait(0));
    retire(os)
}

/// What [`order_after_one_entry`] must return. The 6 servers that are left were the first ones
/// of their priority, and are behind the others now.
fn right_order(high: usize) -> Vec<(usize, u64)> {
    let mut order = down(high.min(64), 1, OF_SERVERS);
    order.extend(down(64, high + 1, OF_SERVERS));
    order.extend(down(SERVERS, 65, OF_CLIENTS));
    order
}

/// "It begins with the highest priority, and there with the last one in the queue. […] Those
/// that are still left when the next period begins stay with the client."
#[test]
#[cfg_attr(miri, ignore = "it needs 141 Threads")]
fn servers_that_are_left_stay_with_the_client() {
    for high in LAYOUTS {
        check(&many_servers(high), |os| {
            assert_eq!(order_after_one_entry(os), right_order(high));
        });
    }
}

/// The tests above notice if other servers are moved. The random sequences cannot, because
/// they have too few Threads.
#[test]
#[cfg_attr(miri, ignore = "it does not run the core")]
fn the_wrong_servers_are_noticed() {
    for rule in Broken::OF_MANY {
        let is_noticed = |high| {
            let boot = || Os::boot(&many_servers(high), Subject::Broken(rule, 0), false);
            order_after_one_entry(&mut boot()) != right_order(high)
                || are_servers_left_after_set_share(&mut boot())
        };
        assert!(
            LAYOUTS.into_iter().any(is_noticed),
            "nobody notices {rule:?}"
        );
    }
}

/// "In the order that they had", also if the shares of two clients are used up at the same
/// moment, and their servers take turns in the queue. An unfinished `set_share` leaves servers
/// of share 3, and at the next entry share 1 is used up too.
#[test]
fn servers_of_two_clients_keep_their_order() {
    const BOSS: usize = 13;
    let mut scene = scene(&[35, 35, 35, 35, 35, 35, 20, 20, 20, 20, 20, 20, 40]);
    scene.replies = 6;
    check(&scene, |os| {
        let mut threads = vec![(BOSS, Some(1))];
        threads.extend((7..=12).map(|server| (server, Some(OF_SERVERS))));
        os.begin(&[(1, 200), (OF_SERVERS, 200), (3, 200)], &threads);
        while let Some(current) = os.seen.current {
            os.asks(match current {
                BOSS => wait(0),
                server => recv(0, server - 7),
            });
        }
        os.interrupt();
        for client in 1..=6 {
            os.does(use_share(client, if client % 2 == 1 { 3 } else { 1 }));
            os.does(start(client));
        }
        os.asks(wait(0));
        for client in 1..=6 {
            os.is_running(client);
            os.asks(call(0));
        }
        os.interrupt();
        // The queue is 12, 11, …, 7 now, and those with odd numbers work for share 3. One tick
        // of share 1 is left after the next call.
        let left = 200 * PART - os.used(1);
        os.pass(left - 2);
        assert!(os.asks_with(set_share(3, 200), 1));
        assert!(os.must_repeat(), "one step cannot be enough");
        os.is_running(BOSS);
        os.pass(1);
        let mut order: Vec<usize> = Vec::new();
        for (thread, _) in retire(os) {
            order.extend(Some(thread).filter(|thread| *thread != BOSS));
        }
        // The page does not say how many a run of the call moves. These went to the front
        // first, so all others are in front of them now.
        let is_right = |moved: usize| {
            let (first, others): (Vec<usize>, Vec<usize>) = (7..=12)
                .rev()
                .partition(|server| [7, 9, 11][..moved].contains(server));
            order == [others, first].concat()
        };
        assert!((0..=3).any(is_right), "{order:?}");
    });
}

// `set_share` as a long call.

/// How many Threads use share 5.
const USERS: usize = if cfg!(miri) { 4 } else { 12 };

/// Has no share, and a higher priority than the users of share 5.
const OTHER: usize = USERS + 1;

/// Has a share of its own, waits for the interrupt, and uses `set_share`.
const BOSS: usize = USERS + 2;

/// The boss runs, and has made one short step of `set_share` for share 5.
fn with_an_unfinished_call(amount: u64, test: impl Fn(&mut Os)) {
    let mut priorities = vec![20; USERS];
    priorities.extend([30, 40]);
    check(&scene(&priorities), |os| {
        let mut threads = vec![(OTHER, None), (BOSS, Some(6))];
        threads.extend((1..=USERS).map(|user| (user, Some(5))));
        os.begin(&[(5, 500), (6, 100)], &threads);
        os.is_running(BOSS);
        assert!(os.asks_with(set_share(5, amount), 1));
        assert!(os.must_repeat(), "one step cannot be enough");
        test(os);
    });
}

/// "From its first step on, the share has the amount 0, and it has its new amount after the
/// last one. If the caller does not finish it, the amount stays 0."
#[test]
fn an_unfinished_set_share_leaves_the_amount_0() {
    with_an_unfinished_call(500, |os| {
        os.asks(wait(0));
        // Nobody is covered, also not in the next periods.
        assert_eq!(os.runs_for(2 * PERIOD), [(Some(OTHER), 2 * PERIOD)]);
    });
}

/// "And the next `set_share` goes on with the work. A Thread that gets the share between two
/// steps loses it again."
#[test]
fn the_next_set_share_finishes_the_work() {
    with_an_unfinished_call(500, |os| {
        os.does(use_share(1, 5));
        // Another amount makes it another call.
        let mut runs = 1;
        while runs == 1 || os.must_repeat() {
            os.asks_with(set_share(5, 1000), 3);
            runs += 1;
        }
        assert_eq!(os.register(FORMAT.number), 0);
        os.does(use_share(1, 5));
        assert_eq!(os.used(5), 0);
        os.asks(wait(0));
        os.pass(PERIOD - os.now % PERIOD);
        // Only Thread 1 uses the share now, and it has the new amount.
        os.is_running(1);
        assert_eq!(os.runs_for(PERIOD), [(Some(1), PERIOD)]);
        os.asks(wait(0));
        os.is_running(OTHER);
    });
}

/// "From its first step on, […] all Threads that used it have lost it." So if one of them
/// calls, no share is noted, and the server is the client of the next one.
#[test]
fn all_threads_lose_the_share_with_the_first_step() {
    const SERVER: usize = USERS + 1;
    const SECOND: usize = USERS + 3;
    let mut priorities = vec![20; USERS];
    priorities.extend([30, 40, 30]);
    check(&scene(&priorities), |os| {
        let mut threads = vec![(BOSS, Some(6)), (SERVER, Some(2)), (SECOND, Some(3))];
        threads.extend((1..=USERS).map(|user| (user, Some(5))));
        os.begin(&[(2, 100), (3, 100), (5, 500), (6, 100)], &threads);
        while let Some(server @ (SERVER | BOSS | SECOND)) = os.seen.current {
            os.asks(match server {
                BOSS => wait(0),
                SERVER => recv(0, 0),
                _ => recv(1, 1),
            });
        }
        os.interrupt();
        os.is_running(BOSS);
        assert!(os.asks_with(set_share(5, 500), 1));
        assert!(os.must_repeat());
        os.asks(wait(0));
        os.asks(call(0));
        os.is_running(SERVER);
        os.asks(call(1));
        os.is_running(SECOND);
        let before = os.used(2);
        os.pass(2);
        assert_eq!(os.used(2) - before, 3, "the first server pays");
    });
}

/// "Between two steps, `time_used` returns 0", also if a Thread has got the share and runs.
/// Afterwards the share "has used no time".
#[test]
fn time_used_returns_0_between_two_steps() {
    with_an_unfinished_call(500, |os| {
        os.does(use_share(BOSS, 5));
        // Nobody is covered now, and the boss has the highest priority.
        os.pass(MS);
        assert_eq!(os.used(5), 0);
        loop {
            os.asks_with(set_share(5, 500), 3);
            os.is_running(BOSS);
            if !os.must_repeat() {
                break;
            }
        }
        assert_eq!(os.used(5), 0);
    });
}

/// A Thread that is not Ready loses the share like the others.
#[test]
fn a_waiting_and_a_stopped_thread_lose_the_share_too() {
    check(&scene(&[10, 10, 20]), |os| {
        os.begin(&[(5, 500)], &[(3, None), (1, Some(5)), (2, Some(5))]);
        os.is_running(1);
        os.does(stop(2));
        os.asks(wait(0));
        os.is_running(3);
        os.does(set_share(5, 500));
        os.interrupt();
        os.does(start(2));
        assert_eq!(os.runs_for(PERIOD), [(Some(3), PERIOD)]);
    });
}

/// "Ready Threads that lose the share go to the back of their queues, in the order that they
/// had, unless a client pays for them." The exception has a test in `requests`.
#[test]
fn ready_threads_that_lose_the_share_go_to_the_back() {
    check(&scene(&[20, 20, 20, 20, 40]), |os| {
        let shares = [(4, 100), (5, 100), (6, 100)];
        let threads = [(5, 4), (1, 5), (2, 6), (3, 5), (4, 6)];
        os.begin(
            &shares,
            &threads.map(|(thread, share)| (thread, Some(share))),
        );
        os.is_running(5);
        os.does(set_share(5, 0));
        // Then nobody of them is covered.
        os.does(set_share(6, 0));
        // The first call has made the order 2, 4, 1, 3, and the second one makes it 1, 3, 2, 4.
        os.asks(wait(0));
        let turns = [1, 3, 2, 4, 1].map(|thread| (Some(thread), TURN));
        assert_eq!(os.runs_for(5 * TURN), turns);
    });
}
