//! `create`, `fill`, `allow` and `begin`, and what a program starts with.

use std::{format, vec};

use protocol::Argument;
use protocol::memory::{Access, Address, Pages, Place, Range, STACK_END};
use protocol::programs::{FillRange, SourceAddress};

use super::subject::Thread;
use super::*;

fn invalid(argument: Argument) -> Error {
    Error::InvalidArgument(argument)
}

/// Sends any words as an operation, and returns the error.
fn error(world: &mut World, program: u64, operation: u64, words: [u64; 4]) -> Option<Error> {
    let before = (world.subject.notes(), world.seen());
    let error = Error::decode(&world.send(program, 0x2_0000 + operation, words));
    let after = (world.subject.notes(), world.seen());
    assert!(error.is_none() || before == after, "it changes something");
    error
}

fn fill(program: u64, source: u64) -> Request {
    let range = Range::new(Address::new(0x40_0000).unwrap(), Pages::new(2).unwrap());
    Request::Fill {
        program,
        target: FillRange::new(range.unwrap()).unwrap(),
        source: SourceAddress::new(source).unwrap(),
        access: Access::ReadExecute,
    }
}

/// What a Thread is after `create`.
fn new_thread(priority: u64, avx512: bool) -> Thread {
    Thread {
        priority,
        avx512,
        started: None,
        share: None,
        is_untrusted: false,
    }
}

#[test]
fn init_starts_with_the_archive_and_all_ram() {
    let computer = Computer {
        avx512: true,
        ..computer(1000, 2000)
    };
    let mut world = World::empty(computer);
    let subject = &mut world.subject;
    assert_eq!(subject.begin_init(START, ARCHIVE), Err(Error::NotAllowed));
    subject.create_init(2000, ARCHIVE).unwrap();
    let again = subject.create_init(2000, ARCHIVE);
    assert_eq!(again, Err(Error::AlreadyExists));
    assert_eq!(subject.init_ending(), None);
    world.check(true);
    assert_eq!(world.seen().threads[&1], new_thread(62, false));

    let subject = &mut world.subject;
    subject.begin_init(START, ARCHIVE).unwrap();
    assert_eq!(subject.begin_init(START, ARCHIVE), Err(Error::NotAllowed));
    world.check(true);
    let started = world.seen().threads[&1].started;
    assert_eq!(started, Some((START, STACK_END, ARCHIVE)));
    // 0x2001 bytes need 3 Pages, and three PageTables.
    let usage = world.memory(1, MemoryRequest::Usage);
    assert_eq!(usage, Ok([INIT_PAGES, 2000, 0, 0]));
}

#[test]
fn init_that_cannot_be_made_leaves_nothing() {
    let cases = [
        (76, ARCHIVE, Error::OutOfMemory),
        (1000, 1_000_000 * 4096, Error::LimitReached),
        (1000, u64::MAX, Error::LimitReached),
    ];
    for (free, archive, error) in cases {
        let mut world = World::empty(computer(free, 1000));
        let before = world.seen();
        assert_eq!(world.subject.create_init(1000, archive), Err(error));
        world.check(true);
        assert_eq!(world.seen(), before);
        assert!(before.threads.is_empty() && before.memory.is_empty());
    }
}

#[test]
fn a_new_program_does_not_run_and_has_what_the_page_says() {
    let mut world = World::on(Computer {
        avx512: true,
        ..COMPUTER
    });
    let request = Request::Create {
        limit: Limit::new(90).unwrap(),
        priority: Priority::new(5).unwrap(),
        avx512: true,
    };
    let program = number(2);
    assert_eq!(world.ok(1, request), Answer::Create { program });
    // `check` has seen that its number is the badge of the Endpoint in slot 1.
    let seen = world.seen();
    assert!(seen.roots.contains(&2) && !seen.ports.contains_key(&2));
    assert!(!seen.interrupts.contains_key(&2));
    assert_eq!(seen.threads[&2], new_thread(5, true));

    world.ok(1, begin(2));
    let started = world.seen().threads[&2].started;
    assert_eq!(started, Some((START, STACK_END, 7)));
    assert!(STACK_END.is_multiple_of(16));
    let usage = world.memory(2, MemoryRequest::Usage);
    assert_eq!(usage, Ok([80, 90, 0, 0]));
}

#[test]
fn create_has_its_errors_in_order() {
    // Its limit is large, so the RAM runs out first.
    let mut world = World::on(computer(800, 100 * 80));
    let creator = world.spawn_large(1, 200, &[]);
    let mut others = vec![];
    while world.subject.seen().free >= 80 {
        match world.ask(1, create(80, 0)) {
            Some(Ok(Answer::Create { program })) => others.push(program.get()),
            other => {
                // With 84, it would have worked.
                assert_eq!(other, Some(Err(Error::OutOfMemory)));
                assert!(world.seen().free < 84);
                break;
            }
        }
    }
    // Each line has all later mistakes too.
    let cases = [
        ([79, 63, 2, 0], invalid(Argument::Word1)),
        ([80, 63, 2, 0], invalid(Argument::Word2)),
        ([80, 62, 2, 0], invalid(Argument::Word3)),
        ([121, 11, 1, 0], Error::NotAllowed),
        ([121, 10, 1, 0], Error::NotFound),
        ([121, 10, 0, 0], Error::LimitReached),
        ([u64::MAX, 10, 0, 0], Error::LimitReached),
        ([120, 10, 0, 0], Error::OutOfMemory),
    ];
    for (words, expected) in cases {
        assert_eq!(
            error(&mut world, creator, 16, words),
            Some(expected),
            "{words:?}"
        );
    }
    // A program that ends makes room, and no number was lost.
    let last = *others.last().unwrap();
    world.ok(1, stop(others[0]));
    assert_eq!(world.child_with(creator, 120), last + 1);
}

#[test]
fn every_program_can_create_others() {
    let mut world = World::new();
    // It may use and offer nothing.
    let creator = world.spawn_large(1, 300, &[]);
    let child = world.spawn_with(creator, 200);
    assert_eq!(world.usage(creator), (280, 200));
    assert_eq!(world.usage(child), (80, 0));
}

/// A range of Pages at this address.
fn range(address: u64, pages: u64) -> Range {
    Range::new(Address::new(address).unwrap(), Pages::new(pages).unwrap()).unwrap()
}

#[test]
fn fill_goes_from_the_creator_to_its_new_program() {
    let mut world = World::new();
    let map = MemoryRequest::Map {
        place: Place::At(range(0x2_0000, 2)),
        access: Access::ReadWrite,
    };
    world.memory(1, map).unwrap();
    // The second Page was never used, so it holds 0.
    world.fault(1, [14, 0x2_0000, 6, START]);
    assert!(world.subject.write(1, 0x2_0000, 0x1234));
    let child = world.child(1);
    world.ok(1, fill(child, 0x2_0000));
    // It is a copy.
    assert!(world.subject.write(1, 0x2_0000, 0x5678));
    world.ok(1, begin(child));
    for (address, value) in [(0x40_0000, 0x1234), (0x40_1000, 0)] {
        world.fault(child, [14, address, 0b1_0100, START]);
        assert_eq!(world.resumed(), [child]);
        assert!(world.subject.can_reach(child, address, Access::ReadExecute));
        assert!(!world.subject.can_reach(child, address, Access::ReadWrite));
        assert_eq!(world.subject.read(child, address), Some(value));
    }
    assert!(!world.subject.can_reach(child, 0x40_2000, Access::Read));
    // Two Pages and three PageTables.
    assert_eq!(world.usage(child), (88, 0));
}

#[test]
fn fill_has_its_errors_in_order() {
    let mut world = World::new();
    let running = world.spawn(1, &[]);
    let new = world.child(1);
    let map = MemoryRequest::Map {
        place: Place::At(range(0x2_0000, 64)),
        access: Access::ReadWrite,
    };
    world.memory(1, map).unwrap();
    world.ok(1, fill(new, 0x2_0000));
    let pages = |count: u64, access: u64| count | access << 32;
    let cases = [
        ([99, 0, 1, 0], invalid(Argument::Word2)),
        ([99, 0x1001, 1, 0], invalid(Argument::Word2)),
        (
            [99, 0x6fff_ffff_f000, 1, pages(2, 7)],
            invalid(Argument::Word2),
        ),
        ([99, 0x1_0000, 1, 0], invalid(Argument::Word3)),
        ([99, 0x1_0000, 0, pages(0, 1)], invalid(Argument::Word4)),
        ([99, 0x1_0000, 0, pages(65, 1)], invalid(Argument::Word4)),
        ([99, 0x1_0000, 0, pages(64, 7)], invalid(Argument::Word4)),
        ([99, 0x1_0000, 0, pages(64, 3)], Error::NotFound),
        ([running, 0x1_0000, 0, pages(64, 3)], Error::NotAllowed),
        // The memory server knows the others. 64 Pages are too many for this program.
        ([new, 0x40_0000, 0x2_1000, pages(64, 3)], Error::NotFound),
        (
            [new, 0x40_0000, 0x2_0000, pages(64, 3)],
            Error::AlreadyExists,
        ),
        ([new, 0x1_0000, 0x2_0000, pages(64, 3)], Error::LimitReached),
    ];
    for (words, expected) in cases {
        assert_eq!(
            error(&mut world, 1, 17, words),
            Some(expected),
            "{words:x?}"
        );
    }
}

#[test]
fn allow_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let running = world.spawn(creator, &[]);
    let new = world.child(creator);
    let cases = [
        ([99, 0, 0, 0], invalid(Argument::Word1)),
        ([99 | 4 << 48, 0, 0, 0], invalid(Argument::Word1)),
        ([99 | 1 << 48, 0, 0, 0], invalid(Argument::Word2)),
        ([1 << 48, 0x61, 0, 0], Error::NotFound),
        ([99 | 1 << 48, 0x61, 0, 0], Error::NotFound),
        ([1 | 1 << 48, 0x61, 0, 0], Error::NotFound),
        ([running | 1 << 48, 0x61, 0, 0], Error::NotAllowed),
        ([new | 1 << 48, 0x61, 0, 0], Error::NotAllowed),
    ];
    for (words, expected) in cases {
        assert_eq!(
            error(&mut world, creator, 18, words),
            Some(expected),
            "{words:x?}"
        );
    }
}

#[test]
fn a_program_passes_on_only_what_it_may_do() {
    let mut world = World::new();
    let creator = world.spawn_large(
        1,
        500,
        &[
            (Permission::Connect, "in"),
            (Permission::Offer, "out"),
            (Permission::ConnectAndOffer, "both"),
        ],
    );
    let own = format!("{creator}/x");
    let foreign = format!("0{creator}/x");
    let new = world.child(creator);
    let theirs = format!("{new}/x");
    let (connect, offer, both) = (
        Permission::Connect,
        Permission::Offer,
        Permission::ConnectAndOffer,
    );
    let allowed = [
        (connect, "in"),
        (connect, "out"),
        (offer, "out"),
        (both, "out"),
        (both, "both"),
        (both, &own),
    ];
    let refused = [
        (offer, "in"),
        (both, "in"),
        (connect, "other"),
        // These are names like all others.
        (connect, "print"),
        (connect, "programs"),
        (offer, "programs"),
        (connect, &foreign),
        // What the new program may offer by itself, its creator may not.
        (connect, &theirs),
        (offer, &theirs),
    ];
    for (permission, text) in allowed {
        world.ok(creator, allow(new, permission, text));
    }
    for (permission, text) in refused {
        let error = world.refused(creator, allow(new, permission, text));
        assert_eq!(error, Error::NotAllowed, "{permission:?} {text}");
    }
    // `init` may do everything.
    let new = world.child(1);
    for text in ["programs", "print", "other", &own] {
        world.ok(1, allow(new, both, text));
    }
}

#[test]
fn a_second_allow_adds_to_the_first() {
    let (first, second) = (Permission::Connect, Permission::Offer);
    for order in [[first, second], [second, first]] {
        let mut world = World::new();
        let client = world.child(1);
        for permission in order {
            world.ok(1, allow(client, permission, "echo"));
        }
        world.ok(1, begin(client));
        // It may connect, and there is no such service yet.
        assert_eq!(world.refused(client, connect("echo")), Error::NotFound);
        world.ok(client, offer("echo"));
    }
}

#[test]
fn begin_has_its_errors_in_order() {
    let mut world = World::new();
    let new = world.child(1);
    let mut begin = |program, words| error(&mut world, program, 19, words);
    let too_high = 0x7000_0000_0000;
    assert_eq!(
        begin(1, [99, too_high, 0, 0]),
        Some(invalid(Argument::Word2))
    );
    assert_eq!(begin(1, [99, too_high - 1, 0, 0]), Some(Error::NotFound));
    assert_eq!(begin(1, [1, 0, 0, 0]), Some(Error::NotFound));
    assert_eq!(begin(1, [new, 0, u64::MAX, 0]), None);
    assert_eq!(begin(1, [new, 0, 0, 0]), Some(Error::NotAllowed));
    let started = world.seen().threads[&new].started;
    assert_eq!(started, Some((0, STACK_END, u64::MAX)));
    // An ended program is not new either.
    world.ok(1, stop(new));
    assert_eq!(world.refused(1, super::begin(new)), Error::NotAllowed);
}

#[test]
fn only_the_creator_can_name_a_program() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let new = world.child(creator);
    let running = world.spawn(creator, &[]);
    let ended = world.spawn(creator, &[]);
    world.ok(creator, stop(ended));
    // Not `init`, not a sibling, and not the program itself.
    for asking in [1, running] {
        for program in [new, running, ended, 99, creator] {
            if (asking, program) == (1, creator) {
                continue;
            }
            let requests = [
                fill(program, 0x7000),
                allow(program, Permission::Connect, "a"),
                begin(program),
                give_ports(program, 0x3f8, 8),
                give_interrupt(program, 4),
                stop(program),
                wait(program),
            ];
            for request in requests {
                assert_eq!(world.refused(asking, request), Error::NotFound);
            }
        }
    }
}

/// Enough Pages are free, but too few next to each other. With 21 whole pieces, it always works.
#[test]
fn create_needs_free_pages_next_to_each_other() {
    let mut world = World::on(computer(360, 1000));
    // 256 Pages that are all used.
    let place = protocol::memory::Place::Any(protocol::memory::Pages::new(256).unwrap());
    let access = protocol::memory::Access::ReadWrite;
    let [address, ..] = world
        .memory(1, MemoryRequest::Map { place, access })
        .unwrap();
    for page in 0..256 {
        world.fault(1, [14, address + page * 4096, 6, START]);
    }
    // Three of every four are given back.
    let three = protocol::memory::Pages::new(3).unwrap();
    for piece in 0..30 {
        let start = protocol::memory::Address::new(address + 4 * piece * 4096).unwrap();
        let range = protocol::memory::Range::new(start, three).unwrap();
        world.memory(1, MemoryRequest::Unmap { range }).unwrap();
    }
    let before = world.seen();
    assert!(before.free >= 84);
    assert_eq!(world.refused(1, create(80, 0)), Error::OutOfMemory);
    let after = world.seen();
    assert_eq!(
        (after.free, after.free_pieces),
        (before.free, before.free_pieces)
    );
    // The fourth ones too, until exactly 21 pieces are free.
    let one = protocol::memory::Pages::new(1).unwrap();
    for piece in 0..21 - before.free_pieces {
        let start = protocol::memory::Address::new(address + (4 * piece + 3) * 4096).unwrap();
        let range = protocol::memory::Range::new(start, one).unwrap();
        world.memory(1, MemoryRequest::Unmap { range }).unwrap();
    }
    assert_eq!(world.seen().free_pieces, 21);
    world.ok(1, create(80, 0));
}
