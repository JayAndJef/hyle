//! `docs/spec/copies.md`: the permission, the pot, `create_here` and `copy`.
//!
//! `becoming.rs` is about `become`, and `signals.rs` about signals, groups and `wait_now`.

use std::vec;

use protocol::Argument;
use protocol::memory::{Address, Pages, Range, STACK_END, STACK_START, SharedAccess};
use protocol::programs::{FillRange, SourceAddress};

use super::*;

fn invalid(argument: Argument) -> Error {
    Error::InvalidArgument(argument)
}

fn range(address: u64, pages: u64) -> Range {
    Range::new(Address::new(address).unwrap(), Pages::new(pages).unwrap()).unwrap()
}

/// Copies Pages of the caller into a new program.
fn fill(program: u64, target: u64, source: u64, pages: u64) -> Request {
    Request::Fill {
        program,
        target: FillRange::new(range(target, pages)).unwrap(),
        source: SourceAddress::new(source).unwrap(),
        access: Access::ReadWrite,
    }
}

/// Lets `owner` share one Page with `other`, which maps it. Returns the address there.
fn lend(world: &mut World, owner: u64, address: u64, other: u64) -> u64 {
    let request = MemoryRequest::Share {
        range: range(address, 1),
        access: SharedAccess::ReadWrite,
        program: other,
    };
    let share = world.memory(owner, request).unwrap()[0];
    let request = MemoryRequest::MapShared {
        share,
        address: None,
    };
    world.memory(other, request).unwrap()[0]
}

/// Sends any words as an operation that has to fail, and returns the error.
fn error(world: &mut World, program: u64, operation: u64, words: [u64; 4]) -> Error {
    let before = (world.subject.notes(), world.seen());
    let answer = world.send(program, 0x2_0000 + operation, words);
    let after = (world.subject.notes(), world.seen());
    assert_eq!(before, after, "a request that fails changes nothing");
    Error::decode(&answer).unwrap_or_else(|| panic!("{operation} {words:x?} succeeds"))
}

const ALLOW_COPIES: u64 = 57;
const CREATE_HERE: u64 = 58;
const COPY_NUMBER: u64 = 59;

/// How often a test calls something until it does not work any more.
const MANY: usize = 200;

// The permission.

#[test]
fn only_a_program_with_the_permission_can_copy_and_replace_itself() {
    let mut world = World::new();
    let plain = world.spawn_large(1, 1000, &[]);
    let child = world.child_with(plain, 200);
    for request in [
        create_here(0),
        COPY,
        become_new(child, &[]),
        handle(0, &[2]),
        handle(child, &[2]),
        set_group(0, 0),
        set_group(child, 0),
    ] {
        let error = world.refused(plain, request);
        assert_eq!(error, Error::NotAllowed, "{request:?}");
    }
    // These four need no permission.
    world.ok(plain, next_signal(&[1]));
    world.ok(plain, group_of(0));
    world.ok(plain, send_signal(Recipients::Pot, 0));
    assert_eq!(world.refused(plain, wait_now(99)), Error::NotFound);

    let unix = world.unix(1000);
    world.ok(unix, handle(0, &[2]));
    world.ok(unix, set_group(0, 0));
    let new = world.here(unix);
    world.copy(unix);
    world.replace(unix, new, &[]);
}

#[test]
fn init_can_only_pass_the_permission_on() {
    let mut world = World::new();
    // It has it, but it is fixed.
    world.ok(1, handle(0, &[2]));
    world.ok(1, set_group(0, 0));
    assert_eq!(world.refused(1, create_here(0)), Error::NotAllowed);
    assert_eq!(world.refused(1, COPY), Error::NotAllowed);
    let child = world.child(1);
    assert_eq!(world.refused(1, become_new(child, &[])), Error::NotAllowed);
}

#[test]
fn whoever_has_the_permission_can_pass_it_on() {
    let mut world = World::new();
    let shell = world.unix(2000);
    // By `create`, and in its own pot.
    let below = world.child_with(shell, 500);
    let here = world.here(shell);
    for program in [below, here] {
        world.ok(shell, begin(program));
        // It has none unless somebody says so.
        assert_eq!(world.refused(program, COPY), Error::NotAllowed);
    }
    let below = world.child_with(shell, 500);
    let here = world.here(shell);
    for program in [below, here] {
        assert_eq!(world.ok(shell, allow_copies(program)), Answer::AllowCopies);
        world.ok(shell, begin(program));
        let copy = world.fork(program);
        // A copy has it from the start.
        world.fork(copy);
    }
}

#[test]
fn allow_copies_has_its_errors_in_order() {
    let mut world = World::new();
    let plain = world.spawn_large(1, 1000, &[]);
    let new = world.child(plain);
    let running = world.spawn(plain, &[]);
    let shell = world.unix(1000);
    let own = world.child(shell);
    let old = world.spawn(shell, &[]);
    let ended = world.spawn(shell, &[]);
    world.exit(ended, 0);
    for (who, program, expected) in [
        (plain, 0, Error::NotFound),
        (plain, 99, Error::NotFound),
        (plain, plain, Error::NotFound),
        (plain, own, Error::NotFound),
        (shell, new, Error::NotFound),
        (1, own, Error::NotFound),
        // Not new any more, or without the permission.
        (plain, running, Error::NotAllowed),
        (plain, new, Error::NotAllowed),
        (shell, old, Error::NotAllowed),
        (shell, ended, Error::NotAllowed),
    ] {
        assert_eq!(world.refused(who, allow_copies(program)), expected);
    }
    assert_eq!(
        error(&mut world, plain, ALLOW_COPIES, [99, 0, 1, 0]),
        invalid(Argument::Unused)
    );
    // Doing it twice changes nothing.
    world.ok(shell, allow_copies(own));
    let before = (world.subject.notes(), world.seen());
    world.ok(shell, allow_copies(own));
    assert_eq!((world.subject.notes(), world.seen()), before);
}

#[test]
fn a_program_with_something_from_init_is_fixed() {
    let gifts: [fn(u64) -> Request; 5] = [
        |program| give_ports(program, 0x60, 1),
        |program| give_interrupt(program, 1),
        |program| give_memory(program, 0xa_0000, 1),
        give_device,
        |program| give_share(program, 10),
    ];
    for (index, gift) in gifts.into_iter().enumerate() {
        let mut world = World::new();
        let fixed = world.child_with(1, 1000);
        world.ok(1, allow_copies(fixed));
        world.ok(1, gift(fixed));
        world.ok(1, begin(fixed));
        let child = world.child(fixed);
        for request in [create_here(0), COPY, become_new(child, &[])] {
            let error = world.refused(fixed, request);
            assert_eq!(error, Error::NotAllowed, "gift {index}: {request:?}");
        }
        // The rest of the permission has nothing to do with that.
        world.ok(fixed, handle(0, &[2]));
        world.ok(fixed, set_group(0, 0));
        world.ok(fixed, allow_copies(child));
        world.ok(fixed, begin(child));
        // A program further down uses the same share, but it has got none.
        world.ok(1, stop(fixed));
    }
}

#[test]
fn what_a_creator_has_got_does_not_fix_its_programs() {
    let mut world = World::new();
    let shell = world.child_with(1, 1000);
    world.ok(1, allow_copies(shell));
    world.ok(1, give_share(shell, 100));
    world.ok(1, begin(shell));
    let below = world.child_with(shell, 500);
    world.ok(shell, allow_copies(below));
    world.ok(shell, begin(below));
    let copy = world.fork(below);
    // All of them use the same share of the time.
    let threads = world.seen().threads;
    assert_eq!(threads[&copy].share, threads[&shell].share);
    assert_ne!(threads[&copy].share, threads[&1].share);
}

#[test]
fn a_program_that_has_offered_a_service_is_fixed() {
    let mut world = World::new();
    let server = world.unix(1000);
    let new = world.here(server);
    world.map(server, 256);
    world.map(server, 256);
    let (copy, next) = world.copy_part(server, COPY);
    assert_ne!(next, 0);
    // Offering comes between two requests.
    world.ok(server, offer(&std::format!("{server}/x")));
    for request in [
        create_here(0),
        COPY,
        copy_on(copy, next),
        become_new(new, &[]),
    ] {
        let error = world.refused(server, request);
        assert_eq!(error, Error::NotAllowed, "{request:?}");
    }
    // What there is can go on or end, as far as the page allows it.
    world.ok(server, stop(copy));
    world.ok(server, begin(new));
}

// The pot.

/// The table under "The pot". 500 Pages in use need PageTables, which it leaves out.
#[test]
fn the_example_of_the_pot() {
    let mut world = World::in_steps_on(computer(3600, 40_000));
    let shell = world.unix(20_000);
    let bash = world.child_with(shell, 16_384);
    world.ok(shell, allow_copies(bash));
    world.ok(shell, begin(bash));
    for _ in 0..2 {
        world.map(bash, 250);
    }
    // One table of the top level, one in the middle, and one for each 2 MiB.
    let own = 580 + 6;
    let of_shell = (80 + 16_384, 16_384);
    assert_eq!(world.usage(bash), (own, 0));
    assert_eq!(world.usage(shell), of_shell);

    let copy = world.fork(bash);
    for program in [bash, copy] {
        assert_eq!(world.usage(program), (2 * own, 0));
        let limit = world.memory(program, MemoryRequest::Usage).unwrap()[1];
        assert_eq!(limit, 16_384);
    }
    assert_eq!(world.usage(shell), of_shell);

    world.exit(copy, 0);
    let mut last = 2 * own;
    while world.step() {
        // It becomes less step by step, and never less than 80 for the copy.
        let (used, _) = world.usage(bash);
        assert!(used <= last && used >= own + 80, "{used} after {last}");
        last = used;
    }
    assert_eq!(world.usage(bash), (own + 80, 0));
    world.ok(bash, wait(copy));
    assert_eq!(world.usage(bash), (own, 0));
    assert_eq!(world.usage(shell), of_shell);
}

#[test]
fn a_program_that_is_ending_counts_at_least_80_pages() {
    let mut world = World::in_steps();
    let first = world.unix(1000);
    let copy = world.fork(first);
    world.map(copy, 200);
    world.ok(first, stop(copy));
    loop {
        // The other part of the limit can be used at every moment.
        let (used, _) = world.usage(first);
        let [state, pages, _] = world.note(copy).unwrap();
        assert_eq!(used, 80 + pages.max(80), "state {state}");
        if !world.step() {
            break;
        }
    }
    assert_eq!(world.note(copy), Some([4, 80, first]));
    assert_eq!(world.usage(first), (160, 0));
}

#[test]
fn all_programs_of_a_pot_share_its_limit() {
    let mut world = World::new();
    let first = world.unix(1000);
    let copy = world.fork(first);
    let here = world.here(first);
    world.ok(first, begin(here));
    assert_eq!(world.usage(first), (240, 0));
    // One uses what the others leave: 752 Pages, and four PageTables, because 512 fit into one.
    for pages in [256, 256, 240] {
        world.map(copy, pages);
    }
    for program in [first, copy, here] {
        assert_eq!(world.usage(program), (1000, 0));
        let error = world.memory(program, map(1));
        assert_eq!(error, Err(Error::LimitReached));
    }
    assert_eq!(world.refused(copy, create(80, 0)), Error::LimitReached);
    assert_eq!(world.refused(here, create(80, 0)), Error::LimitReached);
    // These two can tell memory from places.
    assert_eq!(world.refused(first, create_here(0)), Error::OutOfMemory);
    assert_eq!(world.refused(first, COPY), Error::OutOfMemory);

    // `next_program` says what counts for each one.
    let pages = [first, copy, here].map(|program| world.note(program).unwrap()[1]);
    assert_eq!(pages, [80, 840, 80]);
    world.ok(first, stop(copy));
    world.ok(first, wait(copy));
    assert_eq!(world.usage(here), (160, 0));
}

#[test]
fn what_a_program_of_the_pot_creates_counts_for_all() {
    let mut world = World::new();
    let first = world.unix(1000);
    let copy = world.fork(first);
    let below = world.spawn_large(copy, 300, &[]);
    for program in [first, copy] {
        // Only what comes from `create` is in word 3.
        assert_eq!(world.usage(program), (460, 300));
    }
    assert_eq!(world.usage(below), (80, 0));
    assert_eq!(world.group(first, first), (first, first));
    let notes = [first, copy, below].map(|program| world.note(program).unwrap()[1]);
    assert_eq!(notes, [80, 380, 80]);
    assert_eq!(world.refused(first, create(541, 0)), Error::LimitReached);
    let last = world.child_with(first, 540);
    assert_eq!(world.usage(copy), (1000, 840));

    world.ok(first, stop(last));
    assert_eq!(world.usage(copy), (540, 380));
    // The copy ends, and `below` with it. Nobody can ask for that result.
    world.ok(first, stop(copy));
    assert_eq!(world.usage(first), (240, 80));
    world.ok(first, wait(copy));
    world.ok(first, wait(last));
    assert_eq!(world.usage(first), (80, 0));
}

#[test]
fn fill_compares_with_the_limit_of_the_pot() {
    let mut world = World::new();
    let first = world.unix(300);
    let source = world.map(first, 20);
    let new = world.here(first);
    assert_eq!(world.usage(first), (186, 0));
    // 114 are left: three PageTables, and 108 Pages.
    for index in 0..5 {
        world.ok(first, fill(new, 0x40_0000 + index * 0x1_4000, source, 20));
    }
    assert_eq!(world.usage(first), (292, 0));
    let more = |pages| fill(new, 0x50_0000, source, pages);
    assert_eq!(world.refused(first, more(9)), Error::LimitReached);
    world.ok(first, more(8));
    assert_eq!(world.usage(first), (300, 0));
}

#[test]
fn a_pot_has_64_programs_in_all_states() {
    let mut world = World::on(Computer {
        places: 128,
        ..computer(14_000, 20_000)
    });
    let first = world.unix(10_000);
    let copy = world.fork(first);
    let ended = world.fork(first);
    world.exit(ended, 0);
    let mut last = 0;
    for index in 0..61 {
        // From anybody in the pot, and in either way.
        last = match index % 3 {
            0 => world.here(first),
            1 => world.here(copy),
            _ => world.copy(first),
        };
    }
    for program in [first, copy] {
        assert_eq!(world.refused(program, create_here(0)), Error::LimitReached);
        assert_eq!(world.refused(program, COPY), Error::LimitReached);
    }
    // Others still have places, also those that begin a pot of their own.
    world.child(copy);
    let other = world.unix(1000);
    world.fork(other);

    world.ok(first, wait(ended));
    world.here(copy);
    assert_eq!(world.refused(first, COPY), Error::LimitReached);
    // `last` belongs to `first`, and its result takes a place too.
    world.ok(first, stop(last));
    assert_eq!(world.refused(first, COPY), Error::LimitReached);
    world.ok(first, wait(last));
    world.copy(first);
}

#[test]
fn a_pot_ends_with_its_first_program() {
    let mut world = World::new();
    let before = world.seen();
    let used = world.usage(1);
    let first = world.unix(2000);
    let copy = world.fork(first);
    let below = world.fork(copy);
    let new = world.here(below);
    let own_pot = world.spawn(copy, &[]);
    // Whoever is not the first can end alone, with its family.
    world.exit(copy, 3);
    for gone in [below, new, own_pot] {
        assert_eq!(world.note(gone), None);
    }
    assert_eq!(world.usage(first), (160, 0));
    world.copy(first);
    world.exit(first, 0);
    world.ok(1, wait(first));
    assert_eq!(world.seen(), before);
    assert_eq!(world.usage(1), used);
}

// `create_here`.

#[test]
fn create_here_makes_an_empty_program_in_the_pot() {
    let mut world = World::on(Computer {
        avx512: true,
        ..COMPUTER
    });
    let first = world.unix_with(1000, &[(Permission::Connect, "echo")]);
    let copy = world.fork(first);
    let request = Request::CreateHere {
        priority: Priority::new(4).unwrap(),
        avx512: true,
    };
    let Answer::CreateHere { program: new } = world.ok(copy, request) else {
        panic!("no program");
    };
    let new = new.get();
    let thread = world.seen().threads[&new];
    assert_eq!((thread.priority, thread.avx512), (4, true));
    assert_eq!((thread.started, thread.is_untrusted), (None, false));
    assert_eq!(world.note(new), Some([1, 80, copy]));
    // It begins in a group of its own.
    assert_eq!(world.group(first, new), (new, first));

    // It is filled and started like every other one.
    let source = world.map(copy, 1);
    world.put(copy, source, 42);
    world.ok(copy, fill(new, 0x40_0000, source, 1));
    world.ok(copy, begin(new));
    assert_eq!(world.get(new, 0x40_0000), 42);
    let started = world.seen().threads[&new].started;
    assert_eq!(started, Some((START, STACK_END, 7)));
    // It has no permissions.
    assert_eq!(world.refused(new, connect("echo")), Error::NotAllowed);
    assert_eq!(world.refused(new, COPY), Error::NotAllowed);
    // It handles nothing.
    world.signal_to(first, new, 5);
    let ending = world.how(copy, new);
    assert_eq!(ending, Ending::Signalled(Signal::new(5).unwrap()));
}

#[test]
fn the_creator_gives_permissions_to_a_program_in_its_pot() {
    let mut world = World::new();
    let server = world.server("echo");
    let first = world.unix_with(1000, &[(Permission::Connect, "echo")]);
    let new = world.here(first);
    world.ok(first, allow(new, Permission::Connect, "echo"));
    let refused = allow(new, Permission::Connect, "other");
    assert_eq!(world.refused(first, refused), Error::NotAllowed);
    world.ok(first, set_name(new, "tool"));
    world.ok(first, begin(new));
    world.ok(new, connect("echo"));
    assert!(world.seen().connections.contains(&(new, server)));
}

#[test]
fn create_here_has_its_errors_in_order() {
    // Without AVX-512, and with one place that is left.
    let mut world = World::on(Computer {
        places: 6,
        ..COMPUTER
    });
    let plain = world.spawn_large(1, 200, &[]);
    let first = world.unix(300);
    let last = world.here(first);
    let filler = world.map(first, 70);
    // 64 are left for the pot.
    assert_eq!(world.usage(first), (236, 0));
    let filled = world.child(1);
    let _ = (last, filler);
    // Each line has all later mistakes too.
    let many = world.child(1);
    let cases = [
        (plain, [63, 2, 1, 0], invalid(Argument::Unused)),
        (plain, [63, 2, 0, 0], invalid(Argument::Word1)),
        (plain, [62, 2, 0, 0], invalid(Argument::Word2)),
        (plain, [11, 1, 0, 0], Error::NotAllowed),
        (plain, [10, 1, 0, 0], Error::NotAllowed),
        (first, [11, 1, 0, 0], Error::NotAllowed),
        (first, [10, 1, 0, 0], Error::NotFound),
        (first, [10, 0, 0, 0], Error::LimitReached),
    ];
    for (who, words, expected) in cases {
        let found = error(&mut world, who, CREATE_HERE, words);
        assert_eq!(found, expected, "{who} {words:?}");
    }
    // There is a place again, but not enough for the pot.
    for program in [many, filled] {
        world.ok(1, stop(program));
        world.ok(1, wait(program));
        let error = world.refused(first, create_here(10));
        assert_eq!(error, Error::OutOfMemory);
    }
    // 16 Pages less, and there are exactly 80.
    world.memory(first, unmap(filler, 16)).unwrap();
    world.here(first);
    assert_eq!(world.usage(first), (300, 0));
}

#[test]
fn create_here_needs_free_ram() {
    let mut world = World::on(computer(800, 100 * 80));
    let first = world.unix(4000);
    let count = (0..MANY).find(|_| match world.ask(first, create_here(0)).unwrap() {
        Ok(Answer::CreateHere { .. }) => false,
        other => {
            assert_eq!(other, Err(Error::OutOfMemory));
            true
        }
    });
    assert!((6..9).contains(&count.unwrap()), "{count:?}");
    assert!(world.seen().free < 84);
}

// What a copy is.

#[test]
fn a_copy_has_the_same_contents_and_its_own_pages() {
    let mut world = World::new();
    let first = world.unix(1000);
    world
        .memory(first, map_at(0x40_0000, 2, Access::ReadWrite))
        .unwrap();
    world
        .memory(first, map_at(0x60_0000, 1, Access::Read))
        .unwrap();
    let far = 0x6fff_ffff_f000;
    world
        .memory(first, map_at(far, 1, Access::ReadWrite))
        .unwrap();
    let stack = STACK_END - PAGE_SIZE;
    for (index, address) in [0x40_0000, far, stack].into_iter().enumerate() {
        world.put(first, address, 100 + u64::try_from(index).unwrap());
    }
    // The Page at 0x40_1000 was never used.
    let copy = world.copy(first);
    let [state, pages, _] = world.note(first).unwrap();
    assert_eq!((state, world.note(copy)), (2, Some([1, pages, first])));
    world.ok(first, begin(copy));
    for unused in [0x40_1000, 0x60_0000, STACK_START] {
        assert!(!world.subject.can_reach(copy, unused, Access::Read));
        assert_eq!(world.get(copy, unused), 0);
        assert!(!world.subject.can_reach(first, unused, Access::Read));
    }
    for (address, value) in [(0x40_0000, 100), (far, 101), (stack, 102)] {
        assert_eq!(world.get(copy, address), value);
        // Neither sees what the other one writes later.
        world.put(copy, address, value + 10);
        assert_eq!(world.get(first, address), value);
        world.put(first, address, value + 20);
        assert_eq!(world.get(copy, address), value + 10);
    }
    // The access is the same.
    assert!(!world.reach(copy, 0x60_0000, Access::ReadWrite));
    let Ending::Crashed(crash) = world.how(first, copy) else {
        panic!("it has not crashed");
    };
    assert_eq!((crash.fault(), crash.address()), (14, Some(0x60_0000)));
}

#[test]
fn a_copy_has_code_that_it_can_run() {
    let mut world = World::new();
    let first = world.child_with(1, 1000);
    world.ok(1, allow_copies(first));
    let code = 0x40_0000;
    let request = Request::Fill {
        program: first,
        target: FillRange::new(range(code, 2)).unwrap(),
        source: SourceAddress::new(protocol::memory::ARCHIVE_START).unwrap(),
        access: Access::ReadExecute,
    };
    world.ok(1, request);
    world.ok(1, begin(first));
    let copy = world.fork(first);
    for address in [code, code + PAGE_SIZE] {
        assert!(world.reach(copy, address, Access::ReadExecute));
        let value = world.get(first, address);
        assert_eq!(world.get(copy, address), value);
        assert_ne!(value, 0);
    }
    assert!(!world.reach(copy, code, Access::ReadWrite));
}

#[test]
fn what_others_share_with_the_original_is_missing() {
    let mut world = World::new();
    let server = world.server("files");
    let first = world.unix_with(1000, &[(Permission::Connect, "files")]);
    world.ok(first, connect("files"));
    let page = world.map(server, 1);
    world.put(server, page, 5);
    let buffer = lend(&mut world, server, page, first);
    let own = world.map(first, 1);
    world.put(first, own, 6);
    // In the pot, the room for the slots counts only once.
    let (before, _) = world.usage(first);
    let copy = world.fork(first);
    let [_, pages, _] = world.note(copy).unwrap();
    assert_eq!(world.usage(first).0, before + pages);
    assert_eq!(pages + 2, before);

    assert_eq!(world.get(copy, own), 6);
    for access in [Access::Read, Access::ReadWrite] {
        let copy = world.fork(first);
        assert!(!world.reach(copy, buffer, access));
        assert!(matches!(world.how(first, copy), Ending::Crashed(_)));
    }
    // The original keeps its own.
    assert_eq!(world.get(first, buffer), 5);
    // The address is free in the copy.
    world
        .memory(copy, map_at(buffer, 1, Access::ReadWrite))
        .unwrap();
    assert_eq!(world.get(copy, buffer), 0);
}

/// Also if the share has ended, and the range holds only Pages of the original's own.
#[test]
fn a_range_of_a_share_that_has_ended_is_missing_too() {
    let mut world = World::new();
    let server = world.server("files");
    let first = world.unix_with(1000, &[(Permission::Connect, "files")]);
    world.ok(first, connect("files"));
    let page = world.map(server, 1);
    let buffer = lend(&mut world, server, page, first);
    world.ok(1, stop(server));
    world.put(first, buffer, 9);
    let copy = world.fork(first);
    assert!(!world.reach(copy, buffer, Access::ReadWrite));
    assert_eq!(world.get(first, buffer), 9);
}

#[test]
fn what_the_original_shares_is_copied_and_shared_with_nobody() {
    let mut world = World::new();
    let first = world.unix(1000);
    let friend = world.spawn(first, &[]);
    let page = world.map(first, 1);
    world.put(first, page, 1);
    let there = lend(&mut world, first, page, friend);
    let copy = world.fork(first);
    world.put(copy, page, 2);
    assert_eq!(world.get(friend, there), 1);
    world.put(friend, there, 3);
    assert_eq!(world.get(first, page), 3);
    assert_eq!(world.get(copy, page), 2);
    // The end of the copy, and its `unmap`, change nothing for the others.
    world.memory(copy, unmap(page, 1)).unwrap();
    world.exit(copy, 0);
    assert_eq!(world.get(friend, there), 3);
}

#[test]
fn a_copy_may_do_what_its_original_may_and_no_more() {
    let mut world = World::on(Computer {
        avx512: true,
        ..COMPUTER
    });
    let server = world.server("echo");
    let first = world.child_with(1, 2000);
    world.ok(1, allow(first, Permission::Connect, "echo"));
    world.ok(1, allow(first, Permission::Offer, "shop"));
    for request in [
        allow_copies(first),
        allow_inspect(first),
        mark_untrusted(first),
        set_name(first, "bash"),
        handle(first, &[2, 17]),
        begin(first),
    ] {
        world.ok(1, request);
    }
    world.ok(first, connect("echo"));
    world.ok(first, NOTIFICATION);
    world.listen_with(first, first);
    world.ok(first, watch(server));
    let below = world.spawn(first, &[]);

    let copy = world.copy(first);
    let (original, thread) = (world.seen().threads[&first], world.seen().threads[&copy]);
    assert_eq!(thread.priority, original.priority);
    assert_eq!(thread.avx512, original.avx512);
    assert!(world.is_marked(copy));
    world.ok(first, begin(copy));
    let name = world.ok(1, Request::NameOf { program: copy });
    let expected = Some(super::name("bash"));
    assert_eq!(name, Answer::NameOf { name: expected });
    assert_eq!(world.group(first, copy), (first, first));
    let before = set_of(&[2, 17]);
    assert_eq!(
        world.ok(copy, handle(0, &[2, 17])),
        Answer::Handle { before }
    );

    // Only slot 1.
    let seen = world.seen();
    assert!(!seen.connections.iter().any(|(client, _)| *client == copy));
    assert!(!seen.objects.contains_key(&copy) && !seen.kept.contains_key(&copy));
    assert!(seen.roots.contains(&copy));
    // `inspect` is missing.
    let look = Request::NextProgram { after: 0 };
    assert_eq!(world.refused(copy, look), Error::NotAllowed);
    world.ok(first, look);
    // The programs of the original are not those of the copy.
    assert_eq!(world.refused(copy, stop(below)), Error::NotFound);
    assert_eq!(world.refused(copy, wait(0)), Error::NotFound);
    assert_eq!(world.note(below), Some([2, 80, first]));
    // Nor what it watches.
    world.ok(1, stop(server));
    assert_eq!(world.news(copy), []);
    assert_eq!(world.news(first), [server]);

    // The same names, and nothing with the number of the original.
    world.server("echo");
    world.ok(copy, connect("echo"));
    let none = connect("none");
    assert_eq!(world.refused(copy, none), Error::NotAllowed);
    let own = offer(&std::format!("{first}/x"));
    assert_eq!(world.refused(copy, own), Error::NotAllowed);
    let refused = world.refused(copy, offer("echo"));
    assert_eq!(refused, Error::NotAllowed);
    world.ok(copy, offer("shop"));
    world.ok(copy, offer(&std::format!("{copy}/x")));
}

#[test]
fn a_copy_uses_the_kind_of_thread_of_its_original() {
    let mut world = World::on(Computer {
        avx512: true,
        ..COMPUTER
    });
    let request = Request::Create {
        limit: Limit::new(1000).unwrap(),
        priority: Priority::new(3).unwrap(),
        avx512: true,
    };
    world.ok(1, request);
    world.ok(1, allow_copies(2));
    world.ok(1, begin(2));
    let copy = world.fork(2);
    let copy = world.fork(copy);
    let thread = world.seen().threads[&copy];
    assert_eq!((thread.avx512, thread.priority), (true, 3));
}

#[test]
fn a_server_does_not_know_a_copy() {
    let mut world = World::new();
    let server = world.server("echo");
    let first = world.unix_with(1000, &[(Permission::Connect, "echo")]);
    world.ok(first, connect("echo"));
    let copy = world.fork(first);
    let page = world.map(server, 1);
    let share = MemoryRequest::Share {
        range: range(page, 1),
        access: SharedAccess::ReadWrite,
        program: copy,
    };
    assert_eq!(world.memory(server, share), Err(Error::NotFound));
    let creator = Request::Creator { program: copy };
    assert_eq!(world.refused(server, creator), Error::NotFound);
    world.ok(copy, connect("echo"));
    world.ok(server, creator);
    // Its creator is the original.
    let answer = world.answer_to(server, &creator);
    let creator = Some(number(first));
    assert_eq!(answer, Some(Ok(Answer::Creator { creator })));
}

/// A server hears of the end of a program that a client has admitted, from its start on.
#[test]
fn a_server_can_watch_a_copy_that_is_not_complete() {
    let mut world = World::new();
    let server = world.server("echo");
    let first = world.unix_with(2000, &[(Permission::Connect, "echo")]);
    world.map(first, 256);
    world.map(first, 256);
    let (copy, next) = world.copy_part(first, COPY);
    assert_ne!(next, 0);
    assert_eq!(world.refused(server, watch(copy)), Error::NotFound);
    world.ok(first, connect("echo"));
    world.ok(server, watch(copy));
    let new = world.child(first);
    world.ok(server, watch(new));
    world.ok(first, stop(copy));
    assert_eq!(world.news(server), [copy]);
    world.ok(first, begin(new));
    world.exit(new, 0);
    assert_eq!(world.news(server), [new]);
}

// `copy` in parts.

#[test]
fn a_copy_comes_in_parts_of_256_pages_in_the_order_of_the_addresses() {
    let mut world = World::new();
    let first = world.unix(3000);
    let start = world.map(first, 256);
    for index in 1..4 {
        assert_eq!(world.map(first, 256), start + index * 256 * PAGE_SIZE);
    }
    let end = start + 1024 * PAGE_SIZE;
    // The first and the last Page of each part of 64 are in use.
    let used = (0..32).map(|index| start + (index / 2 * 64 + index % 2 * 63) * PAGE_SIZE);
    let used: Vec<u64> = used.chain([STACK_END - PAGE_SIZE]).collect();
    for address in &used {
        world.put(first, *address, *address);
    }

    let mut free = world.seen().free;
    let (copy, mut next) = world.copy_part(first, COPY);
    // The first request makes the program.
    assert!((80..=80 + 256).contains(&(free - world.seen().free)));
    let (mut parts, mut changed) = (1, BTreeMap::new());
    while next != 0 {
        assert_eq!(world.note(copy).unwrap()[0], 1);
        assert!(
            next.is_multiple_of(PAGE_SIZE) || next < PAGE_SIZE,
            "{next:#x}"
        );
        free = world.seen().free;
        // What it writes into a Page counts only if that was not copied yet.
        for address in &used {
            let value = address + parts;
            world.put(first, *address, value);
            if *address >= next {
                changed.insert(*address, value);
            }
        }
        let (_, after) = world.copy_part(first, copy_on(copy, next));
        let taken = free - world.seen().free;
        assert!(taken <= 256, "{taken} in one part");
        assert!(after == 0 || after > next);
        next = after;
        parts += 1;
    }
    // 1,024 Pages and their PageTables do not fit into four parts.
    assert!((5..=7).contains(&parts), "{parts}");
    world.ok(first, begin(copy));
    for address in used {
        let value = *changed.get(&address).unwrap_or(&address);
        assert_eq!(world.get(copy, address), value, "{address:#x} of {end:#x}");
    }
    let [mine, theirs] = [first, copy].map(|program| world.note(program).unwrap()[1]);
    assert_eq!(mine, theirs);
}

#[test]
fn copy_has_its_errors_in_order() {
    let mut world = World::on(Computer {
        places: 12,
        ..COMPUTER
    });
    let first = world.unix(2900);
    world.map(first, 256);
    world.map(first, 256);
    let (copy, next) = world.copy_part(first, COPY);
    assert_ne!(next, 0);
    let complete = world.unix(900);
    let other = world.copy(complete);
    let new = world.here(first);
    let begun = world.here(first);
    world.ok(first, begin(begun));
    let ended = world.here(first);
    world.ok(first, stop(ended));
    let whole = {
        // A copy of `complete` that is complete, for that one.
        world.copy(complete)
    };
    let cases = [
        (first, [0, 1, 1, 0], invalid(Argument::Unused)),
        (first, [0, next, 0, 0], invalid(Argument::Word2)),
        (first, [0, u64::MAX, 0, 0], invalid(Argument::Word2)),
        (first, [99, next, 0, 0], Error::NotFound),
        (first, [first, next, 0, 0], Error::NotFound),
        (first, [other, next, 0, 0], Error::NotFound),
        // Only its creator can go on.
        (complete, [copy, next, 0, 0], Error::NotFound),
        (1, [copy, next, 0, 0], Error::NotFound),
        // No copy.
        (first, [new, next, 0, 0], Error::NotAllowed),
        (first, [begun, next, 0, 0], Error::NotAllowed),
        (first, [ended, 0, 0, 0], Error::NotAllowed),
        // Complete.
        (complete, [other, 0, 0, 0], Error::NotAllowed),
        (complete, [whole, next, 0, 0], Error::NotAllowed),
        // The wrong address.
        (first, [copy, 0, 0, 0], invalid(Argument::Word2)),
        (first, [copy, next + 1, 0, 0], invalid(Argument::Word2)),
        (
            first,
            [copy, next - PAGE_SIZE, 0, 0],
            invalid(Argument::Word2),
        ),
        (first, [copy, u64::MAX, 0, 0], invalid(Argument::Word2)),
    ];
    for (who, words, expected) in cases {
        let found = error(&mut world, who, COPY_NUMBER, words);
        assert_eq!(found, expected, "{who} {words:x?}");
    }
    // An address from an older answer is wrong too.
    let (_, after) = world.copy_part(first, copy_on(copy, next));
    if after != 0 {
        let error = world.refused(first, copy_on(copy, next));
        assert_eq!(error, invalid(Argument::Word2));
    }
    // An offer makes it fixed, which counts after the address.
    world.ok(first, offer(&std::format!("{first}/x")));
    if after != 0 {
        let error = world.refused(first, copy_on(copy, next));
        assert_eq!(error, invalid(Argument::Word2));
        let error = world.refused(first, copy_on(copy, after));
        assert_eq!(error, Error::NotAllowed);
    }
    // All places are in use. What the caller may not do counts first.
    while world.ask(1, create(80, 0)).unwrap().is_ok() {}
    assert_eq!(world.refused(first, COPY), Error::NotAllowed);
    assert_eq!(world.refused(complete, COPY), Error::LimitReached);
}

#[test]
fn places_count_before_memory() {
    let mut world = World::on(Computer {
        places: 3,
        ..COMPUTER
    });
    let first = world.unix(150);
    let filler = world.child(1);
    assert_eq!(world.refused(first, COPY), Error::LimitReached);
    assert_eq!(world.refused(first, create_here(0)), Error::LimitReached);
    world.ok(1, stop(filler));
    world.ok(1, wait(filler));
    assert_eq!(world.refused(first, COPY), Error::OutOfMemory);
    assert_eq!(world.refused(first, create_here(0)), Error::OutOfMemory);
}

/// A request that has copied something succeeds. The next one fails, and can be tried again.
#[test]
fn a_copy_without_room_in_the_pot_stays_as_it_is() {
    let mut world = World::new();
    let first = world.unix(1400);
    for _ in 0..3 {
        world.map(first, 200);
    }
    let last = world.map(first, 1);
    world.put(first, last, 77);
    // 687 count for the original with its 5 PageTables... and as much for the copy.
    let (own, _) = world.usage(first);
    let room = 1400 - 2 * own;
    let friend = world.here(first);
    assert!(room < 80, "the copy fits next to {friend}");
    let (copy, mut next) = world.copy_part(first, COPY);
    let mut parts = 0;
    let error = loop {
        assert!(next != 0, "there was room for all");
        match world.ask(first, copy_on(copy, next)).unwrap() {
            Ok(Answer::Copy { next: after, .. }) => {
                next = after.map_or(0, core::num::NonZero::get);
            }
            Ok(other) => panic!("{other:?}"),
            Err(error) => break error,
        }
        parts += 1;
        assert!(parts < 20, "no error comes");
    };
    assert_eq!(error, Error::OutOfMemory);
    // The answer says how far it is, so it stays the same.
    assert_eq!(
        world.refused(first, copy_on(copy, next)),
        Error::OutOfMemory
    );
    assert!(world.usage(first).0 <= 1400);

    world.ok(first, stop(friend));
    world.ok(first, wait(friend));
    while next != 0 {
        (_, next) = world.copy_part(first, copy_on(copy, next));
    }
    world.ok(first, begin(copy));
    assert_eq!(world.get(copy, last), 77);
    assert_eq!(world.usage(first), (2 * own, 0));
}

#[test]
fn a_copy_without_ram_can_be_stopped() {
    // RAM for the original and a part of the copy.
    let mut world = World::on(computer(1200, 80 * 80));
    let before = world.seen();
    let first = world.unix(4000);
    for _ in 0..3 {
        world.map(first, 200);
    }
    let own = world.usage(first);
    let free = world.seen().free;
    let (copy, mut next) = world.copy_part(first, COPY);
    let error = loop {
        match world.ask(first, copy_on(copy, next)).unwrap() {
            Ok(Answer::Copy {
                next: Some(after), ..
            }) => next = after.get(),
            Ok(other) => panic!("{other:?}"),
            Err(error) => break error,
        }
    };
    assert_eq!(error, Error::OutOfMemory);
    assert_eq!(
        world.refused(first, copy_on(copy, next)),
        Error::OutOfMemory
    );
    world.ok(first, stop(copy));
    assert_eq!(world.seen().free, free);
    // It has never run.
    assert_eq!(world.how(first, copy), Ending::Stopped);
    assert_eq!(world.usage(first), own);
    world.ok(1, stop(first));
    world.ok(1, wait(first));
    assert_eq!(world.seen(), before);
}

/// The first request makes a program of 80 Pages, so with less it fails, and there is no copy.
#[test]
fn a_first_request_that_fails_leaves_no_copy() {
    for limit in [81, 159] {
        let mut world = World::new();
        let first = world.unix(limit);
        // `refused` compares everything.
        assert_eq!(world.refused(first, COPY), Error::OutOfMemory);
        assert_eq!(world.refused(first, wait(0)), Error::NotFound);
    }
    let mut world = World::new();
    let first = world.unix(160);
    world.fork(first);
    assert_eq!(world.usage(first), (160, 0));
}

#[test]
fn only_four_requests_work_for_a_copy_that_is_not_complete() {
    let mut world = World::new();
    let first = world.child_with(1, 3000);
    world.ok(1, allow_copies(first));
    world.ok(1, allow_inspect(first));
    world.ok(1, begin(first));
    let source = world.map(first, 256);
    world.map(first, 256);
    let (copy, next) = world.copy_part(first, COPY);
    assert_ne!(next, 0);
    let others = |copy: u64| {
        vec![
            fill(copy, 0x40_0000, source, 1),
            allow(copy, Permission::Connect, &std::format!("{first}/x")),
            set_name(copy, "tool"),
            allow_inspect(copy),
            mark_untrusted(copy),
            allow_copies(copy),
            become_new(copy, &[]),
            begin(copy),
        ]
    };
    for request in others(copy) {
        let error = world.refused(first, request);
        assert_eq!(error, Error::NotAllowed, "{request:?}");
    }
    assert_eq!(world.refused(first, wait(copy)), Error::NotAllowed);
    assert_eq!(world.refused(first, wait_now(copy)), Error::NotAllowed);
    world.ok(first, handle(copy, &[5]));
    let friend = world.here(first);
    world.ok(first, set_group(copy, friend));
    assert_eq!(world.group(first, copy), (friend, first));
    let mut next = next;
    while next != 0 {
        (_, next) = world.copy_part(first, copy_on(copy, next));
    }
    // For a complete copy, all of them work, and `begin` comes last.
    let mut all = others(copy);
    all.retain(|request| !matches!(request, Request::Become { .. }));
    for request in all {
        world.ok(first, request);
    }
    assert!(world.is_marked(copy));
    let before = set_of(&[5]);
    assert_eq!(world.ok(copy, handle(0, &[])), Answer::Handle { before });

    // Those that only `init` can call, for a program that is new for somebody else.
    for request in [give_ports(copy, 1, 1), give_share(copy, 1)] {
        assert_eq!(world.refused(1, request), Error::NotFound);
    }
}

#[test]
fn a_copy_that_is_not_complete_can_be_stopped() {
    let mut world = World::in_steps();
    let first = world.unix(3000);
    world.map(first, 256);
    world.map(first, 256);
    let before = (world.usage(first), world.seen());
    for parts in 0..3 {
        let (copy, mut next) = world.copy_part(first, COPY);
        for _ in 0..parts {
            if next != 0 {
                (_, next) = world.copy_part(first, copy_on(copy, next));
            }
        }
        world.ok(first, stop(copy));
        let error = world.refused(first, copy_on(copy, next));
        assert!(matches!(error, Error::NotAllowed), "{error:?}");
        world.settle();
        assert_eq!(world.how(first, copy), Ending::Stopped);
        assert_eq!((world.usage(first), world.seen()), before);
    }
    // The end of the original takes it along.
    let (copy, next) = world.copy_part(first, COPY);
    assert_ne!(next, 0);
    world.exit(first, 0);
    world.settle();
    assert_eq!(world.note(copy), None);
    assert!(world.seen().has_nothing_of(copy));
}

/// 128 ranges, of which the first part is copied. Then they go, and new ones come behind.
#[test]
fn a_copy_has_at_most_128_ranges() {
    let mut world = World::new();
    let first = world.unix(3300);
    let at = |index: u64| 0x40_0000 + index * 5 * PAGE_SIZE;
    for index in 0..100 {
        let request = map_at(at(index), 4, Access::ReadWrite);
        world.memory(first, request).unwrap();
    }
    let (copy, next) = world.copy_part(first, COPY);
    let (_, next) = match next {
        next if next > at(40) => (copy, next),
        next => world.copy_part(first, copy_on(copy, next)),
    };
    assert!(next > at(40) && next < at(100), "{next:#x}");
    let copied = (0..100).filter(|index| at(*index) < next).count();
    for index in 0..40 {
        world.memory(first, unmap(at(index), 4)).unwrap();
    }
    // 60 are left, and with these 128.
    for index in 100..168 {
        let request = map_at(at(index), 1, Access::ReadWrite);
        world.memory(first, request).unwrap();
    }
    let mut next = next;
    let error = (0..10).find_map(|_| match world.ask(first, copy_on(copy, next)) {
        Some(Ok(Answer::Copy {
            next: Some(after), ..
        })) => {
            next = after.get();
            None
        }
        Some(Err(error)) => Some(error),
        other => panic!("{copied} ranges were copied: {other:?}"),
    });
    assert_eq!(error, Some(Error::LimitReached));
    world.ok(first, stop(copy));
    world.ok(first, wait(copy));
    // A new one works.
    world.copy(first);
}

/// The copy has some of the changes and lacks others, and nobody else is harmed.
#[test]
fn the_caller_can_change_its_ranges_between_two_requests() {
    let mut world = World::new();
    let first = world.unix(3400);
    let friend = world.spawn(first, &[]);
    let start = world.map(first, 256);
    world.map(first, 256);
    let (copy, next) = world.copy_part(first, COPY);
    assert_ne!(next, 0);
    let is_copied = next > start;
    world.put(first, next.max(start), 1);
    // The range in which the copy stands is gone, or in the middle of another one.
    world.memory(first, unmap(start, 256)).unwrap();
    world
        .memory(first, unmap(start + 256 * PAGE_SIZE, 256))
        .unwrap();
    let request = map_at(start + 100 * PAGE_SIZE, 200, Access::Read);
    world.memory(first, request).unwrap();
    let low = map_at(0x40_0000, 1, Access::ReadWrite);
    world.memory(first, low).unwrap();
    let mut next = next;
    while next != 0 {
        (_, next) = world.copy_part(first, copy_on(copy, next));
    }
    world.ok(first, begin(copy));
    if is_copied {
        // What is below the address was not there when the copy came by.
        assert!(!world.reach(copy, 0x40_0000, Access::Read));
    }
    assert_eq!(world.note(friend).unwrap()[0], 2);
    world.get(first, start + 100 * PAGE_SIZE);
}

/// Each generation is the original of the next one.
#[test]
fn a_copy_can_be_copied() {
    let mut world = World::new();
    let first = world.unix(3000);
    let page = world.map(first, 1);
    let mut family = vec![first];
    for generation in 0..8 {
        let last = *family.last().unwrap();
        world.put(last, page, generation);
        let copy = world.fork(last);
        assert_eq!(world.note(copy).unwrap()[2], last);
        assert_eq!(world.get(copy, page), generation);
        family.push(copy);
    }
    for (index, program) in family[..8].iter().enumerate() {
        assert_eq!(world.get(*program, page), u64::try_from(index).unwrap());
        assert_eq!(world.group(first, *program), (first, first));
    }
    let (used, given) = world.usage(first);
    assert_eq!((used, given), (9 * 87, 0));
}

#[test]
fn a_copy_of_an_untrusted_program_is_untrusted() {
    let mut world = World::new();
    let first = world.child_with(1, 2000);
    world.ok(1, allow_copies(first));
    world.ok(1, mark_untrusted(first));
    world.ok(1, begin(first));
    let copy = world.copy(first);
    assert!(world.is_marked(copy));
    world.ok(first, begin(copy));
    assert!(world.is_marked(copy));
    let below = world.fork(copy);
    let here = world.here(copy);
    let own_pot = world.child(copy);
    for program in [below, here, own_pot] {
        assert!(world.is_marked(program));
    }
}

#[test]
fn nobody_asks_after_the_end_of_a_program() {
    let mut world = World::new();
    let first = world.unix(1000);
    world.exit(first, 0);
    let [send, next] = [send_signal(Recipients::Pot, 0), next_signal(&[])];
    let requests = [COPY, create_here(0), handle(0, &[]), group_of(0)];
    for request in requests.into_iter().chain([send, next, wait_now(0)]) {
        assert_eq!(world.ask(first, request), Some(Err(Error::Gone)));
    }
}
