//! How programs end, `wait`, and all orders in which programs that belong together can end.

use std::vec;

use protocol::programs::Crash;

use super::*;

/// `init` and a program with enough for four others.
fn with_creator() -> (World<'static>, u64) {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    (world, creator)
}

#[test]
fn wait_says_how_a_program_has_ended() {
    let mut world = World::new();
    let children = [(); 6].map(|()| world.spawn(1, &[]));
    let [exited, stopped, page_fault, crashed, second, _] = children;
    let new = world.child(1);
    world.exit(exited, 42);
    world.ok(1, stop(stopped));
    world.fault(page_fault, [14, 8, 4, 0x1_2345]);
    // The address counts only for a page fault.
    world.fault(crashed, [0, 9, 9, 0x1_2346]);
    world.fault(second, [19, 0, 0, 0]);
    world.ok(1, stop(new));

    let crash = |fault, address, instruction| {
        Ending::Crashed(Crash::new(fault, address, instruction).unwrap())
    };
    let results = [
        (exited, Ending::Exited { code: 42 }, [0, 42, 0]),
        (stopped, Ending::Stopped, [1, 0, 0]),
        (page_fault, crash(14, 8, 0x1_2345), [0xe02, 8, 0x1_2345]),
        (crashed, crash(0, 0, 0x1_2346), [2, 0, 0x1_2346]),
        (second, crash(19, 0, 0), [0x1302, 0, 0]),
        (new, Ending::Stopped, [1, 0, 0]),
    ];
    for (child, ending, words) in results {
        world.ok(1, wait(child));
        assert_eq!(world.result(1, &wait(child)), (child, ending));
        assert_eq!(world.last[&1].0.words[1..], words);
        // The number names nothing any more.
        assert_eq!(world.refused(1, wait(child)), Error::NotFound);
        assert_eq!(world.refused(1, stop(child)), Error::NotFound);
    }
}

#[test]
fn everything_is_taken_back_in_order() {
    let mut world = World::new();
    world.server("other");
    let names = [
        (Permission::Offer, "echo"),
        (Permission::Connect, "other"),
        (Permission::Connect, "none"),
    ];
    let before = world.seen().free;
    let server = world.spawn(1, &names);
    world.ok(server, offer("echo"));
    world.ok(server, connect("other"));
    world.listen_with(server, server);
    let with_server = world.seen().free;
    let client = world.client("echo");
    let client_pages = with_server - world.seen().free;
    world.ok(client, watch(server));
    let heard = world.listen_with(client, client);
    world.kept(server, connect_later("none"));
    world.kept(1, wait(server));
    world.crash(server);

    // The order of the page. It leaves open what comes first among the capabilities.
    let gone = Error::Gone.encode();
    let result = world.last[&1];
    let expected = [
        Event::StopThread(server),
        Event::Answer(server, gone, None),
        Event::TakeRoot(server),
        Event::DropNotification(server),
        Event::Disconnect(server),
        Event::DestroyObjects(server),
        Event::FreeMemory(server),
        Event::Signal {
            program: client,
            notification: heard,
        },
        Event::Answer(1, result.0, result.1),
    ];
    assert_eq!(world.events, expected);
    let answer = world.answer_to(server, &connect_later("none"));
    assert_eq!(answer, Some(Err(Error::Gone)));
    assert_eq!(world.result(1, &wait(server)).0, server);
    assert!(world.seen().has_nothing_of(server));
    assert_eq!(world.seen().free, before - client_pages);
}

#[test]
fn stop_keeps_an_older_result() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    world.exit(child, 3);
    assert_eq!(world.ok(1, stop(child)), Answer::Stop);
    world.ok(1, wait(child));
    let result = world.result(1, &wait(child));
    assert_eq!(result, (child, Ending::Exited { code: 3 }));
}

#[test]
fn wait_for_a_program_that_runs_is_answered_at_its_end() {
    for wanted in [0, 2] {
        let mut world = World::new();
        let (child, other) = (world.spawn(1, &[]), world.spawn(1, &[]));
        assert_eq!(child, 2);
        if wanted != 0 {
            // The end of another one does not count.
            world.kept(1, wait(wanted));
            world.exit(other, 1);
            assert_eq!(world.answer_to(1, &wait(wanted)), None);
        } else {
            world.kept(1, wait(wanted));
        }
        world.exit(child, 5);
        let result = world.result(1, &wait(wanted));
        assert_eq!(result, (child, Ending::Exited { code: 5 }));
        assert_eq!(world.refused(1, wait(child)), Error::NotFound);
    }
}

#[test]
fn wait_for_any_returns_the_first_end_first() {
    let mut world = World::new();
    let [first, second, third] = [(); 3].map(|()| world.spawn(1, &[]));
    for child in [third, first, second] {
        world.exit(child, 0);
    }
    for child in [third, first, second] {
        world.ok(1, wait(0));
        assert_eq!(world.result(1, &wait(0)).0, child);
    }
    assert_eq!(world.refused(1, wait(0)), Error::NotFound);
}

#[test]
fn wait_does_not_wait_for_new_programs() {
    let mut world = World::new();
    assert_eq!(world.refused(1, wait(0)), Error::NotFound);
    let new = world.child(1);
    assert_eq!(world.refused(1, wait(0)), Error::NotFound);
    assert_eq!(world.refused(1, wait(new)), Error::NotAllowed);
    world.ok(1, begin(new));
    world.kept(1, wait(0));
}

#[test]
fn a_program_that_waits_can_end() {
    let (mut world, creator) = with_creator();
    let child = world.spawn(creator, &[]);
    world.kept(creator, wait(child));
    world.ok(1, stop(creator));
    let answer = world.answer_to(creator, &wait(child));
    assert_eq!(answer, Some(Err(Error::Gone)));
    // The child ends with it, and nobody gets a result for that.
    assert!(!world.seen().threads.contains_key(&child));
    assert_eq!(world.refused(1, wait(child)), Error::NotFound);
    world.ok(1, wait(creator));
    assert_eq!(world.result(1, &wait(creator)), (creator, Ending::Stopped));
    assert_eq!(world.refused(1, wait(0)), Error::NotFound);
}

#[test]
fn a_family_ends_with_its_first_program() {
    let (mut world, creator) = with_creator();
    let running = world.spawn(creator, &[]);
    let new = world.child(creator);
    let ended = world.spawn(creator, &[]);
    world.exit(ended, 4);
    world.kept(1, wait(0));
    world.exit(creator, 0);
    // There is only one result, and only the place of that one is still used.
    let result = world.result(1, &wait(0));
    assert_eq!(result, (creator, Ending::Exited { code: 0 }));
    for program in [running, new, ended, creator] {
        assert_eq!(world.refused(1, wait(program)), Error::NotFound);
    }
    assert_eq!(world.refused(1, wait(0)), Error::NotFound);
    assert!(world.seen().memory.iter().eq([&1]));
    assert_eq!(world.usage(1), (INIT_PAGES, 0));
}

#[test]
fn a_borrowed_capability_ends_its_owner() {
    // The caller of `exit` is another program with the number of this one.
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    world.exit(child, 0);
    assert!(world.seen().threads.keys().eq([&1]));
}

#[test]
fn everything_ends_with_init() {
    let crash = [14, 8, 4, 0x1_2345];
    // With single steps, and with all of them at once, as the root program does it.
    for (how, at_once) in [0, 1, 2]
        .into_iter()
        .flat_map(|how| [(how, false), (how, true)])
    {
        let mut world = World::in_steps();
        let creator = world.spawn_large(1, 500, &[]);
        world.child(creator);
        let ended = world.spawn(creator, &[]);
        world.exit(ended, 0);
        world.settle();
        world.server("echo");
        let client = world.client("echo");
        world.listen_with(client, client);
        let waiting = world.spawn(1, &[(Permission::Connect, "none")]);
        world.kept(waiting, connect_later("none"));
        assert_eq!(world.subject.init_ending(), None);
        let ending = match how {
            0 => {
                world.exit(1, 7);
                Ending::Exited { code: 7 }
            }
            1 => {
                // Another program asks in the name of `init`.
                let running = world.spawn(creator, &[]);
                world.kept(creator, wait(running));
                world.kept(1, wait(0));
                world.fault(1, crash);
                assert_eq!(world.answer_to(1, &wait(0)), Some(Err(Error::Gone)));
                world.finish_steps();
                let answer = world.answer_to(creator, &wait(running));
                assert_eq!(answer, Some(Err(Error::Gone)));
                Ending::Crashed(Crash::new(14, 8, 0x1_2345).unwrap())
            }
            _ => {
                world.fault(1, [6, 0, 0, 0x1_2345]);
                Ending::Crashed(Crash::new(6, 0, 0x1_2345).unwrap())
            }
        };
        // This is known at once.
        assert_eq!(world.subject.init_ending(), Some(ending));
        if at_once {
            assert_eq!(world.subject.end_all(), Some(ending));
            world.take_events();
        }
        world.finish_steps();
        assert_eq!(world.subject.init_ending(), Some(ending));
        assert!(world.open.is_empty());
        let answer = world.answer_to(waiting, &connect_later("none"));
        assert_eq!(answer, Some(Err(Error::Gone)));
        // `check` has seen that nothing else is left.
        assert!(world.seen().threads.is_empty());
        assert_eq!(world.seen().free, COMPUTER.pages);
        for program in 1..12 {
            let answer = world.ask(program, Request::NextGone);
            assert_eq!(answer, Some(Err(Error::Gone)));
        }
    }
}

/// Who is who in the test of all orders.
const ROLES: usize = 5;

/// Calls `action` with every order of the numbers below `ROLES`.
fn all_orders(action: &mut impl FnMut(&[usize])) {
    fn extend(order: &mut Vec<usize>, action: &mut impl FnMut(&[usize])) {
        if order.len() == ROLES {
            action(order);
        }
        for next in 0..ROLES {
            if !order.contains(&next) {
                order.push(next);
                extend(order, action);
                order.pop();
            }
        }
    }
    extend(&mut vec![], action);
}

#[test]
fn programs_can_end_in_every_order() {
    let mut orders = 0;
    all_orders(&mut |order| {
        orders += 1;
        // A creator with a server, a client and another child, and a watcher that knows two
        // of them.
        let mut world = World::new();
        let names = [
            (Permission::ConnectAndOffer, "echo"),
            (Permission::ConnectAndOffer, "watcher"),
        ];
        let creator = world.spawn_large(1, 500, &names);
        let watcher = world.server("watcher");
        let names = [
            (Permission::Offer, "echo"),
            (Permission::Connect, "watcher"),
        ];
        let server = world.spawn(creator, &names);
        world.ok(server, offer("echo"));
        let names = [
            (Permission::Connect, "echo"),
            (Permission::Connect, "watcher"),
        ];
        let client = world.spawn(creator, &names);
        for (program, text) in [(client, "echo"), (client, "watcher"), (server, "watcher")] {
            world.ok(program, connect(text));
        }
        let child = world.spawn(creator, &[]);
        let heard = world.listen_with(watcher, watcher);
        for program in [server, client] {
            world.ok(watcher, watch(program));
        }
        world.ok(client, watch(server));
        world.ok(server, watch(client));
        world.kept(creator, wait(0));
        world.kept(1, wait(0));

        let programs = [creator, watcher, server, client, child];
        let mut living: BTreeSet<u64> = programs.into();
        let mut results = vec![];
        for role in order {
            let program = programs[*role];
            if !living.contains(&program) {
                // It has ended with its creator.
                world.crash(program);
                assert!(world.events.is_empty());
                assert_eq!(world.refused(1, stop(program)), Error::NotFound);
                continue;
            }
            let creator_waits = living.contains(&creator) && world.open.contains(&creator);
            let is_child = [server, client, child].contains(&program);
            let mut ends = BTreeSet::from([program]);
            if program == creator {
                ends.extend(
                    [server, client, child]
                        .into_iter()
                        .filter(|p| living.contains(p)),
                );
            }
            world.crash(program);
            living.retain(|program| !ends.contains(program));
            assert!(world.stopped().into_iter().collect::<BTreeSet<_>>() == ends);

            // The watcher hears of both, as long as it lives.
            let signals = world.signals();
            let mut watched = ends.clone();
            watched.retain(|program| [server, client].contains(program));
            if living.contains(&watcher) && !watched.is_empty() {
                assert_eq!(signals, vec![heard; watched.len()]);
            } else {
                assert!(signals.is_empty());
            }
            // The creator gets the result of a child, and nobody after its end.
            if is_child && creator_waits {
                assert_eq!(world.result(creator, &wait(0)).0, program);
                assert_eq!(world.answer_to(1, &wait(0)), None);
            } else if !is_child && results.is_empty() {
                results.push(world.result(1, &wait(0)).0);
            } else {
                assert_eq!(world.answer_to(1, &wait(0)), None);
            }
            if program == creator && creator_waits {
                let answer = world.answer_to(creator, &wait(0));
                assert_eq!(answer, Some(Err(Error::Gone)));
            }
            if living.contains(&watcher) {
                let news: BTreeSet<u64> = world.news(watcher).into_iter().collect();
                assert_eq!(news, watched);
            }
            for (other, partner) in [(server, client), (client, server)] {
                if program == partner && living.contains(&other) {
                    assert_eq!(world.news(other), [partner]);
                }
            }
        }
        // `init` gets one result for each of its two children.
        while let Some(Ok(_)) = world.ask(1, wait(0)) {
            assert!(results.len() < 2, "a result comes twice");
            results.push(world.result(1, &wait(0)).0);
        }
        results.sort_unstable();
        let mut all = [creator, watcher];
        all.sort_unstable();
        assert_eq!(results, all, "{order:?}");
        assert!(world.seen().memory.iter().eq([&1]));
        assert_eq!(world.usage(1), (INIT_PAGES, 0));
    });
    assert_eq!(orders, 120);
}
