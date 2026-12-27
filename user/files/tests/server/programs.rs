//! Buffers, places for programs, and programs that end.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn describe_names_both_protocols() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let program = world.new_program(20, 1);
    assert_eq!(program.ask(0x5_0000, &[]), Ok([5, 2, 0, 0]));
    assert_eq!(program.ask(0x6_0000, &[]), Ok([6, 2, 0, 0]));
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

#[test]
fn there_is_room_for_128_programs() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    for number in 100..227 {
        world.new_program(number, 1).ask(0x6_0001, &[]).unwrap();
    }
    init.let_in(stream, 300).unwrap();
    init.let_into(300, "/", "/", READ_ONLY).unwrap();
    let mut late = world.new_program(300, 1);
    for label in [0x6_0001, SPACE, FOLDER, 0x5_0000] {
        assert_eq!(late.ask(label, &[]), Err(Error::LimitReached));
    }
    let other = world.new_program(301, 1);
    assert_eq!(other.ask(0x6_0001, &[]), Err(Error::LimitReached));
    // Those who are there notice nothing.
    assert_eq!(init.contents("/a"), b"abc");
    // As soon as one ends, there is room, and the admissions are still there.
    world.end(150);
    late.open_buffer();
    assert_eq!(late.read_all(stream), b"abc");
    assert_eq!(late.folder(), Ok("/".into()));
    assert_eq!(other.ask(0x6_0001, &[]), Err(Error::LimitReached));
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
