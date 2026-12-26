//! `set_name`, `allow_inspect`, `next_program`, `name_of`, `memory`, `creator` and `may_connect`.

use std::vec;

use protocol::Argument;

use super::*;

const SET_NAME: u64 = 0x2_0024;
const ALLOW_INSPECT: u64 = 0x2_0025;
const NEXT_PROGRAM: u64 = 0x2_0026;
const NAME_OF: u64 = 0x2_0027;
const MEMORY: u64 = 0x2_0028;
const CREATOR: u64 = 0x2_002a;
const MAY_CONNECT: u64 = 0x2_0038;

const NEW: u64 = 1;
const RUNNING: u64 = 2;
const ENDING: u64 = 3;
const ENDED: u64 = 4;

/// Sends a request with these words. If it fails, nothing may change.
fn reply(world: &mut World, program: u64, label: u64, words: [u64; 4]) -> Result<[u64; 4], Error> {
    let before = (world.subject.notes(), world.seen());
    let answer = world.send(program, label, words);
    match Error::decode(&answer) {
        Some(error) => {
            let after = (world.subject.notes(), world.seen());
            assert!(before == after, "it changes something");
            Err(error)
        }
        None => Ok(answer.words),
    }
}

/// Asks for the program after this number.
fn next(world: &mut World, program: u64, after: u64) -> [u64; 4] {
    reply(world, program, NEXT_PROGRAM, [after, 0, 0, 0]).unwrap()
}

/// Asks for one program that has to be there.
fn note(world: &mut World, number: u64) -> [u64; 3] {
    let [found, state, pages, creator] = next(world, 1, number - 1);
    assert_eq!(found, number);
    [state, pages, creator]
}

/// Asks for all programs, one after the other.
fn list(world: &mut World, program: u64) -> Vec<[u64; 4]> {
    let mut list = vec![];
    let mut after = 0;
    loop {
        let words = next(world, program, after);
        if words[0] == 0 {
            assert_eq!(words, [0; 4]);
            return list;
        }
        assert!(words[0] > after);
        after = words[0];
        list.push(words);
    }
}

/// Asks for a name, as text.
fn name_of(world: &mut World, program: u64, number: u64) -> Result<Option<Name>, Error> {
    let answer = world.ask(program, Request::NameOf { program: number });
    answer.unwrap().map(|answer| match answer {
        Answer::NameOf { name } => name,
        other => panic!("{other:?}"),
    })
}

fn creator_of(world: &mut World, server: u64, client: u64) -> Result<u64, Error> {
    let [creator, second, third, fourth] = reply(world, server, CREATOR, [client, 0, 0, 0])?;
    assert_eq!([second, third, fourth], [0; 3]);
    Ok(creator)
}

/// Makes a program with the permission `inspect`, and starts it.
fn inspector(world: &mut World) -> u64 {
    let child = world.child_with(1, 300);
    world.ok(1, allow_inspect(child));
    world.ok(1, begin(child));
    child
}

#[test]
fn init_is_alone_at_first() {
    let mut world = World::new();
    let all = [1, RUNNING, INIT_PAGES, 0];
    assert_eq!(list(&mut world, 1), [all]);
    assert_eq!(next(&mut world, 1, 1), [0; 4]);
}

#[test]
fn next_program_shows_all_programs_in_order() {
    let mut world = World::new();
    let first = world.spawn_large(1, 500, &[]);
    let new = world.child_with(1, 90);
    let below = world.spawn_with(first, 200);
    let last = world.child_with(below, 100);
    assert_eq!([first, new, below, last], [2, 3, 4, 5]);
    let expected = [
        [1, RUNNING, INIT_PAGES + 590, 0],
        [2, RUNNING, 80 + 200, 1],
        [3, NEW, 80, 1],
        [4, RUNNING, 80 + 100, 2],
        [5, NEW, 80, 4],
    ];
    assert_eq!(list(&mut world, 1), expected);
    // Whoever has the permission sees the same, also those above it.
    let inspector = inspector(&mut world);
    let mut expected = expected.to_vec();
    expected[0][2] += 300;
    expected.push([inspector, RUNNING, 80, 1]);
    assert_eq!(list(&mut world, inspector), expected);
}

#[test]
fn the_number_before_need_not_be_a_program() {
    let mut world = World::new();
    let children = [world.child(1), world.child(1), world.child(1)];
    for child in &children[..2] {
        world.ok(1, stop(*child));
        world.ok(1, wait(*child));
    }
    for after in 1..children[2] {
        assert_eq!(next(&mut world, 1, after)[0], children[2]);
    }
    for after in [children[2], children[2] + 1, 1 << 32, u64::MAX] {
        assert_eq!(next(&mut world, 1, after), [0; 4]);
    }
}

#[test]
fn the_order_is_that_of_the_numbers_and_not_of_the_places() {
    let mut world = World::on(Computer {
        places: 4,
        ..COMPUTER
    });
    let children = [world.child(1), world.child(1), world.child(1)];
    for old in &children[..2] {
        world.ok(1, stop(*old));
        world.ok(1, wait(*old));
    }
    // The new ones get the places in front of the one that is left.
    let new = [world.child(1), world.child(1)];
    let numbers: Vec<u64> = list(&mut world, 1).iter().map(|words| words[0]).collect();
    assert_eq!(numbers, [1, children[2], new[0], new[1]]);
}

#[test]
fn the_pages_are_those_of_usage() {
    let mut world = World::new();
    let program = world.spawn_large(1, 500, &[]);
    let words = [0, 16, 3, 0];
    assert_eq!(world.send(program, 0x1_0010, words).label, 0);
    world.child(program);
    let gone = world.child(program);
    world.ok(program, stop(gone));
    let (used, given) = world.usage(program);
    assert_eq!((used, given), (80 + 22 + 180, 180));
    assert_eq!(note(&mut world, program), [RUNNING, used, 1]);
    let (used, _) = world.usage(1);
    assert_eq!(note(&mut world, 1), [RUNNING, used, 0]);
}

#[test]
fn a_new_program_counts_what_was_copied_into_it() {
    let mut world = World::new();
    let child = world.child(1);
    let words = [child, 0x40_0000, 0, 1 << 32 | 1];
    // The archive of `init` is not at 0, so this copies nothing.
    assert!(world.send(1, 0x2_0011, words).label != 0);
    assert_eq!(note(&mut world, child), [NEW, 80, 1]);
    let words = [
        child,
        0x40_0000,
        protocol::memory::ARCHIVE_START,
        1 << 32 | 1,
    ];
    assert_eq!(world.send(1, 0x2_0011, words).label, 0);
    let [state, pages, _] = note(&mut world, child);
    assert_eq!((state, pages), (NEW, 80 + 1 + 6));
    world.ok(1, begin(child));
    assert_eq!(world.usage(child), (pages, 0));
}

#[test]
fn a_program_goes_through_all_states() {
    let mut world = World::in_steps();
    let child = world.child(1);
    assert_eq!(note(&mut world, child), [NEW, 80, 1]);
    world.ok(1, begin(child));
    assert_eq!(note(&mut world, child), [RUNNING, 80, 1]);
    world.ok(1, stop(child));
    // Its Thread is gone, and nothing else yet.
    assert_eq!(note(&mut world, child)[0], ENDING);
    let mut last = ENDING;
    loop {
        let has_more = world.step();
        let has_memory = world.seen().memory.contains(&child);
        let [state, pages, creator] = note(&mut world, child);
        assert_eq!(creator, 1);
        assert!(state >= last, "it comes back");
        if has_memory {
            assert_eq!(state, ENDING);
        }
        if state == ENDED {
            // It counts as nothing until its creator has got its limit back.
            let (_, given) = world.usage(1);
            let is_back = given == 80;
            assert!(pages == 80 && is_back || pages == 0 && !is_back, "{pages}");
        }
        last = state;
        if !has_more {
            break;
        }
    }
    assert_eq!(note(&mut world, child), [ENDED, 80, 1]);
    world.ok(1, wait(child));
    assert_eq!(next(&mut world, 1, 1), [0; 4]);
    let answer = name_of(&mut world, 1, child);
    assert_eq!(answer, Err(Error::NotFound));
}

#[test]
fn a_program_that_never_ran_can_have_ended() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, stop(child));
    assert_eq!(note(&mut world, child), [ENDED, 80, 1]);
}

#[test]
fn a_program_further_down_runs_until_its_thread_is_gone() {
    let mut world = World::in_steps();
    let mut family = vec![world.spawn_large(1, 400, &[])];
    for limit in [300, 200, 100] {
        let creator = *family.last().unwrap();
        family.push(world.spawn_with(creator, limit));
    }
    world.ok(1, stop(family[0]));
    let mut has_seen_both = false;
    loop {
        let threads = world.seen().threads;
        let list = list(&mut world, 1);
        for [number, state, ..] in &list[1..] {
            let runs = threads.contains_key(number);
            assert_eq!(*state == RUNNING, runs, "{number} has the state {state}");
        }
        // The first one is Ending as long as anything is left of the others.
        let [_, state, ..] = list[1];
        let is_left = family.iter().any(|own| world.seen().memory.contains(own));
        assert!(state == ENDING || !is_left);
        has_seen_both |= threads.len() == 3;
        if !world.step() {
            break;
        }
    }
    assert!(has_seen_both);
    // Only the first one leaves a result.
    let list = list(&mut world, 1);
    assert_eq!(list[1..], [[family[0], ENDED, 80, 1]]);
}

#[test]
fn only_programs_with_inspect_can_look() {
    let mut world = World::new();
    let plain = world.spawn_large(1, 300, &[]);
    let child = world.child(plain);
    // Not even its own programs, itself, or one that is not there.
    for number in [0, 1, plain, child, 99] {
        for label in [NEXT_PROGRAM, NAME_OF] {
            let answer = reply(&mut world, plain, label, [number, 0, 0, 0]);
            assert_eq!(answer, Err(Error::NotAllowed), "{label:#x} {number}");
        }
    }
    let answer = reply(&mut world, plain, MEMORY, [0; 4]);
    assert_eq!(answer, Err(Error::NotAllowed));

    let inspector = inspector(&mut world);
    assert_eq!(name_of(&mut world, inspector, plain), Ok(None));
    for number in [0, 99, u64::MAX] {
        let answer = name_of(&mut world, inspector, number);
        assert_eq!(answer, Err(Error::NotFound));
    }
    reply(&mut world, inspector, MEMORY, [0; 4]).unwrap();
}

#[test]
fn inspect_lets_a_program_change_nothing() {
    let mut world = World::new();
    let inspector = inspector(&mut world);
    let other = world.child(1);
    let requests = [
        begin(other),
        stop(other),
        set_name(other, "a"),
        allow_inspect(other),
        wait(other),
        watch(other),
    ];
    for request in requests {
        assert_eq!(world.refused(inspector, request), Error::NotFound);
    }
}

#[test]
fn allow_inspect_has_its_errors_in_order() {
    let mut world = World::new();
    let plain = world.spawn_large(1, 500, &[]);
    let inspector = inspector(&mut world);
    let running = world.spawn(plain, &[]);
    let new = world.child(plain);
    let of_init = world.child(1);
    let cases = [
        (plain, 99, Error::NotFound),
        (plain, of_init, Error::NotFound),
        (plain, plain, Error::NotFound),
        (inspector, new, Error::NotFound),
        (1, new, Error::NotFound),
        (1, 1, Error::NotFound),
        (1, inspector, Error::NotAllowed),
        (plain, running, Error::NotAllowed),
        // It cannot give what it does not have.
        (plain, new, Error::NotAllowed),
    ];
    for (program, child, expected) in cases {
        let answer = reply(&mut world, program, ALLOW_INSPECT, [child, 0, 0, 0]);
        assert_eq!(answer, Err(expected), "{program} {child}");
    }
}

#[test]
fn a_program_can_pass_inspect_on() {
    let mut world = World::new();
    let mut last = inspector(&mut world);
    for limit in [200, 100] {
        let child = world.child_with(last, limit);
        let answer = reply(&mut world, last, ALLOW_INSPECT, [child, 0, 0, 0]);
        assert_eq!(answer, Ok([0; 4]));
        // Doing it twice changes nothing.
        let before = (world.subject.notes(), world.seen());
        world.ok(last, allow_inspect(child));
        assert!(before == (world.subject.notes(), world.seen()));
        world.ok(last, begin(child));
        assert_eq!(next(&mut world, child, 0)[0], 1);
        last = child;
    }
    // Without `allow_inspect`, a program of one that has it has nothing.
    let other = inspector(&mut world);
    let child = world.spawn(other, &[]);
    let answer = reply(&mut world, child, MEMORY, [0; 4]);
    assert_eq!(answer, Err(Error::NotAllowed));
}

#[test]
fn the_next_program_at_this_place_has_no_name_and_no_inspect() {
    let mut world = World::on(Computer {
        places: 2,
        ..COMPUTER
    });
    let first = world.child(1);
    world.ok(1, allow_inspect(first));
    world.ok(1, set_name(first, "first"));
    world.ok(1, begin(first));
    world.ok(1, stop(first));
    world.ok(1, wait(first));
    let second = world.spawn(1, &[]);
    assert_eq!(name_of(&mut world, 1, second), Ok(None));
    let answer = reply(&mut world, second, MEMORY, [0; 4]);
    assert_eq!(answer, Err(Error::NotAllowed));
}

#[test]
fn a_name_is_there_until_nobody_asks_for_the_result() {
    let mut world = World::in_steps();
    let children = [world.child(1), world.child(1)];
    assert_eq!(name_of(&mut world, 1, 1), Ok(Some(name("init"))));
    for child in children {
        assert_eq!(name_of(&mut world, 1, child), Ok(None));
        // The second name replaces the first, and two programs can have the same.
        for text in ["a-much-longer-name", "shell"] {
            assert_eq!(world.ok(1, set_name(child, text)), Answer::SetName);
            let answer = name_of(&mut world, 1, child);
            assert_eq!(answer, Ok(Some(name(text))));
        }
    }
    let words = reply(&mut world, 1, NAME_OF, [children[0], 0, 0, 0]);
    let text = u64::from_le_bytes(*b"shell\0\0\0");
    assert_eq!(words, Ok([text, 0, 0, 0]));

    world.ok(1, begin(children[0]));
    world.ok(1, stop(children[0]));
    loop {
        let answer = name_of(&mut world, 1, children[0]);
        assert_eq!(answer, Ok(Some(name("shell"))));
        if !world.step() {
            break;
        }
    }
    world.ok(1, wait(children[0]));
    let answer = name_of(&mut world, 1, children[0]);
    assert_eq!(answer, Err(Error::NotFound));
}

#[test]
fn a_name_has_nothing_to_do_with_services() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, set_name(child, "echo"));
    world.ok(1, begin(child));
    assert_eq!(world.refused(child, offer("echo")), Error::NotAllowed);
    assert_eq!(world.refused(child, connect("echo")), Error::NotAllowed);
    assert_eq!(world.refused(1, connect("echo")), Error::NotFound);
    // Somebody else can offer it, and the names stay as they are.
    let server = world.server("echo");
    assert_eq!(name_of(&mut world, 1, server), Ok(None));
    assert_eq!(name_of(&mut world, 1, child), Ok(Some(name("echo"))));
}

#[test]
fn set_name_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let running = world.spawn(1, &[]);
    let new = world.child(creator);
    let text = |text: &[u8; 8]| u64::from_le_bytes(*text);
    let good = text(b"shell\0\0\0");
    let word = Error::InvalidArgument(Argument::Word2);
    let cases = [
        // An empty name, one with a gap, and one that is no text.
        ([99, 0, 0, 0], word),
        ([99, text(b"a\0b\0\0\0\0\0"), 0, 0], word),
        ([99, good, good, 0], word),
        ([running, u64::MAX, 0, 0], word),
        ([99, good, 0, 0], Error::NotFound),
        ([new, good, 0, 0], Error::NotFound),
        ([1, good, 0, 0], Error::NotFound),
        ([running, good, 0, 0], Error::NotAllowed),
    ];
    for (words, expected) in cases {
        let answer = reply(&mut world, 1, SET_NAME, words);
        assert_eq!(answer, Err(expected), "{words:x?}");
    }
    // Everybody can do it for its own programs, also without `inspect`.
    let answer = reply(&mut world, creator, SET_NAME, [new, good, 0, 0]);
    assert_eq!(answer, Ok([0; 4]));
    assert_eq!(name_of(&mut world, 1, new), Ok(Some(name("shell"))));
}

#[test]
fn memory_counts_pages_and_programs() {
    let mut world = World::on(computer(1200, 1300));
    let ask = |world: &mut World| {
        let free = world.seen().free;
        let [given, answer, programs, places] = reply(world, 1, MEMORY, [0; 4]).unwrap();
        // What the kernel has given is more than what programs can use.
        assert_eq!((given, answer), (1300, free));
        assert_eq!(places, world.computer.places);
        programs
    };
    assert_eq!(ask(&mut world), 1);
    let running = world.spawn_large(1, 400, &[]);
    let new = world.child(1);
    world.child(running);
    assert_eq!(ask(&mut world), 4);
    // A limit alone takes no RAM, and a range does.
    let before = world.seen().free;
    assert_eq!(world.send(running, 0x1_0010, [0, 100, 3, 0]).label, 0);
    assert!(world.seen().free <= before - 100);
    assert_eq!(ask(&mut world), 4);
    // A program that has ended is still one, until its result is taken.
    world.ok(1, stop(new));
    assert_eq!(ask(&mut world), 4);
    world.ok(1, wait(new));
    assert_eq!(ask(&mut world), 3);
    world.ok(1, stop(running));
    assert_eq!(ask(&mut world), 2);
    world.ok(1, wait(running));
    assert_eq!(ask(&mut world), 1);
}

#[test]
fn a_server_can_ask_for_the_creator_of_a_client() {
    let mut world = World::new();
    let server = world.server("echo");
    let creator = world.spawn_large(1, 300, &[(Permission::Connect, "echo")]);
    let client = world.spawn(creator, &[(Permission::Connect, "echo")]);
    // Nobody is a client before it has connected.
    for program in [creator, client] {
        let answer = creator_of(&mut world, server, program);
        assert_eq!(answer, Err(Error::NotFound));
        world.ok(program, connect("echo"));
    }
    assert_eq!(creator_of(&mut world, server, client), Ok(creator));
    assert_eq!(creator_of(&mut world, server, creator), Ok(1));
    // `init` has no creator.
    let answer = creator_of(&mut world, server, 1);
    assert_eq!(answer, Err(Error::NotFound));
    world.ok(1, connect("echo"));
    assert_eq!(creator_of(&mut world, server, 1), Ok(0));
    let request = Request::Creator { program: 1 };
    let expected = Answer::Creator { creator: None };
    assert_eq!(world.ok(server, request), expected);
}

#[test]
fn creator_answers_only_the_server_of_a_client() {
    let mut world = World::new();
    let server = world.server("echo");
    let other = world.server("other");
    let client = world.client("echo");
    let child = world.child(1);
    let cases = [
        // The client of another server.
        (other, client),
        // A client can ask neither for its server, nor for itself.
        (client, server),
        (client, client),
        (server, server),
        // A creator needs no answer, and `inspect` does not help.
        (1, client),
        (1, child),
        (1, 1),
        (server, 0),
        (server, 99),
        (server, u64::MAX),
    ];
    for (program, number) in cases {
        let answer = creator_of(&mut world, program, number);
        assert_eq!(answer, Err(Error::NotFound), "{program} {number}");
    }
}

#[test]
fn creator_answers_as_long_as_the_client_runs() {
    let mut world = World::in_steps();
    let server = world.server("echo");
    let creator = world.spawn_large(1, 300, &[]);
    world.ok(1, stop(creator));
    world.settle();
    let names = [(Permission::Connect, "echo")];
    let creator = world.spawn_large(1, 300, &names);
    let client = world.spawn(creator, &names);
    world.ok(client, connect("echo"));
    // The creator has ended, but the client runs until its turn comes.
    world.ok(1, stop(creator));
    assert_eq!(creator_of(&mut world, server, client), Ok(creator));
    while world.seen().threads.contains_key(&client) {
        assert_eq!(creator_of(&mut world, server, client), Ok(creator));
        assert!(world.step());
    }
    loop {
        let answer = creator_of(&mut world, server, client);
        assert_eq!(answer, Err(Error::NotFound));
        if !world.step() {
            break;
        }
    }
}

/// Asks whether a client may connect to a name.
fn may_connect(world: &mut World, server: u64, client: u64, text: &str) -> Result<bool, Error> {
    let [first, second, third] = name(text).words();
    let answer = reply(world, server, MAY_CONNECT, [client, first, second, third])?;
    assert!(answer == [0; 4] || answer == [1, 0, 0, 0], "{answer:?}");
    Ok(answer[0] == 1)
}

/// A server with the names `network` and `network-listen`, as `docs/spec/network.md` wants it.
fn network(world: &mut World) -> u64 {
    let names = ["network", "network-listen"].map(|name| (Permission::Offer, name));
    world.spawn(1, &names)
}

#[test]
fn a_server_can_use_names_as_permissions() {
    let mut world = World::new();
    let server = network(&mut world);
    world.ok(server, offer("network"));
    let connects = (Permission::Connect, "network");
    let listens = (Permission::Connect, "network-listen");
    // `init` gives both names, and its child can only pass on what it has.
    let creator = world.spawn_large(1, 300, &[connects, (Permission::Connect, "other")]);
    let both = world.spawn(1, &[listens, connects]);
    let one = world.spawn(creator, &[connects]);
    for client in [creator, both, one, 1] {
        world.ok(client, connect("network"));
    }
    let answers = |world: &mut World, client| {
        ["network", "network-listen"].map(|name| may_connect(world, server, client, name))
    };
    // Nobody offers the second name at first, and that does not matter.
    for is_offered in [false, true] {
        if is_offered {
            world.ok(server, offer("network-listen"));
        }
        assert_eq!(answers(&mut world, creator), [Ok(true), Ok(false)]);
        assert_eq!(answers(&mut world, both), [Ok(true), Ok(true)]);
        assert_eq!(answers(&mut world, one), [Ok(true), Ok(false)]);
        // `init` may do everything.
        assert_eq!(answers(&mut world, 1), [Ok(true), Ok(true)]);
    }
    // A program that came through the second name only.
    let only = world.spawn(1, &[listens]);
    world.ok(only, connect("network-listen"));
    assert_eq!(answers(&mut world, only), [Ok(false), Ok(true)]);
    // What else a client may do is a secret.
    let answer = may_connect(&mut world, server, creator, "other");
    assert_eq!(answer, Err(Error::NotAllowed));
}

#[test]
fn may_connect_knows_only_permissions_to_connect() {
    let mut world = World::new();
    let server = world.spawn(
        1,
        &[
            (Permission::ConnectAndOffer, "echo"),
            (Permission::Offer, "log"),
        ],
    );
    world.ok(server, offer("echo"));
    let client = world.spawn(
        1,
        &[(Permission::Connect, "echo"), (Permission::Offer, "log")],
    );
    world.ok(client, connect("echo"));
    // It may offer `log`, and not connect to it.
    let answer = may_connect(&mut world, server, client, "log");
    assert_eq!(answer, Ok(false));
    // The names that begin with the own number belong to a program without a permission.
    let own = std::format!("{server}/window");
    assert_eq!(may_connect(&mut world, server, client, &own), Ok(false));
    let others = std::format!("{client}/window");
    let answer = may_connect(&mut world, server, client, &others);
    assert_eq!(answer, Err(Error::NotAllowed));
}

/// "Errors, in order: the name is not valid: `InvalidArgument` with 2. The caller may not offer
/// this name: `NotAllowed`. The program does not run, or is no client of the caller:
/// `NotFound`."
#[test]
fn may_connect_fails_in_the_order_of_the_page() {
    let mut world = World::new();
    let server = world.server("echo");
    let other = world.server("other");
    let client = world.client("echo");
    let new = world.child(1);
    let programs = [client, server, other, new, 1, 0, 99, u64::MAX];
    for number in programs {
        // No name at all, and ones with a space and with a hole.
        for words in [[0; 3], [0x20, 0, 0], [0x61, 0, 0x61]] {
            let [first, second, third] = words;
            let words = [number, first, second, third];
            let answer = reply(&mut world, other, MAY_CONNECT, words);
            assert_eq!(answer, Err(Error::InvalidArgument(Argument::Word2)));
        }
        // A client may not offer the name, and neither may another server.
        for program in [client, other] {
            let answer = may_connect(&mut world, program, number, "echo");
            assert_eq!(answer, Err(Error::NotAllowed), "{program} {number}");
        }
        // `init` may offer everything, but nobody is its client.
        let answer = may_connect(&mut world, 1, number, "echo");
        assert_eq!(answer, Err(Error::NotFound), "{number}");
        let expected = if number == client {
            Ok(true)
        } else {
            Err(Error::NotFound)
        };
        let answer = may_connect(&mut world, server, number, "echo");
        assert_eq!(answer, expected, "{number}");
    }
    world.ok(1, stop(client));
    let answer = may_connect(&mut world, server, client, "echo");
    assert_eq!(answer, Err(Error::NotFound));
}

const POWER_OFF: u64 = 0x2_0034;
const KERNEL_TEXT: u64 = 0x2_0035;

#[test]
fn only_init_learns_how_to_switch_the_computer_off() {
    // QEMU's computer, the example of the page.
    let power_off = PowerOff {
        control_a: 0x604,
        kind_a: 0,
        control_b: 0,
        kind_b: 0,
        command: 0xb2,
        enable: 2,
    };
    let mut world = World::on(Computer {
        power_off: Some(power_off),
        ..COMPUTER
    });
    let child = world.spawn(1, &[]);
    let answer = reply(&mut world, 1, POWER_OFF, [0; 4]);
    assert_eq!(answer, Ok([0x604, 0, 0x2_00b2, 0]));
    let answer = reply(&mut world, child, POWER_OFF, [0; 4]);
    assert_eq!(answer, Err(Error::NotAllowed));

    let mut world = World::on(Computer {
        power_off: None,
        ..COMPUTER
    });
    assert_eq!(reply(&mut world, 1, POWER_OFF, [0; 4]), Ok([0; 4]));
    let child = world.spawn(1, &[]);
    let answer = reply(&mut world, child, POWER_OFF, [0; 4]);
    assert_eq!(answer, Err(Error::NotAllowed));
}

#[test]
fn init_reads_what_the_kernel_has_written_in_pieces_of_24_bytes() {
    let longest: &[u8] = &[b'~'; 2048];
    for text in [TEXT, b"", b"12345678", longest] {
        let mut world = World::on(Computer {
            kernel_text: text,
            ..COMPUTER
        });
        let mut found = Vec::new();
        loop {
            let place = u64::try_from(found.len()).unwrap();
            let [length, words @ ..] = reply(&mut world, 1, KERNEL_TEXT, [place, 0, 0, 0]).unwrap();
            let length = usize::try_from(length).unwrap();
            let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            assert!(bytes[length..].iter().all(|byte| *byte == 0));
            if length == 0 {
                break;
            }
            found.extend_from_slice(&bytes[..length]);
        }
        assert_eq!(found, text);
        // Behind the end there is nothing either, up to the last place of all.
        let answer = reply(&mut world, 1, KERNEL_TEXT, [2048, 0, 0, 0]);
        assert_eq!(answer, Ok([0; 4]));
    }
}

#[test]
fn kernel_text_checks_the_place_before_the_caller() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    let too_far = Err(Error::InvalidArgument(protocol::Argument::Word1));
    for (program, place, expected) in [
        (child, 2049, too_far),
        (1, 2049, too_far),
        (1, u64::MAX, too_far),
        (child, 0, Err(Error::NotAllowed)),
        (child, 2048, Err(Error::NotAllowed)),
    ] {
        let answer = reply(&mut world, program, KERNEL_TEXT, [place, 0, 0, 0]);
        assert_eq!(answer, expected, "{program} {place}");
    }
}
