//! `listen`, `watch` and `next_gone`.

use protocol::Argument;

use super::fake::Arrived;
use super::*;

const USELESS: Error = Error::InvalidArgument(Argument::Capability);

fn watch(program: u64) -> Request {
    Request::Watch { program }
}

fn stop(program: u64) -> Request {
    Request::Stop { program }
}

#[test]
fn listen_signals_once_at_the_start() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    let notification = world.listen_with(child, child);
    assert_eq!(world.machine.signals, [notification]);
    // Every event gives a signal, and other programs get none.
    let others = [world.spawn(1, &[]), world.spawn(1, &[])];
    let own = world.listen_with(1, 1);
    for other in others {
        world.ok(1, watch(other));
        world.ok(1, stop(other));
        assert_eq!(world.machine.signals, [own]);
    }
}

#[test]
fn listen_needs_something_to_signal() {
    let mut world = World::new();
    assert_eq!(world.listen(1, None), Err(USELESS));
    assert_eq!(world.listen(1, Some(Arrived::Useless)), Err(USELESS));
    assert!(world.machine.kept.is_empty() && world.machine.signals.is_empty());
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
    assert_eq!(world.machine.signals, [first]);

    let second = world.listen_with(1, 1);
    assert_eq!(world.machine.signals, [second]);
    world.ok(1, stop(children[1]));
    assert_eq!(world.machine.signals, [second]);
}

#[test]
fn a_notification_can_be_taken_back() {
    let mut world = World::new();
    let children = [(); 3].map(|()| world.spawn(1, &[]));
    for child in children {
        world.ok(1, watch(child));
    }
    let notification = world.listen_with(1, 1);
    world.machine.revoked.insert(notification);
    world.ok(1, stop(children[0]));
    assert!(world.machine.signals.is_empty() && world.machine.kept.is_empty());
    world.ok(1, stop(children[1]));

    // The programs that it watches stay.
    let notification = world.listen_with(1, 1);
    world.ok(1, stop(children[2]));
    assert_eq!(world.machine.signals, [notification]);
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
    assert!(world.machine.signals.is_empty());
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
    assert_eq!(world.ask(second, EXIT), Some(Err(Error::Gone)));
    assert_eq!(world.news(1), [first, second]);
    world.ok(1, stop(last));
    assert_eq!(world.news(1), [last]);
}

#[test]
fn only_partners_that_run_can_be_watched() {
    let mut world = World::new();
    let server = world.server("echo");
    let client = world.client("echo");
    let creator = world.spawn(1, &[(Permission::Connect, "programs")]);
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
fn a_program_can_watch_what_it_has_inherited() {
    let mut world = World::new();
    let creator = world.spawn(1, &[(Permission::Connect, "programs")]);
    let child = world.spawn(creator, &[]);
    world.ok(1, stop(creator));
    world.ok(1, watch(child));
    world.ok(1, stop(child));
    assert_eq!(world.news(1), [child]);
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
    // The new one gets the place of the client.
    let next = world.spawn(1, &[]);
    assert!(world.machine.roots.values().any(|number| *number == next));
    assert_eq!(world.memory.limits.len(), 3);
    assert_eq!(world.refused(server, watch(next)), Error::NotFound);
    world.ok(1, stop(next));
    assert_eq!(world.news(server), [client]);
}
