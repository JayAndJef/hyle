//! Buffers, places for programs, and programs that end.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use protocol::memory::Limit;
use protocol::{Error, ProgramNumber};
use runtime::root::Root;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

use crate::common::*;

#[test]
fn describe_names_both_protocols() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let program = world.new_program(20, 1);
    assert_eq!(program.ask(0x5_0000, &[]), Ok([5, 3, 0, 0]));
    assert_eq!(program.ask(0x6_0000, &[]), Ok([6, 3, 0, 0]));
}

#[test]
fn both_protocols_use_the_same_buffer() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let mut program = world.new_program(20, 1);
    let first = program.ask(0x5_0001, &[]).unwrap();
    assert_eq!(first[1..], [64, 0, 0]);
    for label in [0x6_0001, 0x5_0001] {
        assert_eq!(program.ask(label, &[]), Ok(first));
    }
    program.map(first[0]);
    // It is full of zeros at first.
    assert!(
        program
            .get(BUFFER_SIZE as u64)
            .iter()
            .all(|byte| *byte == 0)
    );
    assert_ne!(init.ask(0x6_0001, &[]).unwrap()[0], first[0]);
}

#[test]
fn a_buffer_shows_nothing_of_the_last_program() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let program = world.program(20, 1);
    program.put(&[b'x'; BUFFER_SIZE]);
    world.end(20);
    let next = world.program(21, 1);
    assert!(next.get(BUFFER_SIZE as u64).iter().all(|byte| *byte == 0));
}

#[test]
fn a_file_can_be_as_long_as_the_buffer_in_one_request() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let bytes: Vec<u8> = (0..BUFFER_SIZE)
        .map(|number| (number % 253) as u8)
        .collect();
    let (stream, _) = init.open("/a", 3 | MAKE).unwrap();
    init.write_all(stream, &bytes).unwrap();
    init.move_to(stream, 0).unwrap();
    assert_eq!(init.read_all(stream), bytes);
}

/// "If 16 programs have such a large one already, it has 16."
#[test]
fn sixteen_programs_get_a_large_buffer() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    // One of them is `init`.
    let init = world.init();
    let ask = |number| world.new_program(number, 1).ask(0x6_0001, &[]).unwrap();
    let large: Vec<_> = (100..115).map(ask).collect();
    assert!(large.iter().all(|answer| answer[1] == 64));
    let small = world.new_program(200, 1);
    let first = small.ask(0x6_0001, &[]).unwrap();
    assert_eq!(first[1], 16);
    assert_eq!(ask(201)[1], 16);
    // Its size counts, and not that of the others.
    let wrong = Error::InvalidArgument(protocol::Argument::Word2);
    assert_eq!(small.ask(READ, &[1_000, 65_537]), Err(wrong));
    assert_eq!(small.ask(READ, &[1_000, 65_536]), Err(Error::NotFound));
    // When one ends, the next new program gets a large one. Nobody's buffer changes.
    world.end(104);
    assert_eq!(small.ask(0x6_0001, &[]), Ok(first));
    assert_eq!(ask(202)[1], 64);
    assert_eq!(ask(203)[1], 16);
    init.fill("/a", b"abc");
}

/// "Or if there is no room for it, it has 16." And without room for that, it is an error.
#[test]
fn a_server_with_little_memory_gives_small_buffers() {
    let root = StandIn::root();
    let world = World::new(&root, 10);
    let init = world.init();
    init.fill("/a", b"abc");
    let server = Root::with_calls(root.client(SERVER));
    let sizes: Vec<_> = (0..200)
        .map(|room| {
            let used = server.usage().unwrap().used;
            let limit = Limit::new(used + 200 - room).unwrap();
            root.server()
                .set_limit(ProgramNumber::new(SERVER).unwrap(), limit);
            let number = 100 + room;
            let answer = world.new_program(number, 1).ask(0x6_0001, &[]);
            world.end(number);
            answer.map(|words| words[1])
        })
        .collect();
    let first_small = sizes.iter().position(|size| *size == Ok(16)).unwrap();
    let first_none = sizes.iter().position(Result::is_err).unwrap();
    assert!(sizes[..first_small].iter().all(|size| *size == Ok(64)));
    assert!(
        sizes[first_small..first_none]
            .iter()
            .all(|size| *size == Ok(16))
    );
    assert!(
        sizes[first_none..]
            .iter()
            .all(|size| *size == Err(Error::LimitReached))
    );
    // That is how much smaller it is.
    assert_eq!(first_none - first_small, 48);
    assert_eq!(init.contents("/a"), b"abc");
}

/// A small buffer changes nothing but the number of requests.
#[test]
fn a_program_with_a_small_buffer_can_do_the_same() {
    let root = StandIn::root();
    let world = World::new(&root, 4_000);
    let init = world.init();
    for number in 100..115 {
        world.new_program(number, 1).ask(0x6_0001, &[]).unwrap();
    }
    let small = world.child(200, &init, ("/", "/"), READ_WRITE);
    assert_eq!(small.ask(0x6_0001, &[]).unwrap()[1], 16);
    // Each entry takes 218 bytes, so 300 of them fit into 65,536 bytes, and 1,202 into 262,144.
    let names: Vec<_> = (0..1_300).map(|number| format!("{number:0200}")).collect();
    for name in &names {
        init.make_folder(&format!("/home/{name}")).unwrap();
    }
    let (items, more) = small.list_once("/home", "").unwrap();
    assert_eq!((items.len(), more), (300, true));
    let (items, more) = init.list_once("/home", "").unwrap();
    assert_eq!((items.len(), more), (1_202, true));
    assert_eq!(small.names("/home").as_ref(), Ok(&names));
    assert_eq!(init.names("/home").as_ref(), Ok(&names));

    let bytes: Vec<u8> = (0..200_000_u32).map(|n| (n % 251) as u8).collect();
    small.fill("/long", &bytes);
    assert!(init.contents("/long") == bytes);
    assert!(small.contents("/long") == bytes);
    let (stream, _) = small.open("/long", FOR_READING | FOR_WRITING).unwrap();
    let wrong = Error::InvalidArgument(protocol::Argument::Word2);
    for operation in [READ, WRITE] {
        assert_eq!(small.ask(operation, &[stream, 65_537]), Err(wrong));
        assert_eq!(small.ask(operation, &[stream, 65_536]).unwrap()[0], 65_536);
    }
}

/// Lets the server have so many Pages of RAM.
fn give_memory(root: &StandIn<RootStandIn>, pages: u64) {
    let server = ProgramNumber::new(SERVER).unwrap();
    root.server().set_limit(server, Limit::new(pages).unwrap());
}

/// Starts 64 programs with a buffer, `init` among them. The next one gets 4 Pages.
fn many<'w, 'a>(world: &'w World<'a>) -> Program<'w, 'a> {
    give_memory(world.root, 10_000);
    let init = world.init();
    for number in 100..163 {
        world.new_program(number, 1).ask(0x6_0001, &[]).unwrap();
    }
    init
}

/// Everything works with 4 Pages, only with more requests.
#[test]
fn a_program_with_4_pages_can_do_the_same() {
    let root = StandIn::root();
    let world = World::new(&root, 4_000);
    let init = many(&world);
    let small = world.child(300, &init, ("/", "/"), READ_WRITE);
    assert_eq!(small.room(), 16_384);
    assert_eq!(small.ask(0x5_0001, &[]).unwrap()[1], 4);

    let bytes: Vec<u8> = (0..100_000_u32).map(|n| (n % 251) as u8).collect();
    small.fill("/long", &bytes);
    assert!(init.contents("/long") == bytes);
    assert!(small.contents("/long") == bytes);
    let (stream, _) = small.open("/long", FOR_READING | FOR_WRITING).unwrap();
    for operation in [READ, WRITE, READ_NOW, WRITE_NOW, READ_AT, WRITE_AT] {
        for count in [0, 16_385, 65_536] {
            assert_eq!(small.ask(operation, &[stream, count]), Err(wrong(2)));
        }
        let [count, ..] = small.ask(operation, &[stream, 16_384]).unwrap();
        assert_eq!(count, 16_384, "{operation:#x}");
    }

    // Two paths of the greatest length lie behind each other.
    let [old, new] = ["old", "new"].map(|name| "./".repeat(510) + "/" + name);
    assert_eq!(old.len(), 1_024);
    small.fill(&old, b"x");
    assert_eq!(small.rename(&old, &new), Ok(()));
    assert_eq!(small.make_link(&new, &old), Ok(()));
    assert_eq!(small.read_link("old"), Ok(new.clone().into_bytes()));
    assert_eq!(small.contents("old"), b"x");
    assert_eq!(small.look_at("old", true).unwrap().size, 1_024);
    let folders = "./".repeat(512);
    assert_eq!(small.let_into(400, &folders, &folders, READ_WRITE), Ok(()));

    // The longest names there are.
    let names: Vec<_> = (0..200).map(|n| format!("{n:0>252}")).collect();
    for name in &names {
        init.make_link("x", &format!("/home/{name}")).unwrap();
    }
    init.fill("/home/z", b"");
    assert_eq!(small.names("/home"), Ok(vec!["z".into()]));
    let (part, more) = small.entries_once("/home", "").unwrap();
    // Each of them takes 284 bytes.
    assert_eq!((part.len(), more), (57, true));
    let all = small.entries("/home").unwrap();
    assert_eq!(all, init.entries("/home").unwrap());
    let found = all.iter().map(|member| &member.name[..]);
    assert!(found.eq(names.iter().map(String::as_bytes).chain([&b"z"[..]])));
}

/// "If 16 programs have such a large one already, […] it has 16. If 64 programs have a buffer, it
/// has 4." The stand-in for the root program lets a server share as much as it wants, so this test
/// cannot find out what happens after "about 120".
#[test]
fn later_programs_get_smaller_buffers() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    give_memory(&root, 10_000);
    init.fill("/a", b"abc");
    for count in 1..110 {
        let program = world.new_program(100 + count, 1);
        let [_, pages, ..] = program.ask(0x6_0001, &[]).unwrap();
        let expected = match count {
            ..16 => 64,
            16..64 => 16,
            _ => 4,
        };
        assert_eq!(pages, expected, "{count}");
    }
    assert_eq!(init.contents("/a"), b"abc");
}

/// "It can serve 256 programs at once. The next one gets `LimitReached`."
#[test]
fn there_is_room_for_256_programs() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    give_memory(&root, 10_000);
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    init.let_in(stream, 400).unwrap();
    init.let_into(400, "/", "/", READ_ONLY).unwrap();
    // Together with `init`, these are 255. The page leaves open what makes a program one of the
    // 256, and with a buffer it is one in any case.
    for number in 1..255 {
        let program = world.new_program(100 + number, 1);
        assert!(program.ask(0x6_0001, &[]).is_ok(), "{number}");
    }
    // The server watches program 400 already, so nobody else gets the last place.
    let other = world.new_program(401, 1);
    assert_eq!(other.ask(0x6_0001, &[]), Err(Error::LimitReached));
    assert_eq!(init.let_in(stream, 401), Err(Error::LimitReached));
    let late = world.program(400, 1);
    assert_eq!(late.read_all(stream), b"abc");
    assert_eq!(late.folder(), Ok("/".into()));
    assert_eq!(other.ask(0x6_0001, &[]), Err(Error::LimitReached));
    // Those who are there notice nothing. As soon as one ends, there is room.
    assert_eq!(init.contents("/a"), b"abc");
    world.end(150);
    assert!(other.ask(0x6_0001, &[]).is_ok());
}

/// "It can serve 256 programs at once", and what was taken back waits no more.
#[test]
fn an_admission_that_was_taken_back_uses_up_no_place() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    // All of these programs run, and none of them ever sends anything.
    for number in 0..300 {
        assert_eq!(init.let_in(stream, 1_000 + number), Ok(()), "{number}");
        assert_eq!(init.take_back(1_000 + number), Ok(()));
    }
    let program = world.child(20, &init, ("/", "/"), READ_ONLY);
    assert_eq!(program.contents("/a"), b"abc");
}

#[test]
fn the_end_of_a_program_ends_its_streams() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let start = init.free(100);
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    let (own, _) = program.open("/own", FOR_WRITING | MAKE).unwrap();
    let (shared, _) = program.open("/shared", FOR_WRITING | MAKE).unwrap();
    program.let_in(shared, 31).unwrap();
    program.let_in(own, 32).unwrap();
    let child = world.new_program(31, 20);
    assert!(child.uses(shared));
    program.write_all(own, &[b'x'; 5_000]).unwrap();
    init.remove("/own", FILE).unwrap();
    init.remove("/shared", FILE).unwrap();
    init.expect_free(100, start - 4);
    // The admission of program 32 ends with it too.
    world.end(20);
    init.expect_free(100, start - 1);
    assert!(child.uses(shared));
    world.end(31);
    init.expect_free(100, start);
}

/// "It ends with that program, and with the one that is admitted."
#[test]
fn an_admission_ends_with_the_program_that_is_admitted() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let start = init.free(100);
    let (stream, _) = init.open("/a", FOR_WRITING | MAKE).unwrap();
    init.write_all(stream, &[1; 5_000]).unwrap();
    let _new = world.new_program(20, 1);
    init.let_in(stream, 20).unwrap();
    init.let_into(20, "/", "/", READ_ONLY).unwrap();
    init.close(stream).unwrap();
    init.remove("/a", FILE).unwrap();
    // Program 20 has never sent anything, and could still read the file.
    init.expect_free(100, start - 3);
    world.end(20);
    init.expect_free(100, start);
    // "When the program has ended, that is not needed, but does no harm."
    assert_eq!(init.take_back(20), Ok(()));

    // An admission after the end keeps nothing alive either.
    let (stream, _) = init.open("/a", FOR_WRITING | MAKE).unwrap();
    assert_eq!(init.let_in(stream, 20), Ok(()));
    init.close(stream).unwrap();
    init.remove("/a", FILE).unwrap();
    init.expect_free(100, start);
}

#[test]
fn several_programs_can_end_before_the_server_hears_of_it() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let start = init.free(100);
    for number in 20..25 {
        let program = world.child(number, &init, ("/", "/"), READ_WRITE);
        program.open("/a", FOR_WRITING | MAKE).unwrap();
    }
    init.remove("/a", FILE).unwrap();
    init.expect_free(100, start - 1);
    for number in 20..25 {
        root.end(number);
    }
    world.server.signal(1);
    init.expect_free(100, start);
    // A signal without a reason does no harm.
    world.server.signal(1);
    world.server.signal(1 << 63);
    init.expect_free(100, start);
}

/// A request of a program that has ended can still arrive. The server must keep nothing for it.
#[test]
fn a_program_that_has_ended_gets_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    let program = world.child(20, &init, ("/", "/"), READ_WRITE);
    world.end(20);
    assert_eq!(program.ask(0x6_0001, &[]), Err(Error::Gone));
    // It may be admitted, because the server cannot know that it has ended.
    init.let_in(stream, 20).unwrap();
    init.let_into(20, "/", "/", READ_WRITE).unwrap();
    assert_eq!(program.ask(0x5_0001, &[]), Err(Error::Gone));
    assert!(program.look_up("/").is_err());
    assert_eq!(init.contents("/a"), b"");
}

/// The files outlive the program that has made them.
#[test]
fn files_stay_when_their_program_ends() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let program = world.child(20, &init, ("/home", "/home"), READ_WRITE);
    program.fill("a", b"abc");
    let (stream, _) = program.open("b", FOR_WRITING | MAKE).unwrap();
    program.write_all(stream, b"half").unwrap();
    world.end(20);
    assert_eq!(init.contents("/home/a"), b"abc");
    assert_eq!(init.contents("/home/b"), b"half");
}
