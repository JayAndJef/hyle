//! Each error, and which one counts if several apply.

use protocol::{Error, Message};
use runtime::stand_in::StandIn;

use crate::common::*;

/// Every operation, with how many words it uses.
const OPERATIONS: [(u64, usize); 15] = [
    (DESCRIBE_STREAMS, 0),
    (BUFFER_OF_STREAMS, 0),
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
    (DESCRIBE, 0),
    (BUFFER, 0),
    (MAKE, 0),
];

#[test]
fn describe_names_both_protocols() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    assert_eq!(program.ask(DESCRIBE_STREAMS, &[]), Ok([5, 3, 0, 0]));
    assert_eq!(program.ask(DESCRIBE, &[]), Ok([14, 1, 0, 0]));
}

#[test]
fn both_protocols_use_the_same_buffer_of_16_pages() {
    let root = StandIn::root();
    let world = World::new(&root);
    let mut program = world.new_program(20, 1);
    let first = program.ask(BUFFER_OF_STREAMS, &[]).unwrap();
    assert_eq!(first[1..], [16, 0, 0]);
    for label in [BUFFER, BUFFER_OF_STREAMS] {
        assert_eq!(program.ask(label, &[]), Ok(first));
    }
    program.map(first[0]);
    assert!(program.get(BUFFER_SIZE).iter().all(|byte| *byte == 0));
    let other = world.new_program(21, 1).ask(BUFFER, &[]).unwrap();
    assert_ne!(other[0], first[0]);
}

#[test]
fn without_memory_there_is_no_buffer() {
    let root = StandIn::root();
    let world = World::new(&root);
    let mut program = world.new_program(20, 1);
    program.say_hello();
    world.take_memory();
    assert_eq!(program.ask(BUFFER, &[]), Err(Error::LimitReached));
    world.set_limit(3_000);
    program.open_buffer();
    assert!(program.get(BUFFER_SIZE).iter().all(|byte| *byte == 0));
}

#[test]
fn operations_that_do_not_exist_are_unknown() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    let mut labels = vec![0, 1, 16, 0xfa17, 0x4_0010, 0x6_0010, 0x7_0010, 0xf_0010];
    labels.extend((2..16).flat_map(|number| [0x5_0000 + number, 0xe_0000 + number]));
    labels.extend([0x5_001a, 0x5_ffff, 0xe_0011, 0xe_0015, 0xe_ffff]);
    labels.extend([READ, MAKE].map(|label| label + (1 << 32)));
    labels.extend([1 << 63 | DESCRIBE, u64::MAX]);
    for label in labels {
        for words in [[0; 4], [1, 1, 1, 1], [0, 0, 0, u64::MAX]] {
            let result = program.ask(label, &words);
            assert_eq!(result, Err(Error::UnknownOperation), "{label:#x}");
        }
    }
}

/// The caller has no buffer and uses no stream, and all used words are 0 or too large. So
/// every other error applies as well.
#[test]
fn a_word_that_is_not_used_counts_before_everything_else() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    for (label, used) in OPERATIONS {
        for place in used..4 {
            for (value, others) in [(1, 0), (u64::MAX, u64::MAX)] {
                let mut words = [0; 4];
                words[..used].fill(others);
                words[place] = value;
                let result = program.ask(label, &words);
                assert_eq!(result, Err(wrong(0)), "{label:#x} {words:?}");
            }
        }
    }
}

#[test]
fn read_and_write_need_a_buffer_first() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    let (reading, writing) = program.make().unwrap();
    for label in [READ, WRITE, READ_NOW, WRITE_NOW] {
        for stream in [reading, writing, 0, 999] {
            for count in [0, 1, 65_536, 65_537, u64::MAX] {
                let result = program.ask(label, &[stream, count]);
                assert_eq!(result, Err(Error::NotAllowed));
            }
        }
    }
    program.close(reading).unwrap();
    assert_eq!(program.ask(WRITE, &[writing, 1]), Err(Error::NotAllowed));
}

#[test]
fn a_wrong_number_of_bytes_counts_before_the_stream() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    let (reading, writing) = program.make().unwrap();
    let (closed, without_reader) = program.make().unwrap();
    program.close(closed).unwrap();
    for label in [READ, WRITE, READ_NOW, WRITE_NOW] {
        for stream in [reading, writing, closed, without_reader, 0, u64::MAX] {
            for count in [0, 65_537, 1 << 32, u64::MAX] {
                let result = program.ask(label, &[stream, count]);
                assert_eq!(result, Err(wrong(2)), "{label:#x} {stream} {count}");
            }
        }
    }
}

#[test]
fn read_and_write_can_use_the_whole_buffer() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    let (reading, writing) = program.make().unwrap();
    program.write(writing, &pattern(1, 65_536)).unwrap();
    assert!(!program.read(reading, 65_536).unwrap().is_empty());
}

#[test]
fn who_is_no_user_gets_not_found() {
    let root = StandIn::root();
    let world = World::new(&root);
    let owner = world.new_program(20, 1);
    let (reading, writing) = owner.make().unwrap();
    let other = world.program(21, 1);
    let (closed, _) = other.make().unwrap();
    other.close(closed).unwrap();
    for stream in [reading, writing, closed, 0, 999, u64::MAX] {
        for (label, second) in [
            (READ, 1),
            (WRITE, 1),
            (CLOSE, 0),
            (ADMIT, 30),
            (KIND, 0),
            (READ_NOW, 1),
            (WRITE_NOW, 1),
            (READY, 3),
        ] {
            let result = other.ask(label, &[stream, second]);
            assert_eq!(result, Err(Error::NotFound), "{label:#x} {stream}");
        }
    }
    assert!(owner.uses(reading) && owner.uses(writing));
}

#[test]
fn each_end_works_in_one_direction() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    let (reading, writing) = program.make().unwrap();
    program.write_all(writing, b"x");
    assert_eq!(program.read(writing, 1), Err(Error::NotAllowed));
    assert_eq!(program.write(reading, b"y"), Err(Error::NotAllowed));
    program.close(writing).unwrap();
    assert_eq!(program.write(reading, b"y"), Err(Error::NotAllowed));
    assert_eq!(program.read_exactly(reading, 1), b"x");
}

/// 30 programs wait, so nobody else can. The other mistakes count before that.
#[test]
fn the_limit_for_waiting_counts_last() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    let (reading, writing) = program.make().unwrap();
    let (other, into_other) = world.new_program(21, 1).make().unwrap();
    let mut reads = Vec::new();
    for number in 100..130 {
        let reader = world.child(number, &program, &[reading]);
        reads.push(reader.begin_read(reading, 1));
    }
    assert!(reads.iter().all(Waiter::is_waiting));
    assert_eq!(program.read(reading, 1), Err(Error::LimitReached));
    assert_eq!(program.ask(READ, &[reading, 0]), Err(wrong(2)));
    assert_eq!(program.ask(READ, &[reading, 1, 1]), Err(wrong(0)));
    assert_eq!(program.read(other, 1), Err(Error::NotFound));
    assert_eq!(program.write(into_other, b"x"), Err(Error::NotFound));
    assert_eq!(program.read(writing, 1), Err(Error::NotAllowed));
    assert_eq!(program.write(reading, b"x"), Err(Error::NotAllowed));
    let without_buffer = world.new_program(22, 1);
    let (own, _) = without_buffer.make().unwrap();
    assert_eq!(without_buffer.read(own, 1), Err(Error::NotAllowed));
}

#[test]
fn let_in_checks_the_program_then_the_stream_then_the_limit() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    let streams = world.many_streams(&program, 4);
    let reading = streams[0];
    let bad = [0, 20, LAST_PROGRAM + 1, u64::MAX];
    for number in bad {
        assert_eq!(program.let_in(reading, number), Err(wrong(2)));
        assert_eq!(program.let_in(999, number), Err(wrong(2)));
    }
    assert_eq!(program.let_in(reading, LAST_PROGRAM), Ok(()));
    for stream in &streams[..3] {
        for number in 100..185 {
            program.let_in(*stream, number).unwrap();
        }
    }
    assert_eq!(program.let_in(reading, 185), Err(Error::LimitReached));
    assert_eq!(program.let_in(999, 185), Err(Error::NotFound));
    for number in bad {
        assert_eq!(program.let_in(reading, number), Err(wrong(2)));
        assert_eq!(program.let_in(999, number), Err(wrong(2)));
    }
}

#[test]
fn strange_badges_are_refused() {
    let root = StandIn::root();
    let world = World::new(&root);
    for badge in [0, 1 << 48 | 1, 1 << 63 | 1, u64::MAX] {
        for label in [MAKE, BUFFER, DESCRIBE_STREAMS, 77] {
            let message = Message {
                label,
                words: [0, 0, 0, 1],
                capability: None,
            };
            let answer = world.server.message(badge, message);
            assert_eq!(answer, Some(Error::NotAllowed.encode()));
        }
    }
    assert_eq!(world.free_pipes(100), MAX_PIPES);
}

#[test]
fn a_capability_that_nobody_asked_for_is_deleted() {
    let root = StandIn::root();
    let world = World::new(&root);
    let capability = world.server.capability();
    for (label, words) in [(MAKE, [0; 4]), (BUFFER, [0; 4]), (KIND, [1, 0, 0, 0])] {
        let message = Message {
            label,
            words,
            capability: Some(capability),
        };
        let answer = world.server.message(20, message).unwrap();
        assert_eq!((answer.label, answer.capability), (0, None), "{label:#x}");
        assert_eq!(world.server.held(capability), 0);
    }
}
