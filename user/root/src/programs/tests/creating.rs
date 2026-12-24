//! `create`, `fill`, `allow` and `begin`, and what a program starts with.

use protocol::Argument;
use protocol::memory::{Access, Address, Pages, Range, STACK_END};
use protocol::programs::{FillRange, SourceAddress};

use super::*;
use crate::program_machine::NewThread;

fn invalid(argument: Argument) -> Error {
    Error::InvalidArgument(argument)
}

/// Sends any words as an operation, and returns the error.
fn error(world: &mut World, program: u64, operation: u64, words: [u64; 4]) -> Option<Error> {
    let message = Message {
        label: 0x2_0000 + operation,
        words,
        capability: None,
    };
    world.handle(Badge::Request(number(program)), message, None);
    Error::decode(&world.last[&program].0)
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

#[test]
fn init_starts_with_the_archive_and_all_ram() {
    let mut world = World::empty(1000, true);
    let start = StartAddress::new(START).unwrap();
    world.with(|programs, outside| {
        assert_eq!(
            programs.begin_init(outside, start, ARCHIVE),
            Err(Error::NotAllowed)
        );
        let limit = Limit::new(2000).unwrap();
        let place = programs.create_init(outside, limit, ARCHIVE).unwrap();
        assert_eq!(place.index(), 0);
        assert_eq!(
            programs.create_init(outside, limit, ARCHIVE),
            Err(Error::AlreadyExists)
        );
        assert!(!programs.is_over());
    });
    world.check();
    assert_eq!(world.machine.threads[&0].started, None);
    world.with(|programs, outside| {
        programs.begin_init(outside, start, ARCHIVE).unwrap();
        assert_eq!(
            programs.begin_init(outside, start, ARCHIVE),
            Err(Error::NotAllowed)
        );
    });
    world.check();
    let thread = world.machine.threads[&0];
    let expected = NewThread {
        number: ProgramNumber::INIT,
        priority: Priority::new(62).unwrap(),
        avx512: false,
    };
    assert_eq!(thread.new, expected);
    assert_eq!(thread.started, Some((START, STACK_END, ARCHIVE)));
    assert_eq!(world.memory.limits[&0].get(), 2000);
    // 0x2001 bytes need 3 Pages.
    assert_eq!(world.memory.archives[&0], 3);
}

#[test]
fn init_that_cannot_be_made_leaves_nothing() {
    let cases = [
        (79, ARCHIVE, Error::OutOfMemory),
        (1000, 1_000_000 * 4096, Error::LimitReached),
        (1000, u64::MAX, Error::LimitReached),
    ];
    for (free, archive, error) in cases {
        let mut world = World::empty(free, false);
        let limit = Limit::new(1000).unwrap();
        let result = world.with(|programs, outside| programs.create_init(outside, limit, archive));
        assert_eq!(result, Err(error));
        world.check();
        assert!(world.machine.threads.is_empty());
        assert_eq!(world.memory.free, free);
    }
}

#[test]
fn a_new_program_does_not_run_and_has_what_the_page_says() {
    let mut world = World::empty(PAGES, true);
    world.boot();
    let request = Request::Create {
        limit: Limit::new(90).unwrap(),
        priority: Priority::new(5).unwrap(),
        avx512: true,
    };
    let program = number(2);
    assert_eq!(world.ok(1, request), Answer::Create { program });
    assert_eq!(world.memory.limits[&1].get(), 90);
    // Its number is the badge of the Endpoint in slot 1.
    assert_eq!(world.machine.roots[&1], 2);
    let thread = world.machine.threads[&1];
    let expected = NewThread {
        number: program,
        priority: Priority::new(5).unwrap(),
        avx512: true,
    };
    assert_eq!((thread.new, thread.started), (expected, None));

    world.ok(1, begin(2));
    let started = world.machine.threads[&1].started;
    assert_eq!(started, Some((START, STACK_END, 7)));
    assert!(STACK_END.is_multiple_of(16));
}

#[test]
fn create_has_its_errors_in_order() {
    // RAM for `init` and two other programs.
    let mut world = World::with_pages(3 * 80);
    let mut create = |program, words| error(&mut world, program, 16, words);
    // `init` has 160 left. That is enough for both, but not for a third one.
    assert_eq!(create(1, [80, 10, 0, 0]), None);
    assert_eq!(create(1, [80, 10, 0, 0]), None);
    // Each line has all later mistakes too.
    let cases = [
        ([79, 63, 2, 0], invalid(Argument::Word1)),
        ([80, 63, 2, 0], invalid(Argument::Word2)),
        ([80, 62, 2, 0], invalid(Argument::Word3)),
        ([80, 10, 1, 0], Error::NotFound),
        ([80, 10, 0, 0], Error::LimitReached),
    ];
    for (words, expected) in cases {
        assert_eq!(create(1, words), Some(expected), "{words:?}");
    }

    // With RAM for `init` and one other program, but a limit for more.
    let mut world = World::new();
    let creator = world.spawn(1, &[]);
    world.memory.free = 80;
    let mut create = |words| error(&mut world, creator, 16, words);
    let cases = [
        ([921, 11, 1, 0], Error::NotAllowed),
        ([921, 10, 1, 0], Error::NotFound),
        ([921, 10, 0, 0], Error::LimitReached),
    ];
    for (words, expected) in cases {
        assert_eq!(create(words), Some(expected), "{words:?}");
    }
    // 80 + 100 leaves enough of the limit, but then there is no RAM.
    assert_eq!(create([100, 10, 0, 0]), None);
    assert_eq!(create([821, 10, 0, 0]), Some(Error::LimitReached));
    assert_eq!(create([820, 10, 0, 0]), Some(Error::OutOfMemory));
    // A program that ends makes room, and no number was lost.
    let child = creator + 1;
    world.ok(creator, Request::Stop { program: child });
    assert_eq!(world.child(creator), child + 1);
}

/// Returns what `usage` says about a program: how many Pages count for it, and how many of
/// them for the programs that it has created.
fn usage(world: &mut World, program: u64) -> (u64, u64) {
    let message = protocol::memory::Request::Usage.encode();
    world.handle(Badge::Request(number(program)), message, None);
    let [used, _, given, _] = world.last[&program].0.words;
    (used, given)
}

/// The table in "What a program gives to others".
#[test]
fn the_example_of_what_a_program_gives_to_others() {
    let mut world = World::new();
    world.ok(1, create(5000, 10));
    world.ok(1, begin(2));
    let (five, six, seven) = (2, 3, 4);
    assert_eq!(usage(&mut world, five), (80, 0));
    world.ok(five, create(1000, 10));
    world.ok(five, begin(six));
    assert_eq!(usage(&mut world, five), (1080, 1000));
    world.ok(six, create(600, 10));
    assert_eq!(usage(&mut world, five), (1080, 1000));
    assert_eq!(usage(&mut world, six), (680, 600));

    // It still counts while the family is being cleaned up.
    world.works_at_once = false;
    assert_eq!(world.ask(six, EXIT), Some(Err(Error::Gone)));
    while world.step() {
        if world.programs.work_priority().is_some() {
            assert_eq!(usage(&mut world, five), (1080, 1000));
        }
    }
    assert_eq!(world.memory.limits.len(), 2, "{seven} is gone too");
    assert_eq!(usage(&mut world, five), (160, 80));
    world.ok(five, wait(six));
    assert_eq!(usage(&mut world, five), (80, 0));
}

#[test]
fn give_ports_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn(1, &[]);
    let new = world.child(creator);
    let ports = |program, first, count| [program, first, count, 0];
    let cases = [
        (creator, ports(99, 0x1_0000, 0), invalid(Argument::Word2)),
        (creator, ports(99, 0xffff, 0), invalid(Argument::Word3)),
        (creator, ports(99, 0xffff, 2), invalid(Argument::Word3)),
        (creator, ports(99, 0x3f8, 8), Error::NotFound),
        (creator, ports(creator, 0x3f8, 8), Error::NotFound),
        (creator, ports(new, 0x3f8, 8), Error::NotAllowed),
        // `init` has not created this one.
        (1, ports(new, 0x3f8, 8), Error::NotFound),
        (1, ports(creator, 0x3f8, 8), Error::NotAllowed),
    ];
    for (program, words, expected) in cases {
        let answer = error(&mut world, program, 31, words);
        assert_eq!(answer, Some(expected), "{words:x?}");
    }
    let own = world.child(1);
    assert_eq!(error(&mut world, 1, 31, ports(own, 0xffff, 1)), None);
    let again = error(&mut world, 1, 31, ports(own, 0, 1));
    assert_eq!(again, Some(Error::AlreadyExists));
    // Another program can have the same ones.
    let other = world.child(1);
    assert_eq!(error(&mut world, 1, 31, ports(other, 0xffff, 1)), None);
    let given: Vec<_> = world.machine.ports.values().collect();
    assert!(given.iter().all(|p| (p.first(), p.count()) == (0xffff, 1)));
    assert_eq!(given.len(), 2);

    world.ok(1, begin(own));
    world.ok(1, Request::Stop { program: own });
    world.ok(1, Request::Stop { program: other });
    assert!(world.machine.ports.is_empty());
}

#[test]
fn fill_goes_from_the_creator_to_its_new_program() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, fill(child, 0x7000));
    let (target, source, filled) = world.memory.fills[0];
    assert_eq!((target, source), (1, 0));
    assert_eq!(filled.source.get(), 0x7000);
    assert_eq!(filled.target.get().address().get(), 0x40_0000);
    assert_eq!(filled.target.get().pages().get(), 2);
    assert_eq!(filled.access, Access::ReadExecute);
    // The memory server knows the errors from number 5 on.
    assert_eq!(world.refused(1, fill(child, 0)), Error::NotFound);
}

#[test]
fn fill_has_its_errors_in_order() {
    let mut world = World::new();
    let running = world.spawn(1, &[]);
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
    ];
    for (words, expected) in cases {
        assert_eq!(
            error(&mut world, 1, 17, words),
            Some(expected),
            "{words:x?}"
        );
    }
    assert!(world.memory.fills.is_empty());
}

#[test]
fn allow_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn(1, &[]);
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
    let creator = world.spawn(
        1,
        &[
            (Permission::Connect, "in"),
            (Permission::Offer, "out"),
            (Permission::ConnectAndOffer, "both"),
        ],
    );
    let own = std::format!("{creator}/x");
    let foreign = std::format!("0{creator}/x");
    let new = world.child(creator);
    let theirs = std::format!("{new}/x");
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
        (connect, "print"),
        (connect, "programs"),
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
    for text in ["programs", "print"] {
        world.ok(1, allow(new, both, text));
    }
    world.ok(1, allow(new, both, &own));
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
    assert_eq!(
        world.machine.threads[&1].started,
        Some((0, STACK_END, u64::MAX))
    );
    // An ended program is not new either.
    world.ok(1, Request::Stop { program: new });
    assert_eq!(world.refused(1, super::begin(new)), Error::NotAllowed);
}

#[test]
fn only_the_creator_can_name_a_program() {
    let mut world = World::new();
    let creator = world.spawn(1, &[]);
    let new = world.child(creator);
    let running = world.spawn(creator, &[]);
    let ended = world.spawn(creator, &[]);
    world.ok(creator, Request::Stop { program: ended });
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
                Request::Stop { program },
                wait(program),
            ];
            for request in requests {
                assert_eq!(world.refused(asking, request), Error::NotFound);
            }
        }
    }
}
