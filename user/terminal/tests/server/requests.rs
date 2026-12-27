//! The requests and their errors, in the order in which the pages list them.

use protocol::screen::Cell;
use protocol::streams::{self, Direction, Kind, MAX_ADMISSIONS};
use protocol::terminal::{
    self as own, Answer, BUFFER_PAGES, INPUT, MAX_CLIENTS, OUTPUT, Request, Size, Way,
};
use protocol::{Argument, Error, Failure, Message, ProgramNumber};
use runtime::stand_in::StandIn;

use crate::common::{BUFFER, INIT, SHELL, World, ctrl, keys, number, refused};

/// Every operation of both protocols, with how many words it uses.
const OPERATIONS: [(u64, usize); 25] = [
    (0x7_0000, 0),
    (0x7_0001, 0),
    (0x7_0010, 1),
    (0x7_0011, 0),
    (0x7_0012, 1),
    (0x7_0013, 0),
    (0x7_0014, 0),
    (0x7_0015, 0),
    (0x7_0016, 2),
    (0x7_0017, 0),
    (0x7_0018, 1),
    (0x7_0019, 0),
    (0x7_001a, 0),
    (0x5_0000, 0),
    (0x5_0001, 0),
    (0x5_0010, 2),
    (0x5_0011, 2),
    (0x5_0012, 1),
    (0x5_0013, 2),
    (0x5_0014, 1),
    (0x5_0015, 1),
    (0x5_0016, 2),
    (0x5_0017, 2),
    (0x5_0018, 2),
    (0x5_0019, 0),
];

/// A message without a capability.
const fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

/// The answer to an argument that can never be right.
const fn wrong(argument: Argument) -> Option<Message> {
    Some(Error::InvalidArgument(argument).encode())
}

#[test]
fn it_speaks_two_protocols() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    // Also with somebody who may do nothing else.
    let stranger = world.program(40);
    let version = own::VERSION;
    let answer = stranger.ask(Request::Describe);
    assert_eq!(answer, Ok(Answer::Describe { version }));
    let version = streams::VERSION;
    let answer = stranger.ask(streams::Request::Describe);
    assert_eq!(answer, Ok(streams::Answer::Describe { version }));
}

#[test]
fn unknown_operations_come_before_everything_else() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let labels = [
        0,
        0x7_0002,
        0x7_000f,
        0x7_001b,
        0x7_ffff,
        0x5_0002,
        0x5_000f,
        0x5_001a,
        0x5_ffff,
        0x4_0010,
        0x6_0010,
        0x8_0012,
        (1 << 32) | 0x7_0010,
        u64::MAX,
    ];
    for label in labels {
        for words in [[0; 4], [u64::MAX; 4]] {
            for program in [SHELL, 40] {
                let answer = world.server.message(program, message(label, words));
                let unknown = Some(Error::UnknownOperation.encode());
                assert_eq!(answer, unknown, "{label:#x} {words:?}");
            }
        }
    }
}

#[test]
fn words_that_are_not_used_must_be_0() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    for (label, used) in OPERATIONS {
        for place in used..4 {
            // The others are wrong too, or a stranger asks. That counts later.
            let mut words = [0; 4];
            words[place] = 1;
            for program in [SHELL, 40, INIT] {
                let answer = world.server.message(program, message(label, words));
                let expected = wrong(Argument::Unused);
                assert_eq!(answer, expected, "{label:#x} {words:?}");
            }
        }
    }
}

/// The root program gives nobody a badge with the number of a second Thread.
#[test]
fn strange_badges_are_refused() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    for badge in [0, (1 << 48) | SHELL] {
        let answer = world.server.message(badge, message(0x7_0015, [0; 4]));
        assert_eq!(answer, Some(Error::NotAllowed.encode()));
    }
}

#[test]
fn there_is_one_buffer_for_both_protocols() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    for program in [world.shell(), world.program(40), world.program(INIT)] {
        let Ok(Answer::Buffer(buffer)) = program.ask(Request::Buffer) else {
            panic!("no buffer for {}", program.number);
        };
        assert_eq!(buffer.pages, BUFFER_PAGES);
        let answer = program.ask(streams::Request::Buffer);
        assert_eq!(answer, Ok(streams::Answer::Buffer(buffer)));
        let mapping = program.open_buffer().unwrap();
        assert_eq!(mapping.size() as u64, BUFFER);
    }
}

#[test]
fn control_names_the_controller() {
    let root = StandIn::root();
    let world = World::without_shell(&root, 80, 25);
    let shell = world.shell();
    assert_eq!(shell.next_stop(), refused(Error::NotAllowed));
    // Nothing is known of it, and it need not even exist.
    assert_eq!(world.control(INIT, SHELL), Ok(()));
    assert_eq!(shell.next_stop(), Ok(None));
    shell.print("$ ");
    assert_eq!(world.grid.row(0), "$");
    world.enter("ls\n");
    assert_eq!(shell.read_text(100), "ls\n");
    assert_eq!(world.control(INIT, ProgramNumber::MAX), Ok(()));
}

#[test]
fn control_refuses_wrong_numbers_and_everybody_but_init() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    for number in [0, ProgramNumber::MAX + 1, u64::MAX] {
        for program in [INIT, SHELL, 40] {
            let request = message(0x7_0010, [number, 0, 0, 0]);
            let answer = world.server.message(program, request);
            assert_eq!(answer, wrong(Argument::Word1));
        }
    }
    for program in [SHELL, 40] {
        assert_eq!(world.control(program, 40), refused(Error::NotAllowed));
    }
    assert_eq!(world.shell().next_stop(), Ok(None));
}

#[test]
fn a_new_controller_takes_everything_from_the_old_one() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let old = world.shell();
    let cat = world.tool(31);
    // An admission that is used stays.
    cat.print("x");
    old.set_way(Way::Keys).unwrap();
    // It has no buffer without this, which would be another reason to refuse.
    old.buffer();
    assert_eq!(world.control(INIT, 21), Ok(()));
    let not_allowed = Error::NotAllowed;
    assert_eq!(old.next_key(), refused(not_allowed));
    assert_eq!(old.next_stop(), refused(not_allowed));
    assert_eq!(old.set_way(Way::Keys), refused(not_allowed));
    assert_eq!(old.ask(Request::Size), refused(not_allowed));
    assert_eq!(old.result(&old.read(100)), Some(refused(Error::NotFound)));
    let new = world.program(21);
    assert_eq!(new.next_stop(), Ok(None));
    // The terminal reads by lines again.
    let reading = new.read(100);
    world.enter("one\n");
    assert_eq!(new.text(&reading), "one\n");
    cat.print("y");
    world.press([ctrl('c')]);
    assert!(new.next_stop().unwrap().is_some());
}

/// `init` can also name itself.
#[test]
fn init_uses_no_stream_unless_it_is_the_controller() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let init = world.program(INIT);
    let kind = streams::Request::Kind { stream: OUTPUT };
    assert_eq!(init.ask(Request::Size), refused(Error::NotAllowed));
    assert_eq!(init.ask(kind), refused(Error::NotFound));
    assert_eq!(world.control(INIT, INIT), Ok(()));
    let size = Size {
        columns: 80,
        rows: 25,
    };
    assert_eq!(init.ask(Request::Size), Ok(Answer::Size(size)));
    init.print("hi");
    assert_eq!(world.grid.row(0), "hi");
}

#[test]
fn set_keys_refuses_in_order() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (editor, other) = (world.tool(31), world.tool(32));
    editor.set_way(Way::Keys).unwrap();
    for way in [2, u64::MAX] {
        for program in [SHELL, 31, 32, 40] {
            let answer = world
                .server
                .message(program, message(0x7_0012, [way, 0, 0, 0]));
            assert_eq!(answer, wrong(Argument::Word1));
        }
    }
    // Who may not read hears nothing of the one with the keys.
    for way in [Way::Lines, Way::Keys] {
        assert_eq!(world.program(40).set_way(way), refused(Error::NotAllowed));
    }
    assert_eq!(other.set_way(Way::Keys), refused(Error::AlreadyExists));
    // Nothing has changed.
    world.press(keys("a"));
    assert_eq!(editor.all_keys(), keys("a"));
}

/// A program that may only print has nothing to do with keys.
#[test]
fn the_output_alone_is_not_enough_for_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let tool = world.tool(31);
    let close = streams::Request::Close { stream: INPUT };
    assert_eq!(tool.ask(close), Ok(streams::Answer::Close));
    let refusal = refused(Error::NotAllowed);
    assert_eq!(tool.set_way(Way::Keys), refusal);
    assert_eq!(tool.next_key().map(drop), refusal);
    let notification = world.server.notification();
    let listen = Request::Listen { notification };
    assert_eq!(tool.ask(listen).map(drop), refusal);
    assert!(tool.ask(Request::Size).is_ok());
}

#[test]
fn size_is_for_the_users_of_any_stream() {
    let root = StandIn::root();
    let world = World::new(&root, 106, 33);
    let size = Ok(Answer::Size(Size {
        columns: 106,
        rows: 33,
    }));
    assert_eq!(world.shell().ask(Request::Size), size);
    for (tool, closed) in [(31, INPUT), (32, OUTPUT)] {
        let tool = world.tool(tool);
        let close = streams::Request::Close { stream: closed };
        tool.ask(close).unwrap();
        assert_eq!(tool.ask(Request::Size), size);
        let stream = INPUT + OUTPUT - closed;
        tool.ask(streams::Request::Close { stream }).unwrap();
        assert_eq!(tool.ask(Request::Size), refused(Error::NotAllowed));
    }
    let stranger = world.program(40).ask(Request::Size);
    assert_eq!(stranger, refused(Error::NotAllowed));
}

#[test]
fn both_streams_say_what_they_are() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (tool, stranger) = (world.tool(31), world.program(40));
    for (stream, direction) in [(INPUT, Direction::Read), (OUTPUT, Direction::Write)] {
        let request = streams::Request::Kind { stream };
        let kind = Kind::Terminal;
        assert_eq!(
            tool.ask(request),
            Ok(streams::Answer::Kind { kind, direction })
        );
        assert_eq!(stranger.ask(request), refused(Error::NotFound));
    }
    for stream in [0, 3, u64::MAX] {
        let request = streams::Request::Kind { stream };
        assert_eq!(tool.ask(request), refused(Error::NotFound));
    }
}

/// `read` and `write` have the same errors, apart from the stream that is right.
#[test]
fn reading_and_writing_refuse_in_order() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (user, stranger) = (world.tool(31), world.program(40));
    for (label, right, other) in [(0x5_0010, INPUT, OUTPUT), (0x5_0011, OUTPUT, INPUT)] {
        let ask = |program, stream, count| {
            let request = message(label, [stream, count, 0, 0]);
            world.server.message(program, request)
        };
        let without_buffer = 50 + right;
        world.tool(without_buffer);
        for (stream, count) in [(right, 1), (right, 0), (3, BUFFER + 1), (other, 1)] {
            for program in [without_buffer, 60 + right] {
                let answer = ask(program, stream, count);
                assert_eq!(answer, Some(Error::NotAllowed.encode()));
            }
        }
        user.buffer();
        stranger.buffer();
        for count in [0, BUFFER + 1, u64::MAX] {
            for stream in [right, other, 3] {
                for program in [31, 40] {
                    let answer = ask(program, stream, count);
                    assert_eq!(answer, wrong(Argument::Word2));
                }
            }
        }
        let not_found = Some(Error::NotFound.encode());
        assert_eq!(ask(31, 3, 1), not_found);
        assert_eq!(ask(31, 0, 1), not_found);
        assert_eq!(ask(40, right, 1), not_found);
        assert_eq!(ask(40, other, 1), not_found);
        assert_eq!(ask(31, other, 1), Some(Error::NotAllowed.encode()));
    }
    // Nothing of this has printed anything.
    assert!(
        world
            .grid
            .cells()
            .iter()
            .all(|cell| *cell == Cell::new(' '))
    );
}

#[test]
fn a_whole_buffer_is_read_and_written_at_once() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 3);
    let tool = world.tool(31);
    let mut text = "x\n".repeat(usize::try_from(BUFFER).unwrap() / 2 - 2);
    text.push_str("last");
    // `write` makes sure that everything is taken.
    tool.print(&text);
    assert_eq!(world.grid.rows(), ["x", "x", "last"]);
    world.enter("one\n");
    assert_eq!(tool.read_text(BUFFER), "one\n");
}

#[test]
fn letting_somebody_in_refuses_in_order() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (shell, stranger) = (world.shell(), world.program(40));
    let let_in = |by: u64, stream, program| {
        let request = message(0x5_0013, [stream, program, 0, 0]);
        world.server.message(by, request)
    };
    for by in [SHELL, 40] {
        for program in [0, ProgramNumber::MAX + 1, by] {
            assert_eq!(let_in(by, 3, program), wrong(Argument::Word2));
        }
    }
    let request = |stream, program| streams::Request::Admit {
        stream,
        program: number(program),
    };
    assert_eq!(shell.ask(request(3, 100)), refused(Error::NotFound));
    let answer = stranger.ask(request(OUTPUT, 100));
    assert_eq!(answer, refused(Error::NotFound));

    let is_in = Ok(streams::Answer::Admit);
    for program in 100..100 + MAX_ADMISSIONS as u64 / 2 {
        for stream in [INPUT, OUTPUT] {
            assert_eq!(shell.ask(request(stream, program)), is_in);
            // Twice is the same as once.
            assert_eq!(shell.ask(request(stream, program)), is_in);
        }
    }
    assert_eq!(
        shell.ask(request(OUTPUT, 1_000)),
        refused(Error::LimitReached)
    );
    assert_eq!(shell.ask(request(3, 1_000)), refused(Error::NotFound));
    assert_eq!(
        shell.ask(streams::Request::TakeBack { program: 100 }),
        Ok(streams::Answer::TakeBack)
    );
    assert_eq!(shell.ask(request(OUTPUT, 1_000)), is_in);
}

#[test]
fn take_back_accepts_every_program() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    for program in [0, 5, SHELL, ProgramNumber::MAX + 1, u64::MAX] {
        for by in [world.shell(), world.program(40)] {
            let answer = by.ask(streams::Request::TakeBack { program });
            assert_eq!(answer, Ok(streams::Answer::TakeBack));
        }
    }
}

#[test]
fn it_serves_256_programs_at_once() {
    let root = StandIn::root();
    let world = World::without_shell(&root, 80, 25);
    let first = 100;
    let last = first + MAX_CLIENTS as u64;
    let ask = |program| world.program(program).ask(Request::Buffer);
    for program in first..last {
        assert!(ask(program).is_ok(), "{program}");
    }
    assert_eq!(ask(last), refused(Error::LimitReached));
    // Those that it knows go on.
    assert!(ask(first).is_ok());
    world.end(first);
    assert!(ask(last).is_ok());
    assert_eq!(ask(last + 1), refused(Error::LimitReached));
}

/// A message that comes after the end of its program must not leave anything behind.
#[test]
fn a_late_request_of_a_program_that_has_ended_is_refused() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let tool = world.tool(31);
    tool.print("x");
    world.end(31);
    let answer = world.program(31).ask(Request::Buffer);
    assert_eq!(answer, Err(Failure::Error(Error::Gone)));
}
