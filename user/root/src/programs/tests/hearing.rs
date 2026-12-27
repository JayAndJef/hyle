//! `listen`, `watch`, `unwatch` and `next_gone`.

use protocol::Argument;

use super::*;

const USELESS: Error = Error::InvalidArgument(Argument::Capability);

#[test]
fn listen_signals_once_at_the_start() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    let notification = world.listen_with(child, child);
    assert_eq!(world.signals(), [notification]);
    // Every event gives a signal, and other programs get none. `init` hears twice: because it
    // watches the program, and because it has created it.
    let others = [world.spawn(1, &[]), world.spawn(1, &[])];
    let own = world.listen_with(1, 1);
    for other in others {
        world.ok(1, watch(other));
        world.ok(1, stop(other));
        assert_eq!(world.signals(), [own, own]);
    }
    // Whoever only watches hears once.
    let server = world.server("echo");
    let client = world.client("echo");
    let theirs = world.listen_with(server, server);
    world.ok(server, watch(client));
    world.ok(1, stop(client));
    assert_eq!(world.signals(), [theirs, own]);
}

#[test]
fn listen_needs_something_to_signal() {
    let mut world = World::new();
    assert_eq!(world.listen(1, None), Err(USELESS));
    assert_eq!(world.listen(1, Some(Arrived::Useless)), Err(USELESS));
    assert!(world.seen().kept.is_empty() && world.signals().is_empty());
}

#[test]
fn a_second_listen_replaces_the_first_only_if_it_works() {
    let mut world = World::new();
    let children = [world.spawn(1, &[]), world.spawn(1, &[])];
    for child in children {
        world.ok(1, watch(child));
    }
    let first = world.listen_with(1, 1);
    assert_eq!(world.listen(1, Some(Arrived::Useless)), Err(USELESS));
    assert_eq!(world.listen(1, None), Err(USELESS));
    world.ok(1, stop(children[0]));
    assert_eq!(world.signals(), [first, first]);

    let second = world.listen_with(1, 1);
    assert_eq!(world.signals(), [second]);
    world.ok(1, stop(children[1]));
    assert_eq!(world.signals(), [second, second]);
}

#[test]
fn a_notification_can_be_taken_back() {
    let mut world = World::new();
    let children = [(); 3].map(|()| world.spawn(1, &[]));
    for child in children {
        world.ok(1, watch(child));
    }
    let notification = world.listen_with(1, 1);
    world.subject.take_back(notification);
    world.ok(1, stop(children[0]));
    assert!(world.signals().is_empty() && world.seen().kept.is_empty());
    world.ok(1, stop(children[1]));

    // The programs that it watches stay.
    let notification = world.listen_with(1, 1);
    world.ok(1, stop(children[2]));
    assert_eq!(world.signals(), [notification, notification]);
    assert_eq!(world.news(1), children);
}

#[test]
fn a_notification_of_another_program_ends_with_that_one() {
    let mut world = World::new();
    let lender = world.spawn(1, &[]);
    let child = world.spawn(1, &[]);
    world.listen_with(1, lender);
    world.ok(1, watch(lender));
    world.ok(1, watch(child));
    world.ok(1, stop(lender));
    assert!(world.signals().is_empty());
    world.ok(1, stop(child));
    assert_eq!(world.news(1), [lender, child]);
}

#[test]
fn news_wait_for_a_listener() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    world.ok(1, watch(child));
    world.ok(1, stop(child));
    // Also if its number names nothing any more.
    world.ok(1, wait(child));
    world.listen_with(1, 1);
    assert_eq!(world.news(1), [child]);
    assert_eq!(world.news(1), []);
}

#[test]
fn news_come_in_the_order_of_the_ends() {
    let mut world = World::new();
    let children = [(); 4].map(|()| world.spawn(1, &[]));
    for child in children {
        world.ok(1, watch(child));
        // Asking twice changes nothing.
        assert_eq!(world.ok(1, watch(child)), Answer::Watch);
    }
    let [first, second, third, last] = children;
    world.ok(1, stop(third));
    world.fault(first, [6, 0, 0, START]);
    let program = Some(number(third));
    assert_eq!(world.ok(1, Request::NextGone), Answer::NextGone { program });
    world.exit(second, 0);
    assert_eq!(world.news(1), [first, second]);
    world.ok(1, stop(last));
    assert_eq!(world.news(1), [last]);
}

#[test]
fn only_partners_that_run_can_be_watched() {
    let mut world = World::new();
    let server = world.server("echo");
    let client = world.client("echo");
    let creator = world.spawn_large(1, 500, &[]);
    let child = world.spawn(creator, &[]);
    let new = world.child(creator);
    let ended = world.spawn(creator, &[]);
    world.ok(creator, stop(ended));

    let allowed = [
        (server, client),
        (client, server),
        (creator, child),
        (1, server),
    ];
    for (program, other) in allowed {
        world.ok(program, watch(other));
    }
    let refused = [
        (creator, new),
        (creator, ended),
        (creator, 99),
        (creator, 0),
        (creator, u64::MAX),
        // Its creator, its sibling, and the program itself.
        (child, creator),
        (server, creator),
        (client, creator),
        (server, 1),
        (server, server),
        (1, 1),
        // The child of a child.
        (1, child),
    ];
    for (program, other) in refused {
        let error = world.refused(program, watch(other));
        assert_eq!(error, Error::NotFound, "{program} {other}");
    }
}

#[test]
fn a_client_that_replaces_its_connection_is_still_watched() {
    let mut world = World::new();
    let server = world.server("echo");
    let client = world.client("echo");
    world.ok(server, watch(client));
    world.ok(client, connect("echo"));
    world.ok(1, stop(client));
    assert_eq!(world.news(server), [client]);
}

#[test]
fn a_program_at_a_used_place_is_a_stranger() {
    let mut world = World::new();
    let server = world.server("echo");
    let client = world.client("echo");
    world.ok(server, watch(client));
    world.ok(1, stop(client));
    world.ok(1, wait(client));
    // One of these gets the place of the client, because there are not so many others.
    for _ in 0..COMPUTER.places {
        let next = world.spawn(1, &[]);
        assert_eq!(world.refused(server, watch(next)), Error::NotFound);
        world.ok(1, stop(next));
        assert!(world.signals().is_empty());
        world.ok(1, wait(next));
    }
    assert_eq!(world.news(server), [client]);
}

#[test]
fn unwatch_before_the_end_leaves_nothing_to_hear() {
    let mut world = World::new();
    let children = [world.spawn(1, &[]), world.spawn(1, &[])];
    let own = world.listen_with(1, 1);
    for child in children {
        world.ok(1, watch(child));
    }
    assert_eq!(world.ok(1, unwatch(children[0])), Answer::Unwatch);
    world.ok(1, stop(children[0]));
    // Only the signal for the creator.
    assert_eq!(world.signals(), [own]);
    assert_eq!(world.news(1), []);
    // The other one is still watched.
    world.ok(1, stop(children[1]));
    assert_eq!(world.signals(), [own, own]);
    assert_eq!(world.news(1), [children[1]]);
}

#[test]
fn unwatch_after_the_end_takes_the_news_back() {
    let mut world = World::new();
    let children = [(); 3].map(|()| world.spawn(1, &[]));
    for child in children {
        world.ok(1, watch(child));
        world.ok(1, stop(child));
    }
    // Also if its number names nothing any more.
    world.ok(1, wait(children[1]));
    world.ok(1, unwatch(children[1]));
    // The others keep their order.
    assert_eq!(world.news(1), [children[0], children[2]]);
}

#[test]
fn unwatch_during_the_end_leaves_nothing_to_hear() {
    // After any number of steps.
    for count in 0..12 {
        let mut world = World::in_steps();
        let child = world.spawn(1, &[]);
        world.ok(1, watch(child));
        world.ok(1, stop(child));
        for _ in 0..count {
            world.step();
        }
        world.ok(1, unwatch(child));
        world.settle();
        assert_eq!(world.news(1), [], "{count}");
    }
}

#[test]
fn unwatch_does_not_say_whether_there_is_such_a_program() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let child = world.spawn(creator, &[]);
    let new = world.child(1);
    let before = world.subject.notes();
    for program in [0, 1, creator, child, new, 99, u64::MAX] {
        assert_eq!(world.ok(1, unwatch(program)), Answer::Unwatch);
    }
    assert_eq!(world.subject.notes(), before);
}

#[test]
fn unwatch_makes_room_and_can_be_undone() {
    let mut world = World::new();
    let first = world.spawn(1, &[]);
    world.ok(1, watch(first));
    // 255 others: some that run, and some that have ended.
    let others: Vec<u64> = (0..255)
        .map(|index| {
            let child = world.spawn_with(1, 80);
            world.ok(1, watch(child));
            if index >= 20 {
                world.ok(1, stop(child));
                world.ok(1, wait(child));
            }
            child
        })
        .collect();
    let more = world.spawn(1, &[]);
    for gone in [first, others[0], others[254]] {
        assert_eq!(world.refused(1, watch(more)), Error::LimitReached);
        world.ok(1, unwatch(gone));
        world.ok(1, watch(more));
        world.ok(1, unwatch(more));
        // Twice frees only one.
        world.ok(1, unwatch(more));
        let filler = world.spawn_with(1, 80);
        world.ok(1, watch(filler));
    }
    world.ok(1, stop(first));
    assert!(!world.news(1).contains(&first));
    world.ok(1, watch(more));
    world.ok(1, stop(more));
    assert_eq!(world.news(1), [more]);
}

#[test]
fn unwatch_ends_a_watch_before_and_after_the_end() {
    let mut world = World::new();
    let children = [(); 5].map(|()| world.spawn(1, &[]));
    let [first, second, third, fourth, stranger] = children;
    for child in [first, second, third, fourth] {
        world.ok(1, watch(child));
    }
    assert_eq!(world.ok(1, unwatch(first)), Answer::Unwatch);
    let own = world.listen_with(1, 1);
    world.ok(1, stop(first));
    // Only the signal for the creator.
    assert_eq!(world.signals(), [own]);
    for child in [second, third, fourth] {
        world.ok(1, stop(child));
        assert_eq!(world.signals(), [own, own]);
    }
    // One in the middle of the news.
    world.ok(1, unwatch(third));
    assert_eq!(world.news(1), [second, fourth]);

    // Nothing changes for those that it has asked for already.
    let before = world.subject.notes();
    for program in [0, 1, second, third, stranger, 99, u64::MAX] {
        assert_eq!(world.ok(1, unwatch(program)), Answer::Unwatch);
    }
    assert_eq!(world.subject.notes(), before);
    // It can watch it again.
    world.ok(1, watch(stranger));
    world.ok(1, unwatch(stranger));
    world.ok(1, watch(stranger));
    world.ok(1, stop(stranger));
    assert_eq!(world.news(1), [stranger]);
}

#[test]
fn unwatch_is_only_for_the_caller() {
    let mut world = World::new();
    let server = world.server("echo");
    let client = world.client("echo");
    world.ok(server, watch(client));
    world.ok(1, watch(client));
    world.ok(1, unwatch(client));
    world.ok(1, stop(client));
    assert_eq!(world.news(server), [client]);
    assert_eq!(world.news(1), []);
}
