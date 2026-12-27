//! `become` of `docs/spec/copies.md`, and the example at the end of that page.

use protocol::Argument;
use protocol::memory::{Address, Pages, Range, STACK_END, STACK_START, SharedAccess};
use protocol::programs::{FillRange, SourceAddress};

use super::*;

/// The number of `become`.
const BECOME: u64 = 60;

/// Where the new contents of all these tests lie.
const CODE: u64 = 0x40_0000;

fn invalid(argument: Argument) -> Error {
    Error::InvalidArgument(argument)
}

fn range(address: u64, pages: u64) -> Range {
    Range::new(Address::new(address).unwrap(), Pages::new(pages).unwrap()).unwrap()
}

fn signalled(signal: u64) -> Ending {
    Ending::Signalled(Signal::new(signal).unwrap())
}

/// Makes a program with one Page at [`CODE`] that starts with `value`.
fn prepare(world: &mut World, program: u64, value: u64) -> u64 {
    let source = world.map(program, 1);
    world.put(program, source, value);
    let new = world.here(program);
    let request = Request::Fill {
        program: new,
        target: FillRange::new(range(CODE, 1)).unwrap(),
        source: SourceAddress::new(source).unwrap(),
        access: Access::ReadWrite,
    };
    world.ok(program, request);
    world.memory(program, unmap(source, 1)).unwrap();
    new
}

/// Lets `owner` share one Page with `other`, and returns the number of the share.
fn share(world: &mut World, owner: u64, address: u64, other: u64) -> u64 {
    let request = MemoryRequest::Share {
        range: range(address, 1),
        access: SharedAccess::ReadWrite,
        program: other,
    };
    world.memory(owner, request).unwrap()[0]
}

fn map_shared(world: &mut World, program: u64, share: u64) -> Result<u64, Error> {
    let request = MemoryRequest::MapShared {
        share,
        address: None,
    };
    world.memory(program, request).map(|words| words[0])
}

/// The example at the end of the page. The requests to other servers are left out.
#[test]
fn the_example_of_the_page() {
    let mut world = World::new();
    world.subject.set_next_number(20);
    let shell = world.unix(8000);
    world.subject.set_next_number(31);
    let bash = world.child_with(shell, 4000);
    world.ok(shell, allow_copies(bash));
    world.ok(shell, begin(bash));
    assert_eq!((shell, bash), (20, 31));
    let old = world.map(bash, 256);
    world.map(bash, 256);

    // Step 1.
    let before = SignalSet::EMPTY;
    let answer = world.ok(31, handle(0, &[2, 17]));
    assert_eq!(answer, Answer::Handle { before });
    let heard = world.listen_with(31, 31);
    // Steps 2 to 4.
    let (copy, mut next) = world.copy_part(31, COPY);
    assert_eq!(copy, 32);
    assert_ne!(next, 0);
    while next != 0 {
        (_, next) = world.copy_part(31, copy_on(32, next));
    }
    world.ok(31, begin(32));
    // Steps 6 and 7.
    world.ok(32, group_of(0));
    assert_eq!(prepare(&mut world, 32, 77), 33);
    world.replace(32, 33, &[17]);
    assert_eq!(world.note(33), None);
    assert_eq!(world.get(32, CODE), 77);
    assert!(!world.subject.can_reach(32, old, Access::Read));
    // Steps 8 and 9. Program 32 is Ended when all of its memory is free.
    let to_group = send_signal(Recipients::Group(31), 2);
    let programs = 2;
    assert_eq!(world.ok(20, to_group), Answer::SendSignal { programs });
    // Once for the signal, and once for the end of 32.
    assert_eq!(world.signals(), [heard, heard]);
    assert_eq!(world.note(32), Some([4, 80, 31]));
    // Steps 10 and 11.
    let answer = world.ok(31, next_signal(&[2, 17]));
    let expected = Answer::NextSignal {
        signal: Signal::new(2),
        others: set_of(&[17]),
    };
    assert_eq!(answer, expected);
    let answer = world.ok(31, next_signal(&[2, 17]));
    let expected = Answer::NextSignal {
        signal: Some(Signal::CHILD),
        others: SignalSet::EMPTY,
    };
    assert_eq!(answer, expected);
    // Step 12.
    let answer = world.send(31, 0x2_003d, [0; 4]);
    assert_eq!(answer, Message::success([32, 515, 0, 0]));
}

#[test]
fn become_exchanges_the_contents_and_keeps_the_program() {
    let mut world = World::on(Computer {
        avx512: true,
        ..COMPUTER
    });
    let shell = world.unix(3000);
    let first = world.fork(shell);
    let program = world.fork(first);
    world
        .memory(program, map_at(CODE, 3, Access::ReadWrite))
        .unwrap();
    let only_old = world.map(program, 5);
    for address in [CODE, only_old, STACK_START] {
        world.put(program, address, 1);
    }
    let request = Request::CreateHere {
        priority: Priority::new(3).unwrap(),
        avx512: true,
    };
    world.ok(program, request);
    let new = world.answer_to(program, &request);
    let Some(Ok(Answer::CreateHere { program: new })) = new else {
        panic!("{new:?}");
    };
    let new = new.get();
    let fill = Request::Fill {
        program: new,
        target: FillRange::new(range(CODE, 1)).unwrap(),
        source: SourceAddress::new(CODE).unwrap(),
        access: Access::Read,
    };
    world.ok(program, fill);
    world.put(program, CODE, 2);

    let request = Request::Become {
        program: new,
        start: StartAddress::new(CODE + 0x123).unwrap(),
        argument: 99,
        signals: set_of(&[4]),
    };
    assert_eq!(world.ask(program, request), Some(Err(Error::Gone)));
    // The memory, the registers and the kind of the Thread are those of the new one.
    let thread = world.seen().threads[&program];
    assert_eq!(thread.started, Some((CODE + 0x123, STACK_END, 99)));
    assert!(thread.avx512);
    assert_eq!(thread.priority, 10, "it keeps its own");
    assert_eq!(world.get(program, CODE), 1);
    assert_eq!(world.get(program, STACK_START), 0);
    for gone in [CODE + PAGE_SIZE, only_old] {
        let free = map_at(gone, 1, Access::ReadWrite);
        world.memory(program, free).unwrap();
        assert_eq!(world.get(program, gone), 0);
    }
    // The number of the new one names nothing.
    assert_eq!(world.note(new), None);
    assert_eq!(world.refused(program, stop(new)), Error::NotFound);
    assert_eq!(world.refused(program, group_of(new)), Error::NotFound);
    assert!(world.seen().has_nothing_of(new));
    // Creator, pot and group are its own.
    assert_eq!(world.note(program).unwrap()[2], first);
    assert_eq!(world.group(shell, program), (shell, shell));
    assert_eq!(world.usage(shell).0, 3 * 80 + 3 + 2 * 6);
    // It handles what `become` has said.
    let before = set_of(&[4]);
    let answer = world.ok(program, handle(0, &[]));
    assert_eq!(answer, Answer::Handle { before });
    // The new contents can only read their Page.
    assert!(!world.reach(program, CODE, Access::ReadWrite));
    assert!(matches!(world.how(first, program), Ending::Crashed(_)));
}

#[test]
fn a_program_can_replace_itself_again_and_again() {
    let mut world = World::new();
    let program = world.unix(400);
    let before = world.usage(program);
    let mut last = None;
    for round in 0..20 {
        let new = prepare(&mut world, program, round);
        world.replace(program, new, &[]);
        assert_eq!(world.get(program, CODE), round);
        // Nothing of the older contents counts.
        let usage = world.usage(program);
        assert_eq!(usage.1, 0);
        let now = (usage, world.seen().free);
        assert!(last.is_none_or(|last| last == now), "{now:?}");
        last = Some(now);
    }
    world.memory(program, unmap(CODE, 1)).unwrap();
    assert_eq!(world.usage(program), before);
}

/// A complete copy is a new program like all others, so it can take the place of its original.
#[test]
fn a_program_can_become_its_own_copy() {
    let mut world = World::new();
    let program = world.unix(1000);
    let page = world.map(program, 1);
    world.put(program, page, 1);
    let copy = world.copy(program);
    world.put(program, page, 2);
    world.replace(program, copy, &[]);
    assert_eq!(world.get(program, page), 1);
    assert_eq!(world.usage(program), (87, 0));
}

#[test]
fn a_new_name_replaces_the_old_one() {
    for (new_name, expected) in [(None, "bash"), (Some("sed"), "sed")] {
        let mut world = World::new();
        let program = world.child_with(1, 1000);
        world.ok(1, set_name(program, "bash"));
        world.ok(1, allow_copies(program));
        world.ok(1, begin(program));
        let new = world.here(program);
        if let Some(text) = new_name {
            world.ok(program, set_name(new, text));
        }
        world.replace(program, new, &[]);
        let found = world.ok(1, Request::NameOf { program });
        let name = Some(name(expected));
        assert_eq!(found, Answer::NameOf { name });
    }
}

#[test]
fn permissions_stay_and_those_of_the_new_one_are_forgotten() {
    let mut world = World::new();
    world.server("echo");
    let program = world.child_with(1, 1000);
    world.ok(1, allow(program, Permission::Connect, "echo"));
    world.ok(1, allow(program, Permission::Offer, "shop"));
    world.ok(1, allow_copies(program));
    world.ok(1, allow_inspect(program));
    world.ok(1, begin(program));
    // The new one has got nothing but a name that the caller offers.
    let new = world.here(program);
    world.ok(program, allow(new, Permission::Connect, "shop"));
    world.replace(program, new, &[]);

    world.ok(program, Request::NextProgram { after: 0 });
    world.ok(program, handle(0, &[]));
    world.ok(program, connect("echo"));
    // Only the new one could connect to this.
    let error = world.refused(program, connect("shop"));
    assert_eq!(error, Error::NotAllowed);
    let error = world.refused(program, offer(&std::format!("{new}/x")));
    assert_eq!(error, Error::NotAllowed);
    // Before the offer, because it is fixed afterwards.
    world.copy(program);
    world.ok(program, offer("shop"));
    world.ok(program, offer(&std::format!("{program}/x")));

    // Without `inspect` and names, none come from the new one either.
    let plain = world.unix(1000);
    let new = world.here(plain);
    world.ok(plain, allow_copies(new));
    world.replace(plain, new, &[]);
    let look = Request::NextProgram { after: 0 };
    assert_eq!(world.refused(plain, look), Error::NotAllowed);
    assert_eq!(world.refused(plain, connect("echo")), Error::NotAllowed);
}

#[test]
fn programs_and_results_of_the_caller_stay() {
    let mut world = World::in_steps();
    let program = world.unix(3000);
    let early = world.spawn(program, &[]);
    world.exit(early, 1);
    world.settle();
    let lives = world.fork(program);
    let new_one = world.here(program);
    let late = world.spawn(program, &[]);
    let new = prepare(&mut world, program, 5);
    for _ in 0..3 {
        world.map(program, 256);
    }
    world.replace(program, new, &[17]);
    // Another one ends while the caller has no Thread.
    world.exit(late, 2);
    world.settle();

    for child in [lives, new_one] {
        assert_eq!(world.note(child).unwrap()[2], program);
    }
    for (child, code) in [(early, 1), (late, 2)] {
        assert_eq!(world.how(program, child), Ending::Exited { code });
    }
    world.ok(program, begin(new_one));
    world.ok(program, stop(lives));
    world.settle();
    world.ok(program, wait(lives));
    // 17 was in the new set, and so it waits.
    assert_eq!(world.waiting(program), set_of(&[17]));
}

/// Row by row, what is gone afterwards.
#[test]
fn everything_that_belongs_to_the_old_contents_is_gone() {
    let mut world = World::new();
    let server = world.server("echo");
    let program = world.unix_with(2000, &[(Permission::Connect, "echo")]);
    let child = world.spawn(program, &[]);
    let watched = [world.spawn(program, &[]), world.spawn(program, &[])];
    world.ok(program, connect("echo"));
    world.ok(program, NOTIFICATION);
    world.ok(server, watch(program));
    let theirs = world.listen_with(server, server);
    world.listen_with(program, program);
    for other in watched {
        world.ok(program, watch(other));
    }
    // One of them has ended, and the caller has not asked for it.
    world.ok(program, stop(watched[0]));
    // A Page of its own that the child has mapped.
    let page = world.map(program, 1);
    world.put(program, page, 1);
    let lent = share(&mut world, program, page, child);
    let there = map_shared(&mut world, child, lent).unwrap();
    let never = share(&mut world, program, page, child);

    let new = prepare(&mut world, program, 5);
    world.is_patient = false;
    world.replace(program, new, &[]);
    let mut events = world.events.clone();
    while world.step() {
        events.extend(world.events.iter().copied());
    }
    world.is_patient = true;
    // What it has lent to others is taken back too.
    for event in [
        Event::StopThread(program),
        Event::TakeRoot(program),
        Event::Disconnect(program),
        Event::DropNotification(program),
        Event::DestroyObjects(program),
    ] {
        let count = events.iter().filter(|found| **found == event).count();
        assert_eq!(count, 1, "{event:?} in {events:?}");
    }
    let seen = world.seen();
    assert!(seen.roots.contains(&program) && seen.endpoints.contains(&program));
    assert!(!seen.objects.contains_key(&program) && !seen.kept.contains_key(&program));
    assert!(!seen.connections.contains(&(program, server)));
    // It is no client of anybody.
    let creator = Request::Creator { program };
    assert_eq!(world.refused(server, creator), Error::NotFound);
    assert_eq!(world.refused(server, watch(program)), Error::NotFound);
    // It watches nobody.
    assert_eq!(world.news(program), []);
    world.ok(program, stop(watched[1]));
    assert_eq!(world.news(program), []);
    // The shares have ended.
    assert_eq!(map_shared(&mut world, child, never), Err(Error::NotFound));
    world.put(child, there, 9);
    assert_eq!(world.get(child, there), 9);

    // The server watches the same program, which has not ended.
    assert_eq!(world.news(server), []);
    world.ok(program, connect("echo"));
    world.ok(server, creator);
    world.exit(program, 0);
    assert!(world.signals().contains(&theirs));
    assert_eq!(world.news(server), [program]);
}

#[test]
fn a_buffer_can_be_mapped_again() {
    let mut world = World::new();
    let server = world.server("files");
    let program = world.unix_with(2000, &[(Permission::Connect, "files")]);
    world.ok(program, connect("files"));
    let page = world.map(server, 1);
    let buffer = share(&mut world, server, page, program);
    let old = map_shared(&mut world, program, buffer).unwrap();
    world.put(program, old, 42);
    let new = prepare(&mut world, program, 5);
    // It is for the caller, and not for the new program or a copy.
    let copy = world.fork(program);
    assert_eq!(map_shared(&mut world, copy, buffer), Err(Error::NotFound));
    world.replace(program, new, &[]);

    assert!(!world.subject.can_reach(program, old, Access::Read));
    // With and without a new connection, and it finds the old contents.
    let again = map_shared(&mut world, program, buffer).unwrap();
    assert_eq!(world.get(program, again), 42);
    world.put(program, again, 43);
    assert_eq!(world.get(server, page), 43);
    let twice = map_shared(&mut world, program, buffer);
    assert_eq!(twice, Err(Error::AlreadyExists));
    // The end of the server takes it away.
    world.ok(1, stop(server));
    assert_eq!(map_shared(&mut world, copy, buffer), Err(Error::NotFound));
    assert!(!world.reach(program, again, Access::Read));
}

#[test]
fn an_address_of_a_buffer_ends_the_new_contents() {
    let mut world = World::new();
    let server = world.server("files");
    let program = world.unix_with(2000, &[(Permission::Connect, "files")]);
    world.ok(program, connect("files"));
    let page = world.map(server, 1);
    let buffer = share(&mut world, server, page, program);
    let old = map_shared(&mut world, program, buffer).unwrap();
    let new = world.here(program);
    world.replace(program, new, &[]);
    assert!(!world.reach(program, old, Access::ReadWrite));
}

#[test]
fn become_has_its_errors_in_order() {
    let mut world = World::new();
    let plain = world.spawn_large(1, 1000, &[]);
    let of_plain = world.child(plain);
    let program = world.unix(3000);
    world.map(program, 256);
    world.map(program, 256);
    let new = world.here(program);
    let own_pot = world.child(program);
    let begun = world.here(program);
    world.ok(program, begin(begun));
    let ended = world.here(program);
    world.ok(program, stop(ended));
    let (partial, next) = world.copy_part(program, COPY);
    assert_ne!(next, 0);
    let other = world.unix(1000);
    let of_other = world.here(other);

    let bad = 0x7000_0000_0000;
    let cases = [
        // Every signal can be handled, so nothing is wrong with the last word.
        (
            program,
            [99, bad, u64::MAX, u64::MAX],
            invalid(Argument::Word2),
        ),
        (plain, [new, u64::MAX, 0, 0], invalid(Argument::Word2)),
        (program, [0, START, 0, 0], Error::NotFound),
        (program, [99, START, 0, 0], Error::NotFound),
        (program, [program, START, 0, 0], Error::NotFound),
        (program, [of_other, START, 0, 0], Error::NotFound),
        (plain, [new, START, 0, 0], Error::NotFound),
        (begun, [new, START, 0, 0], Error::NotFound),
        (1, [new, START, 0, 0], Error::NotFound),
        (program, [begun, START, 0, 0], Error::NotAllowed),
        (program, [ended, START, 0, 0], Error::NotAllowed),
        (program, [partial, START, 0, 0], Error::NotAllowed),
        (program, [own_pot, START, 0, 0], Error::NotAllowed),
        (plain, [of_plain, START, 0, 0], Error::NotAllowed),
    ];
    for (who, words, expected) in cases {
        let before = (world.subject.notes(), world.seen());
        let answer = world.send(who, 0x2_0000 + BECOME, words);
        assert_eq!(answer, expected.encode(), "{who} {words:x?}");
        // Nothing has changed.
        let after = (world.subject.notes(), world.seen());
        assert_eq!(before, after, "{who} {words:x?}");
    }
    // It becomes fixed in between.
    world.ok(program, offer(&std::format!("{program}/x")));
    let error = world.refused(program, become_new(new, &[]));
    assert_eq!(error, Error::NotAllowed);
    assert_eq!(world.refused(program, become_new(99, &[])), Error::NotFound);
}

#[test]
fn become_works_without_any_memory_left() {
    let mut world = World::on(computer(400, 80 * 80));
    let program = world.unix(174);
    let new = prepare(&mut world, program, 5);
    // Everything in the pot is in use, and nearly all RAM.
    let (used, _) = world.usage(program);
    assert_eq!(used, 80 + 87);
    world.map(program, 1);
    assert_eq!(world.memory(program, map(1)), Err(Error::LimitReached));
    while world.ask(1, create(80, 0)).unwrap().is_ok() {}
    assert!(world.seen().free < 84);
    world.replace(program, new, &[]);
    assert_eq!(world.get(program, CODE), 5);
    assert_eq!(world.usage(program), (87, 0));
}

/// A shell with a program that has more than 1,000 Pages, so that `become` takes several steps,
/// and a new program for that.
fn in_the_middle() -> (World<'static>, u64, u64, u64) {
    let mut world = World::in_steps();
    let shell = world.unix(4000);
    let program = world.child_with(shell, 2800);
    world.ok(shell, allow_copies(program));
    world.ok(shell, begin(program));
    for _ in 0..4 {
        world.map(program, 250);
    }
    world.ok(program, handle(0, &[2, 3, 17]));
    let new = prepare(&mut world, program, 5);
    (world, shell, program, new)
}

#[test]
fn become_happens_in_steps_and_the_program_runs_for_all_others() {
    let (mut world, shell, program, new) = in_the_middle();
    let (before, _) = world.usage(program);
    let [_, all, _] = world.note(program).unwrap();
    assert_eq!(before, all + 87);
    let heard = world.listen_with(shell, shell);
    world.ok(shell, watch(program));
    world.replace(program, new, &[2]);
    // The Thread has ended, and the number of the new one is gone.
    assert_eq!(world.stopped(), [program]);
    assert!(!world.seen().threads.contains_key(&program));
    assert_eq!(world.note(new), None);

    let mut steps = 0;
    loop {
        let free = world.seen().free;
        let threads = world.seen().threads;
        let begins = threads
            .get(&program)
            .is_some_and(|thread| thread.started.is_some());
        assert_eq!(world.note(program).unwrap()[0], 2, "it is always Running");
        assert_eq!(world.group(shell, program), (program, program));
        // The old memory counts until it is gone, and the new one all the time.
        let used = world.note(program).unwrap()[1];
        assert!((87..=all + 87).contains(&used), "{used}");
        if begins {
            break;
        }
        // Requests in its name.
        for request in [EXIT, NOTIFICATION, handle(0, &[]), wait_now(0), COPY] {
            assert_eq!(world.ask(program, request), Some(Err(Error::Gone)));
        }
        let usage = world.memory(program, MemoryRequest::Usage);
        assert_eq!(usage, Err(Error::Gone));
        assert_eq!(world.refused(shell, begin(program)), Error::NotAllowed);
        assert_eq!(world.refused(shell, wait_now(program)), Error::NotYet);
        world.step();
        assert!(world.seen().free - free <= 256, "one step frees too much");
        steps += 1;
        assert!(steps < 50, "it never begins");
    }
    assert!(steps >= 5, "1,000 Pages take more than {steps} steps");
    world.settle();
    assert!(!world.signals().contains(&heard));
    assert_eq!(world.usage(program), (87, 0));
    assert_eq!(world.news(shell), []);
    assert_eq!(world.get(program, CODE), 5);
    // It handles 2, and not 3 any more.
    world.signal_to(shell, program, 2);
    assert_eq!(world.waiting(program), set_of(&[2]));
    world.signal_to(shell, program, 3);
    world.settle();
    assert_eq!(world.how(shell, program), signalled(3));
    assert_eq!(world.news(shell), [program]);
}

/// Both count until `become` succeeds, and the old memory until it is gone.
#[test]
fn the_old_memory_counts_for_the_pot_until_it_is_gone() {
    let mut world = World::in_steps();
    let shell = world.unix(3000);
    let program = world.fork(shell);
    let new = prepare(&mut world, program, 5);
    for _ in 0..4 {
        world.map(program, 250);
    }
    let (before, _) = world.usage(shell);
    let old = world.note(program).unwrap()[1];
    assert_eq!(before, 80 + 87 + old);
    world.replace(program, new, &[]);
    let mut last = before;
    loop {
        let (used, _) = world.usage(shell);
        assert!(used <= last && last - used <= 256, "{used} after {last}");
        // Whatever still exists counts.
        let free = world.seen().free;
        assert!(
            free + used >= world.computer.pages - INIT_PAGES,
            "{free} and {used}"
        );
        last = used;
        if !world.step() {
            break;
        }
    }
    assert_eq!(world.usage(shell), (80 + 87, 0));
}

/// What counts for a pot is the sum of what counts for each program in it, also in the middle.
/// `next_program` returns what counts for the one program.
#[test]
fn next_program_counts_the_old_and_the_new_memory() {
    let (mut world, shell, program, new) = in_the_middle();
    let both = world.note(program).unwrap()[1] + world.note(new).unwrap()[1];
    assert_eq!(world.usage(program).0, both);
    world.replace(program, new, &[]);
    assert_eq!(world.note(program).unwrap()[1], both);
    // A copy of the caller sees the sum for the pot. It has begun before.
    world.settle();
    let copy = world.fork(program);
    world.map(copy, 200);
    let new = prepare(&mut world, copy, 5);
    world.replace(copy, new, &[]);
    loop {
        let sum = world.note(program).unwrap()[1] + world.note(copy).unwrap()[1];
        assert_eq!(world.usage(program).0, sum);
        if !world.step() {
            break;
        }
    }
    assert_eq!(world.note(shell).unwrap()[0], 2);
}

/// The number of the new program disappears in the first step, and names nothing afterwards. That
/// is so for a caller that ends in between, too.
#[test]
fn the_number_of_the_new_program_never_comes_back() {
    // After how many steps somebody stops the caller.
    for count in 0..8 {
        let (mut world, shell, program, new) = in_the_middle();
        world.replace(program, new, &[]);
        for _ in 0..count {
            assert_eq!(world.note(new), None);
            world.step();
        }
        world.ok(shell, stop(program));
        while world.step() {
            assert_eq!(world.note(new), None, "after {count} steps");
        }
    }
}

/// The same, for a caller that ends at once, because a signal waits that is not in the new set.
#[test]
fn the_number_disappears_if_a_signal_ends_the_caller_too() {
    let (mut world, shell, program, new) = in_the_middle();
    world.signal_to(shell, program, 2);
    world.replace(program, new, &[]);
    assert_eq!(world.note(program).unwrap()[0], 3);
    assert_eq!(world.note(new), None);
    while world.step() {
        assert_eq!(world.note(new), None);
    }
}

/// How somebody can end a program that is being replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Stop,
    Signal,
    /// Its creator ends.
    Above,
    /// `init` ends.
    Init,
}

#[test]
fn a_program_can_end_at_every_moment_of_become() {
    for end in [End::Stop, End::Signal, End::Above, End::Init] {
        for count in 0..14 {
            let (mut world, shell, program, new) = in_the_middle();
            let below = world.here(program);
            world.ok(program, begin(below));
            let last = world.spawn(program, &[]);
            world.replace(program, new, &[2]);
            for _ in 0..count {
                world.step();
            }
            match end {
                End::Stop => {
                    world.ok(shell, stop(program));
                }
                End::Signal => world.signal_to(shell, program, 3),
                End::Above => world.exit(shell, 0),
                End::Init => world.exit(1, 0),
            }
            world.settle();
            let seen = world.seen();
            for gone in [program, new, below, last] {
                assert!(seen.has_nothing_of(gone), "{gone} after {count} {end:?}");
            }
            match end {
                End::Stop => assert_eq!(world.how(shell, program), Ending::Stopped),
                End::Signal => assert_eq!(world.how(shell, program), signalled(3)),
                End::Above => {
                    world.ok(1, wait(shell));
                }
                End::Init => {
                    assert_eq!(seen.free, world.computer.pages);
                    continue;
                }
            }
            if end != End::Above {
                assert_eq!(world.usage(shell), (80, 0), "{count} {end:?}");
                world.exit(shell, 0);
                world.settle();
            }
            assert_eq!(
                world.seen().threads.keys().copied().collect::<Vec<_>>(),
                [1]
            );
        }
    }
}

/// What happens to signals that wait when the new contents handle others.
#[test]
fn signals_that_wait_stay_or_end_the_program() {
    // The signals that wait, the new set, and by which one the program ends.
    let cases: [(&[u64], &[u64], Option<u64>); 6] = [
        (&[3, 5], &[3, 5, 7], None),
        (&[3, 5], &[5], Some(3)),
        (&[3, 5], &[3], Some(5)),
        (&[64, 5, 3], &[], Some(3)),
        // This one never ends a program, and is lost.
        (&[17], &[], None),
        (&[17, 40], &[], Some(40)),
    ];
    for (waiting, handled, end) in cases {
        let mut world = World::new();
        let shell = world.unix(2000);
        let program = world.child_with(shell, 1000);
        world.ok(shell, allow_copies(program));
        world.ok(shell, begin(program));
        world.ok(program, handle(0, waiting));
        for signal in waiting {
            world.signal_to(shell, program, *signal);
        }
        let new = world.here(program);
        world.replace(program, new, handled);
        if let Some(signal) = end {
            assert_eq!(world.how(shell, program), signalled(signal));
            assert!(world.seen().has_nothing_of(new));
        } else {
            let stay = set_of(waiting).common(set_of(handled));
            assert_eq!(world.waiting(program), stay, "{waiting:?} {handled:?}");
            let before = set_of(handled);
            let answer = world.ok(program, handle(0, handled));
            assert_eq!(answer, Answer::Handle { before });
        }
    }
}

#[test]
fn signal_9_is_ignored_in_the_set_of_become() {
    let mut world = World::new();
    let program = world.unix(1000);
    let new = world.here(program);
    world.replace(program, new, &[9, 10]);
    let before = set_of(&[10]);
    let answer = world.ok(program, handle(0, &[]));
    assert_eq!(answer, Answer::Handle { before });
}

/// A signal that arrives between the steps is for the new contents.
#[test]
fn signals_in_the_middle_wait_for_the_new_contents() {
    let (mut world, shell, program, new) = in_the_middle();
    world.replace(program, new, &[2, 17]);
    world.signal_to(shell, program, 2);
    world.step();
    world.signal_to(shell, program, 17);
    world.settle();
    assert_eq!(world.waiting(program), set_of(&[2, 17]));

    // Without 17 in the set, that one is lost.
    let new = prepare(&mut world, program, 5);
    world.memory(program, unmap(CODE, 1)).unwrap();
    world.replace(program, new, &[2]);
    world.signal_to(shell, program, 17);
    world.settle();
    assert_eq!(world.waiting(program), set_of(&[2]));
}

/// The mark can only be added, whoever had it.
#[test]
fn the_mark_as_untrusted_is_only_added() {
    for (caller, other) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut world = World::new();
        let program = world.child_with(1, 1000);
        world.ok(1, allow_copies(program));
        if caller {
            world.ok(1, mark_untrusted(program));
        }
        world.ok(1, begin(program));
        let new = world.here(program);
        // All that an untrusted program creates is untrusted from the start.
        assert_eq!(world.is_marked(new), caller);
        if other {
            world.ok(program, mark_untrusted(new));
        }
        world.replace(program, new, &[]);
        assert_eq!(world.is_marked(program), caller || other);
        for new in [
            world.here(program),
            world.child(program),
            world.copy(program),
        ] {
            assert_eq!(world.is_marked(new), caller || other);
        }
    }
}

/// A program prepares others, and becomes untrusted. Otherwise, those would get around the mark.
#[test]
fn what_an_untrusted_program_has_prepared_gets_the_mark() {
    let mut world = World::new();
    let program = world.unix(2900);
    let begun = world.here(program);
    world.ok(program, begin(begun));
    let begun_copy = world.fork(program);
    let here = world.here(program);
    let own_pot = world.child(program);
    let copy = world.copy(program);
    let next = world.here(program);
    let last = world.here(program);
    world.map(program, 256);
    world.map(program, 256);
    let (partial, address) = world.copy_part(program, COPY);
    assert_ne!(address, 0);

    let bad = world.here(program);
    world.ok(program, mark_untrusted(bad));
    world.replace(program, bad, &[]);
    assert!(world.is_marked(program));
    // It cannot change these any more, so they go on without.
    assert!(!world.is_marked(begun) && !world.is_marked(begun_copy));
    for new in [here, own_pot, copy] {
        world.ok(program, begin(new));
        assert!(world.is_marked(new), "{new}");
    }
    let mut address = address;
    while address != 0 {
        (_, address) = world.copy_part(program, copy_on(partial, address));
    }
    world.ok(program, begin(partial));
    assert!(world.is_marked(partial));
    // One more `become`, with something from before the mark, does not take it away.
    world.replace(program, next, &[]);
    assert!(world.is_marked(program));
    world.replace(program, last, &[]);
    assert!(world.is_marked(program));
}

/// `become` of a program below does not mark the one above it.
#[test]
fn the_mark_never_goes_up() {
    let mut world = World::new();
    let shell = world.unix(2000);
    let copy = world.fork(shell);
    let new = world.here(copy);
    world.ok(copy, mark_untrusted(new));
    world.replace(copy, new, &[]);
    assert!(world.is_marked(copy) && !world.is_marked(shell) && !world.is_marked(1));
    let next = world.fork(shell);
    assert!(!world.is_marked(next));
}

#[test]
fn the_pot_and_the_group_stay() {
    let mut world = World::new();
    let shell = world.unix(2000);
    let copy = world.fork(shell);
    let new = prepare(&mut world, copy, 1);
    assert_eq!(world.group(shell, new), (new, shell));
    assert_eq!(world.usage(shell), (80 + 80 + 87, 0));
    world.replace(copy, new, &[]);
    assert_eq!(world.group(shell, copy), (shell, shell));
    // The number of the new one is not in the pot any more, and its group is gone.
    assert_eq!(world.usage(shell), (80 + 87, 0));
    let to_group = send_signal(Recipients::Group(new), 0);
    assert_eq!(world.refused(shell, to_group), Error::NotFound);
    let programs = 1;
    let all = world.ok(shell, send_signal(Recipients::Pot, 0));
    assert_eq!(all, Answer::SendSignal { programs });
    // The first program of a pot can be replaced too.
    let new = world.here(shell);
    world.replace(shell, new, &[]);
    assert_eq!(world.group(shell, copy), (shell, shell));
    assert_eq!(world.usage(copy), (80 + 87, 0));
    let limit = world.memory(shell, MemoryRequest::Usage).unwrap()[1];
    assert_eq!(limit, 2000);
}

#[test]
fn a_replaced_program_takes_one_place() {
    let mut world = World::on(Computer {
        places: 4,
        ..COMPUTER
    });
    let program = world.unix(2000);
    let new = world.here(program);
    world.here(program);
    assert_eq!(world.refused(program, COPY), Error::LimitReached);
    world.replace(program, new, &[]);
    world.copy(program);
    assert_eq!(world.refused(program, COPY), Error::LimitReached);
}

/// Whoever has watched the new program hears that its number is gone. The page does not say so in
/// one sentence: the number names nothing any more, and a server has to forget what it keeps for it.
#[test]
fn whoever_has_watched_the_new_program_hears_of_it() {
    let mut world = World::new();
    let server = world.server("echo");
    let program = world.unix_with(1000, &[(Permission::Connect, "echo")]);
    world.ok(program, connect("echo"));
    let new = world.here(program);
    world.ok(server, watch(new));
    let heard = world.listen_with(server, server);
    world.replace(program, new, &[]);
    assert_eq!(world.signals(), [heard]);
    assert_eq!(world.news(server), [new]);
}

/// The creator of a program that is being replaced can still share memory with it.
#[test]
fn a_creator_can_share_memory_in_the_middle() {
    let (mut world, shell, program, new) = in_the_middle();
    let page = world.map(shell, 1);
    world.put(shell, page, 11);
    let early = share(&mut world, shell, page, program);
    let old = map_shared(&mut world, program, early).unwrap();
    world.replace(program, new, &[]);
    let late = share(&mut world, shell, page, program);
    world.step();
    let later = share(&mut world, shell, page, program);
    world.settle();
    assert!(!world.subject.can_reach(program, old, Access::Read));
    for share in [early, late, later] {
        let address = map_shared(&mut world, program, share).unwrap();
        assert_eq!(world.get(program, address), 11);
    }
}

/// The creator takes a share away while its borrower is being replaced.
#[test]
fn a_share_can_end_in_the_middle() {
    for count in 0..8 {
        let (mut world, shell, program, new) = in_the_middle();
        let page = world.map(shell, 200);
        let shared = share(&mut world, shell, page, program);
        map_shared(&mut world, program, shared).unwrap();
        world.replace(program, new, &[]);
        for _ in 0..count {
            world.step();
        }
        world.memory(shell, unmap(page, 200)).unwrap();
        world.settle();
        assert_eq!(
            map_shared(&mut world, program, shared),
            Err(Error::NotFound)
        );
        assert_eq!(world.usage(program), (87, 0));
    }
}

/// `wait` of the creator is not answered by a program that only exchanges its contents.
#[test]
fn become_is_no_end_for_the_creator() {
    let (mut world, shell, program, new) = in_the_middle();
    world.kept(shell, wait(program));
    world.replace(program, new, &[]);
    world.settle();
    assert_eq!(world.answer_to(shell, &wait(program)), None);
    world.exit(program, 4);
    world.settle();
    let (ended, ending) = world.result(shell, &wait(program));
    assert_eq!((ended, ending), (program, Ending::Exited { code: 4 }));
}

/// The priority of the new one was lower, and that of the caller stays.
#[test]
fn a_fault_after_become_belongs_to_the_caller() {
    let mut world = World::new();
    let program = world.unix(1000);
    let new = prepare(&mut world, program, 3);
    world.replace(program, new, &[]);
    assert_eq!(world.seen().threads[&program].priority, 10);
    world.put(program, STACK_START, 8);
    world.crash(program);
    assert!(matches!(world.how(1, program), Ending::Crashed(_)));
}
