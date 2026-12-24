//! How programs end, `wait`, and all orders in which programs that belong together can end.

use std::vec;

use protocol::programs::Crash;

use super::*;

fn stop(program: u64) -> Request {
    Request::Stop { program }
}

fn exit(world: &mut World, program: u64, code: u64) {
    let answer = world.ask(program, Request::Exit { code });
    // Nobody but a borrower of the capability can see it.
    assert_eq!(answer, Some(Err(Error::Gone)));
}

/// `init` and a program that may create others.
fn with_creator() -> (World, u64) {
    let mut world = World::new();
    let creator = world.spawn(1, &[(Permission::Connect, "programs")]);
    (world, creator)
}

#[test]
fn wait_says_how_a_program_has_ended() {
    let mut world = World::new();
    let children = [(); 6].map(|()| world.spawn(1, &[]));
    let [exited, stopped, page_fault, crashed, second, _] = children;
    let new = world.child(1);
    exit(&mut world, exited, 42);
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
    let server = world.spawn(1, &names);
    world.ok(server, offer("echo"));
    world.ok(server, connect("other"));
    world.listen_with(server, server);
    let client = world.client("echo");
    world.ok(client, Request::Watch { program: server });
    world.listen_with(client, client);
    world.kept(server, connect_later("none"));
    world.kept(1, wait(server));
    world.fault(server, [6, 0, 0, START]);

    let events = world.answers.events.borrow().clone();
    let (place, watcher) = (2, 3);
    let expected = [
        Event::DestroyThread(place),
        Event::TakeRoot(place),
        Event::Disconnect(place),
        Event::DropNotification(place),
        Event::DestroyObjects(place),
        Event::FreeMemory(place),
        Event::Answer(server),
        Event::Signal(watcher),
        Event::Answer(1),
    ];
    assert_eq!(events, expected);
}

#[test]
fn stop_keeps_an_older_result() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    exit(&mut world, child, 3);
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
            exit(&mut world, other, 1);
            assert_eq!(world.answer_to(1, &wait(wanted)), None);
        } else {
            world.kept(1, wait(wanted));
        }
        exit(&mut world, child, 5);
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
        exit(&mut world, child, 0);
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
    // `init` gets the result now.
    exit(&mut world, child, 9);
    world.ok(1, wait(child));
}

#[test]
fn init_inherits_the_programs_of_an_ended_creator() {
    let (mut world, creator) = with_creator();
    let running = world.spawn(creator, &[]);
    let new = world.child(creator);
    let ended = world.spawn(creator, &[]);
    exit(&mut world, ended, 4);
    exit(&mut world, creator, 0);
    // The new one has disappeared, and nobody gets a result for it.
    assert_eq!(world.refused(1, wait(new)), Error::NotFound);
    assert_eq!(world.memory.limits.len(), 2);
    world.ok(1, wait(ended));
    let result = world.result(1, &wait(ended));
    assert_eq!(result, (ended, Ending::Exited { code: 4 }));
    world.ok(1, stop(running));
    world.ok(1, wait(running));
    world.ok(1, wait(creator));
    assert_eq!(world.refused(1, wait(0)), Error::NotFound);
}

#[test]
fn init_that_waits_gets_an_inherited_result_at_once() {
    let (mut world, creator) = with_creator();
    let ended = world.spawn(creator, &[]);
    exit(&mut world, ended, 4);
    world.kept(1, wait(0));
    exit(&mut world, creator, 0);
    // This one has ended first.
    assert_eq!(world.result(1, &wait(0)).0, ended);
    world.ok(1, wait(0));
    assert_eq!(world.result(1, &wait(0)).0, creator);

    // If it waits for the creator, it gets that one.
    let (mut world, creator) = with_creator();
    let ended = world.spawn(creator, &[]);
    exit(&mut world, ended, 4);
    world.kept(1, wait(creator));
    exit(&mut world, creator, 0);
    assert_eq!(world.result(1, &wait(creator)).0, creator);
}

#[test]
fn an_inherited_result_reaches_init_through_two_ends() {
    let (mut world, first) = with_creator();
    let second = world.spawn(first, &[(Permission::Connect, "programs")]);
    let third = world.spawn(second, &[]);
    world.kept(1, wait(0));
    // The one that waits for any program is `init`, and it is not the creator.
    exit(&mut world, third, 1);
    assert!(world.last.keys().eq([&third]));
    exit(&mut world, second, 2);
    assert_eq!(world.result(1, &wait(0)).0, third);
    world.kept(1, wait(0));
    exit(&mut world, first, 3);
    assert_eq!(world.result(1, &wait(0)).0, second);
}

#[test]
fn a_borrowed_capability_ends_its_owner() {
    // The caller of `exit` is another program with the number of this one.
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    exit(&mut world, child, 0);
    assert_eq!(world.machine.threads.len(), 1);
}

#[test]
fn everything_ends_with_init() {
    let crash = [14, 8, 4, 0x1_2345];
    for how in 0..3 {
        let mut world = World::new();
        let creator = world.spawn(1, &[(Permission::Connect, "programs")]);
        world.child(creator);
        let ended = world.spawn(creator, &[]);
        exit(&mut world, ended, 0);
        world.server("echo");
        let client = world.client("echo");
        world.listen_with(client, client);
        let waiting = world.spawn(1, &[(Permission::Connect, "none")]);
        world.kept(waiting, connect_later("none"));
        assert!(!world.programs.is_over());

        assert_eq!(world.programs.init_ending(), None);
        let ending = match how {
            0 => {
                exit(&mut world, 1, 7);
                Ending::Exited { code: 7 }
            }
            1 => {
                // Another program asks in the name of `init`.
                let running = world.spawn(creator, &[]);
                world.kept(creator, wait(running));
                world.kept(1, wait(0));
                world.fault(1, crash);
                assert_eq!(world.answer_to(1, &wait(0)), Some(Err(Error::Gone)));
                let answer = world.answer_to(creator, &wait(running));
                assert_eq!(answer, Some(Err(Error::Gone)));
                Ending::Crashed(Crash::new(14, 8, 0x1_2345).unwrap())
            }
            _ => {
                world.fault(1, [6, 0, 0, 0x1_2345]);
                Ending::Crashed(Crash::new(6, 0, 0x1_2345).unwrap())
            }
        };
        assert_eq!(world.programs.init_ending(), Some(ending));
        // The root program writes that, and not the library.
        assert_eq!(world.machine.printed, "");
        assert!(world.programs.is_over());
        assert!(world.answers.open.is_empty());
        let answer = world.answer_to(waiting, &connect_later("none"));
        assert_eq!(answer, Some(Err(Error::Gone)));
        // `check` has seen that nothing else is left.
        assert!(world.machine.threads.is_empty());
        assert_eq!(world.memory.free, PAGES);
        for program in 1..world.programs.next_number {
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
        // A creator with a server and a client, and a watcher that knows both.
        let mut world = World::new();
        let creator = world.spawn(
            1,
            &[
                (Permission::Connect, "programs"),
                (Permission::ConnectAndOffer, "echo"),
                (Permission::ConnectAndOffer, "watcher"),
            ],
        );
        let watcher = world.server("watcher");
        let server = world.spawn(
            creator,
            &[
                (Permission::Offer, "echo"),
                (Permission::Connect, "watcher"),
            ],
        );
        world.ok(server, offer("echo"));
        let client = world.spawn(
            creator,
            &[
                (Permission::Connect, "echo"),
                (Permission::Connect, "watcher"),
            ],
        );
        for (program, text) in [(client, "echo"), (client, "watcher"), (server, "watcher")] {
            world.ok(program, connect(text));
        }
        let child = world.spawn(creator, &[]);
        let heard = world.listen_with(watcher, watcher);
        for program in [server, client] {
            world.ok(watcher, Request::Watch { program });
        }
        world.ok(client, Request::Watch { program: server });
        world.ok(server, Request::Watch { program: client });
        world.kept(creator, wait(0));
        world.kept(1, wait(0));

        let programs = [creator, watcher, server, client, child];
        let mut living: BTreeSet<u64> = programs.into();
        let mut results = vec![];
        let mut news = vec![];
        for role in order {
            let program = programs[*role];
            let creator_waits = living.contains(&creator) && world.answers.open.contains(&creator);
            let is_child = [server, client, child].contains(&program);
            world.fault(program, [6, 0, 0, START]);
            living.remove(&program);

            // The watcher hears of both, as long as it lives.
            let is_watched = [server, client].contains(&program);
            if is_watched && living.contains(&watcher) {
                assert_eq!(world.machine.signals, [heard]);
                news.push(program);
            } else {
                assert!(world.machine.signals.is_empty());
            }
            // The creator gets the result, or `init` after its end.
            if is_child && creator_waits {
                assert_eq!(world.result(creator, &wait(0)).0, program);
                assert_eq!(world.answer_to(1, &wait(0)), None);
                results.push(program);
            } else if let Some(answer) = world.answer_to(1, &wait(0)) {
                answer.unwrap();
                results.push(world.result(1, &wait(0)).0);
            }
            if program == creator && creator_waits {
                let answer = world.answer_to(creator, &wait(0));
                assert_eq!(answer, Some(Err(Error::Gone)));
            }
            if living.contains(&watcher) {
                assert_eq!(world.news(watcher), std::mem::take(&mut news));
            }
            for (other, partner) in [(server, client), (client, server)] {
                if program == partner && living.contains(&other) {
                    assert_eq!(world.news(other), [partner]);
                }
            }
        }
        // `init` gets the rest. Every program has given one result.
        while let Some(Ok(_)) = world.ask(1, wait(0)) {
            assert!(results.len() < ROLES, "a result comes twice");
            results.push(world.result(1, &wait(0)).0);
        }
        results.sort_unstable();
        let mut all = programs.to_vec();
        all.sort_unstable();
        assert_eq!(results, all, "{order:?}");
        assert_eq!(world.machine.threads.len(), 1);
        assert_eq!(world.programs.table.iter().count(), 1);
    });
    assert_eq!(orders, 120);
}
