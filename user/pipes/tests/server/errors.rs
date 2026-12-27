//! Every error of both pages, and which one counts first.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn both_protocols_say_who_they_are() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(31);
    assert_eq!(program.ask(0xe_0000, &[]), Ok([14, 1, 0, 0]));
    assert_eq!(program.ask(0x5_0000, &[]), Ok([5, 3, 0, 0]));
}

#[test]
fn there_is_one_buffer_for_both_protocols() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(31);
    let buffer = program.ask(0xe_0001, &[]).unwrap();
    assert_eq!(buffer[1..], [PAGES, 0, 0]);
    assert_eq!(program.ask(0x5_0001, &[]), Ok(buffer));
    assert_eq!(world.used(), PAGES);
    let other = world.program(32).ask(0x5_0001, &[]).unwrap();
    assert_ne!(other[0], buffer[0]);
}

#[test]
fn other_operations_are_unknown() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(31);
    for label in [
        0,
        16,
        0xe_0002,
        0xe_000f,
        0xe_0011,
        0x5_0002,
        0x5_001a,
        0x6_0010,
        0x1_000e_0010,
        u64::MAX,
    ] {
        let answer = program.ask(label, &[1, 1, 1, 1]);
        assert_eq!(answer, Err(Error::UnknownOperation), "{label:#x}");
    }
}

/// Also if other words are wrong, and if the stream does not exist.
#[test]
fn unused_words_must_be_0() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(31);
    let requests = [
        (0xe_0000, 0),
        (0xe_0001, 0),
        (MAKE, 0),
        (0x5_0000, 0),
        (0x5_0001, 0),
        (READ, 2),
        (WRITE, 2),
        (CLOSE, 1),
        (ADMIT, 2),
        (TAKE_BACK, 1),
        (KIND, 1),
        (READ_NOW, 2),
        (WRITE_NOW, 2),
        (READY, 2),
        (LISTEN, 0),
    ];
    for (label, used) in requests {
        for place in used..4 {
            let mut words = [0; 4];
            words[place] = 1;
            let answer = program.ask(label, &words);
            assert_eq!(answer, Err(wrong(0)), "{label:#x} with word {place}");
        }
    }
    assert_eq!(world.used(), 0);
}

/// The errors of `read` and `write` in the order of the page.
#[test]
fn the_first_error_of_read_and_write_counts() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(31);
    let (reading, writing) = program.make().unwrap();
    for (label, wrong_stream) in [
        (READ, writing),
        (WRITE, reading),
        (READ_NOW, writing),
        (WRITE_NOW, reading),
    ] {
        let fresh = world.program(32 + label);
        // 1: no buffer.
        for words in [
            [wrong_stream, 0],
            [99, SIZE + 1],
            [99, 1],
            [wrong_stream, 1],
        ] {
            assert_eq!(fresh.ask(label, &words), Err(Error::NotAllowed));
        }
        program.buffer();
        // 2: the number of bytes.
        for count in [0, SIZE + 1, u64::MAX] {
            for stream in [99, wrong_stream] {
                assert_eq!(program.ask(label, &[stream, count]), Err(wrong(2)));
            }
        }
        // 3: no user of the stream.
        for stream in [0, 99, u64::MAX] {
            assert_eq!(program.ask(label, &[stream, 1]), Err(Error::NotFound));
        }
        // 4: the other direction.
        for count in [1, SIZE] {
            let answer = program.ask(label, &[wrong_stream, count]);
            assert_eq!(answer, Err(Error::NotAllowed));
        }
    }
}

#[test]
fn a_program_that_is_no_user_finds_no_stream() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    let stranger = world.program(31);
    stranger.buffer();
    for stream in [reading, writing, 0, 3, u64::MAX] {
        assert_eq!(stranger.ask(READ, &[stream, 1]), Err(Error::NotFound));
        assert_eq!(stranger.ask(WRITE, &[stream, 1]), Err(Error::NotFound));
        assert_eq!(stranger.close(stream), Err(Error::NotFound));
        assert_eq!(stranger.let_in(stream, 32), Err(Error::NotFound));
        assert_eq!(stranger.ask(KIND, &[stream]), Err(Error::NotFound));
    }
}

#[test]
fn kind_tells_the_ends_apart() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    assert_eq!(shell.ask(KIND, &[reading]), Ok([3, 1, 0, 0]));
    assert_eq!(shell.ask(KIND, &[writing]), Ok([3, 2, 0, 0]));
    shell.close(reading).unwrap();
    assert_eq!(shell.ask(KIND, &[reading]), Err(Error::NotFound));
    assert_eq!(shell.ask(KIND, &[writing]), Ok([3, 2, 0, 0]));
}

#[test]
fn the_program_counts_before_the_stream() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, _) = shell.make().unwrap();
    for stream in [reading, 99] {
        for program in [0, 1 << 48, u64::MAX, SHELL] {
            assert_eq!(shell.let_in(stream, program), Err(wrong(2)));
        }
    }
    assert_eq!(shell.let_in(99, 31), Err(Error::NotFound));
    assert_eq!(shell.let_in(reading, (1 << 48) - 1), Ok(()));
}

#[test]
fn take_back_has_no_other_errors() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(31);
    for other in [0, 31, 77, 1 << 48, u64::MAX] {
        program.take_back(other);
    }
}

#[test]
fn a_program_can_use_64_streams() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let mut last = (0, 0);
    for pipe in 0..32 {
        last = shell.make().unwrap();
        // Numbers start at 1, and none comes twice.
        assert_eq!(last, (2 * pipe + 1, 2 * pipe + 2));
    }
    assert_eq!(shell.make(), Err(Error::LimitReached));
    // With 63 streams, there is still no room for two.
    shell.close(last.0).unwrap();
    assert_eq!(shell.make(), Err(Error::LimitReached));
    shell.close(last.1).unwrap();
    assert_eq!(shell.make(), Ok((65, 66)));
}

#[test]
fn there_can_be_128_pipes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let makers: Vec<_> = (0..8).map(|index| world.program(40 + index)).collect();
    for maker in &makers {
        for _ in 0..16 {
            assert!(maker.make().is_ok());
        }
    }
    assert_eq!(world.used(), 128 * PAGES);
    let late = world.program(50);
    assert_eq!(late.make(), Err(Error::LimitReached));
    // A pipe with one end still counts.
    makers[0].close(1).unwrap();
    assert_eq!(late.make(), Err(Error::LimitReached));
    makers[0].close(2).unwrap();
    assert_eq!(late.make(), Ok((257, 258)));
    assert_eq!(late.make(), Err(Error::LimitReached));
}

/// Both would apply. The page lists `LimitReached` first.
#[test]
fn a_limit_counts_before_missing_memory() {
    let root = StandIn::root();
    let world = World::with_limit(&root, OWN_PAGES + 32 * PAGES);
    let shell = world.shell();
    for _ in 0..32 {
        shell.make().unwrap();
    }
    assert_eq!(shell.make(), Err(Error::LimitReached));
    assert_eq!(world.program(31).make(), Err(own(FULL)));
}

#[test]
fn a_program_can_have_256_admissions_waiting() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    for program in 100..228 {
        shell.let_in(reading, program).unwrap();
        shell.let_in(writing, program).unwrap();
    }
    assert_eq!(shell.let_in(reading, 228), Err(Error::LimitReached));
    assert_eq!(shell.let_in(99, 228), Err(Error::NotFound));
    // The same again changes nothing.
    assert_eq!(shell.let_in(reading, 100), Ok(()));
    shell.take_back(100);
    assert_eq!(shell.let_in(reading, 228), Ok(()));
}
