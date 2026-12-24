//! How limits are taken out of each other, and what counts for whom.

use std::vec;

use protocol::memory::{Access, Address, Pages, Place, Range, SharedAccess};

use super::*;

fn map(pages: u64) -> MemoryRequest {
    MemoryRequest::Map {
        place: Place::Any(Pages::new(pages).unwrap()),
        access: Access::ReadWrite,
    }
}

/// What a program can still use or give away.
fn left(world: &mut World, program: u64) -> u64 {
    let [used, limit, ..] = world.memory(program, MemoryRequest::Usage).unwrap();
    limit - used
}

#[test]
fn the_example_of_the_page() {
    let mut world = World::in_steps();
    let first = world.spawn_with(1, 2000);
    assert_eq!(world.usage(first), (80, 0));
    let second = world.spawn_with(first, 1000);
    assert_eq!(world.usage(first), (1080, 1000));
    assert_eq!(world.usage(second), (80, 0));
    let third = world.spawn_with(second, 600);
    // What the third one has counts already.
    assert_eq!(world.usage(first), (1080, 1000));
    assert_eq!(world.usage(second), (680, 600));
    assert_eq!(world.usage(third), (80, 0));

    world.exit(second, 0);
    // Until both are gone.
    while world.seen().memory.contains(&second) || world.seen().memory.contains(&third) {
        assert_eq!(world.usage(first), (1080, 1000));
        world.step();
    }
    world.settle();
    assert_eq!(world.usage(first), (160, 80));
    world.ok(first, wait(0));
    assert_eq!(world.result(first, &wait(0)).0, second);
    assert_eq!(world.usage(first), (80, 0));
}

#[test]
fn a_limit_counts_from_create_on_and_not_from_begin() {
    let mut world = World::new();
    let child = world.child_with(1, 500);
    assert_eq!(world.usage(1), (INIT_PAGES + 500, 500));
    world.ok(1, begin(child));
    // What it uses changes nothing for its creator.
    world.memory(child, map(200)).unwrap();
    assert_eq!(world.usage(1), (INIT_PAGES + 500, 500));
    assert_eq!(world.usage(child).1, 0);
    // One that never ran leaves a result too.
    let new = world.child_with(1, 200);
    world.ok(1, stop(new));
    assert_eq!(world.usage(1), (INIT_PAGES + 580, 580));
    world.ok(1, wait(new));
    assert_eq!(world.usage(1), (INIT_PAGES + 500, 500));
}

#[test]
fn a_program_can_give_exactly_what_it_has_left() {
    let mut world = World::new();
    let creator = world.spawn_with(1, 1000);
    // Something of its own: 10 Pages and three PageTables.
    world.memory(creator, map(10)).unwrap();
    assert_eq!(left(&mut world, creator), 904);
    let first = world.child_with(creator, 700);
    assert_eq!(world.refused(creator, create(205, 0)), Error::LimitReached);
    let second = world.child_with(creator, 204);
    assert_eq!(world.usage(creator), (1000, 904));
    // Now it has nothing left, for others and for itself.
    assert_eq!(world.refused(creator, create(80, 0)), Error::LimitReached);
    assert_eq!(world.memory(creator, map(1)), Err(Error::LimitReached));

    // A result needs 80 of the 204.
    world.ok(creator, stop(second));
    assert_eq!(left(&mut world, creator), 124);
    assert_eq!(world.refused(creator, create(125, 0)), Error::LimitReached);
    world.ok(creator, wait(second));
    assert_eq!(left(&mut world, creator), 204);
    let third = world.child_with(creator, 204);
    assert_eq!(world.refused(creator, create(80, 0)), Error::LimitReached);
    assert!(third > second && second > first);
}

#[test]
fn init_can_give_exactly_what_it_has_left() {
    let mut world = World::new();
    let rest = COMPUTER.given - INIT_PAGES;
    assert_eq!(world.refused(1, create(rest + 1, 0)), Error::LimitReached);
    let child = world.child_with(1, rest);
    assert_eq!(world.usage(1), (COMPUTER.given, rest));
    assert_eq!(world.refused(1, create(80, 0)), Error::LimitReached);
    world.ok(1, stop(child));
    world.child_with(1, rest - 80);
}

#[test]
fn its_own_memory_needs_what_is_left() {
    let mut world = World::new();
    let creator = world.spawn_with(1, 200);
    let child = world.child_with(creator, 100);
    // 20 are left: three PageTables and 14 Pages.
    assert_eq!(world.memory(creator, map(15)), Err(Error::LimitReached));
    world.memory(creator, map(14)).unwrap();
    assert_eq!(world.usage(creator), (200, 100));
    world.ok(creator, stop(child));
    world.memory(creator, map(20)).unwrap();
    assert_eq!(world.memory(creator, map(1)), Err(Error::LimitReached));
}

#[test]
fn a_family_never_has_more_than_the_limit_of_its_first_program() {
    let mut world = World::new();
    let first = world.spawn_with(1, 400);
    // Each one gives the next one all that it has.
    let mut family = vec![first];
    let mut limit = 400;
    while limit >= 160 {
        limit -= 80;
        family.push(world.spawn_with(*family.last().unwrap(), limit));
    }
    assert_eq!(family.len(), 5);
    let mut sum = 0;
    for program in &family {
        assert_eq!(world.memory(*program, map(1)), Err(Error::LimitReached));
        assert_eq!(world.refused(*program, create(80, 0)), Error::LimitReached);
        let (used, given) = world.usage(*program);
        sum += used - given;
    }
    assert_eq!(sum, 400);
}

#[test]
fn a_child_can_have_more_than_its_creator_has_in_use() {
    let mut world = World::new();
    let creator = world.spawn_with(1, 1000);
    let child = world.spawn_with(creator, 920);
    for _ in 0..4 {
        world.memory(child, map(200)).unwrap();
    }
    assert_eq!(world.usage(creator), (1000, 920));
}

#[test]
fn many_results_take_everything_until_somebody_asks() {
    let mut world = World::new();
    let creator = world.spawn_with(1, 80 + 5 * 80);
    let children: Vec<u64> = (0..5)
        .map(|_| {
            let child = world.spawn_with(creator, 80);
            world.exit(child, 0);
            child
        })
        .collect();
    assert_eq!(world.usage(creator), (480, 400));
    assert_eq!(world.refused(creator, create(80, 0)), Error::LimitReached);
    for (index, child) in (1..).zip(children) {
        world.ok(creator, wait(child));
        assert_eq!(world.usage(creator), (480 - 80 * index, 400 - 80 * index));
    }
}

/// Makes a client and a server with this limit. The server shares `count` Pages with the
/// client. Returns the world, both programs and the number of the share.
fn with_share(limit: u64, count: u64) -> (World<'static>, u64, u64, u64) {
    let mut world = World::new();
    let server = world.spawn_large(1, 1000, &[(Permission::Offer, "echo")]);
    world.ok(server, offer("echo"));
    let client = world.spawn_large(1, limit, &[(Permission::Connect, "echo")]);
    world.ok(client, connect("echo"));
    let [address, ..] = world.memory(server, map(count)).unwrap();
    let share = MemoryRequest::Share {
        range: Range::new(Address::new(address).unwrap(), Pages::new(count).unwrap()).unwrap(),
        access: SharedAccess::ReadWrite,
        program: client,
    };
    let [share, ..] = world.memory(server, share).unwrap();
    (world, server, client, share)
}

#[test]
fn borrowed_pages_count_2_for_every_127() {
    let cases = [
        (1, 2),
        (126, 2),
        (127, 2),
        (128, 4),
        (254, 4),
        (255, 6),
        (256, 6),
    ];
    for (count, expected) in cases {
        // Exactly enough, with three PageTables, and one less.
        for less in [0, 1] {
            let limit = 80 + 6 + expected - less;
            let (mut world, server, client, share) = with_share(limit, count);
            let before = world.usage(server);
            let request = MemoryRequest::MapShared {
                share,
                address: None,
            };
            let result = world.memory(client, request);
            if less == 1 {
                assert_eq!(result, Err(Error::LimitReached), "{count}");
                assert_eq!(world.usage(client), (80, 0));
            } else {
                assert_eq!(result.unwrap()[1], count);
                assert_eq!(world.usage(client), (limit, 0), "{count}");
            }
            // The Pages count for their owner.
            assert_eq!(world.usage(server), before);
        }
    }
}

#[test]
fn a_share_ends_with_the_family_of_its_owner() {
    let mut world = World::in_steps();
    let creator = world.spawn_large(1, 1000, &[(Permission::ConnectAndOffer, "echo")]);
    let server = world.spawn_large(creator, 200, &[(Permission::Offer, "echo")]);
    world.ok(server, offer("echo"));
    let client = world.client("echo");
    let [address, ..] = world.memory(server, map(1)).unwrap();
    let share = MemoryRequest::Share {
        range: Range::new(Address::new(address).unwrap(), Pages::new(1).unwrap()).unwrap(),
        access: SharedAccess::ReadWrite,
        program: client,
    };
    let [share, ..] = world.memory(server, share).unwrap();
    let request = MemoryRequest::MapShared {
        share,
        address: None,
    };
    let [borrowed, ..] = world.memory(client, request).unwrap();
    world.fault(server, [14, address, 6, START]);
    assert!(world.subject.write(server, address, 77));
    world.fault(client, [14, borrowed, 6, START]);
    assert_eq!(world.subject.read(client, borrowed), Some(77));

    world.ok(1, stop(creator));
    // As long as the memory is there, the client sees the right value or nothing.
    while world.seen().memory.contains(&server) {
        let value = world.subject.read(client, borrowed);
        assert!([Some(77), None].contains(&value));
        world.step();
    }
    assert_eq!(world.subject.read(client, borrowed), None);
    world.settle();
    // The client goes on with a Page of its own, or ends without touching anybody else.
    world.fault(client, [14, borrowed, 6, START]);
    assert_eq!(world.resumed(), [client]);
    assert_eq!(world.subject.read(client, borrowed), Some(0));
}
