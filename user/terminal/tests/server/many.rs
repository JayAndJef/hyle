//! As many programs, buffers and admissions as there can be. The numbers are those of the pages.

use protocol::streams::{self, Direction, MAX_ADMISSIONS};
use protocol::terminal::{
    Answer, BUFFER_PAGES, INPUT, LARGE_BUFFERS, MAX_CLIENTS, OUTPUT, Request, SMALL_BUFFER_PAGES,
};
use protocol::{Argument, Error, memory::PAGE_SIZE};
use runtime::stand_in::StandIn;

use crate::common::{INIT, Program, World, ctrl, key, number, refused};

/// The first tool of each test.
const FIRST: u64 = 100;

/// Lets a new program use both streams at once. Otherwise the admissions of the shell would wait, and
/// it can have only 256.
fn enter<'w, 'r>(world: &'w World<'r>, program: u64) -> Program<'w, 'r> {
    let tool = world.tool(program);
    assert!(tool.ask(Request::Size).is_ok(), "{program}");
    tool
}

/// Returns how many Pages the buffer of a program has.
fn pages(program: &Program<'_, '_>) -> u64 {
    match program.ask(Request::Buffer) {
        Ok(Answer::Buffer(buffer)) => buffer.pages,
        other => panic!("no buffer: {other:?}"),
    }
}

#[test]
fn the_limits_are_those_of_the_pages() {
    assert_eq!(
        (BUFFER_PAGES, SMALL_BUFFER_PAGES, LARGE_BUFFERS),
        (16, 1, 32)
    );
    assert_eq!((MAX_CLIENTS, MAX_ADMISSIONS), (256, 256));
}

/// "The buffer has 16 Pages. If 32 programs have one already, it has 1."
#[test]
fn the_buffers_of_later_programs_are_small() {
    let root = StandIn::root();
    let world = World::without_shell(&root, 80, 25);
    let last = FIRST + MAX_CLIENTS as u64;
    for program in FIRST..last {
        let expected = if program < FIRST + 32 { 16 } else { 1 };
        assert_eq!(pages(&world.program(program)), expected, "{program}");
    }
    // Asking again returns the same one.
    assert_eq!(pages(&world.program(FIRST)), 16);
    assert_eq!(pages(&world.program(last - 1)), 1);
    // A small one that ends makes no room for a large one, but a large one does.
    world.end(last - 1);
    assert_eq!(pages(&world.program(last)), 1);
    world.end(FIRST);
    assert_eq!(pages(&world.program(last + 1)), 16);
    // Those that have a small one keep it.
    assert_eq!(pages(&world.program(last - 2)), 1);
}

/// With one Page, everything works that fits into it.
#[test]
fn a_program_with_a_small_buffer_reads_and_writes() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    for program in FIRST..FIRST + 32 {
        assert_eq!(pages(&world.program(program)), 16);
    }
    let tool = world.tool(31);
    assert_eq!(tool.buffer().size() as u64, PAGE_SIZE);
    // "The number of bytes is 0, or larger than the buffer: `InvalidArgument` with 2."
    let wrong = Error::InvalidArgument(Argument::Word2);
    for count in [PAGE_SIZE + 1, 16 * PAGE_SIZE] {
        let answer = tool.result(&tool.read(count));
        assert_eq!(answer, Some(refused(wrong)));
        assert_eq!(tool.read_now(count), refused(wrong));
        for request in [
            streams::Request::Write {
                stream: OUTPUT,
                count,
            },
            streams::Request::WriteNow {
                stream: OUTPUT,
                count,
            },
        ] {
            assert_eq!(tool.ask(request), refused(wrong));
        }
    }
    let text = "x\n".repeat(usize::try_from(PAGE_SIZE).unwrap() / 2 - 2) + "last";
    tool.print(&text);
    assert_eq!(world.grid.row(24), "last");
    let reading = tool.read(PAGE_SIZE);
    world.enter("one\n");
    assert_eq!(tool.text(&reading), "one\n");
    tool.set_mode(0);
    world.enter(&"y".repeat(4_000));
    assert_eq!(tool.read_all(), "y".repeat(4_000).as_bytes());
}

/// 256 programs, with the controller and those that use both streams.
#[test]
fn it_works_with_256_programs_at_once() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    world.shell().buffer();
    let last = FIRST + MAX_CLIENTS as u64 - 1;
    let tools: Vec<_> = (FIRST..last)
        .map(|program| enter(&world, program))
        .collect();
    for tool in &tools {
        tool.print("x");
    }
    // "It can serve 256 programs at once. The next one gets `LimitReached`."
    let one_more = world.program(last);
    assert_eq!(one_more.ask(Request::Buffer), refused(Error::LimitReached));
    // "It watches 256 programs already: `LimitReached`."
    let let_in = streams::Request::Admit {
        stream: OUTPUT,
        program: number(last),
    };
    assert_eq!(world.shell().ask(let_in), refused(Error::LimitReached));
    // The others go on, and the last one gets the line for which it waits.
    let reading = tools.last().unwrap().read(100);
    world.enter("one\n");
    assert_eq!(tools.last().unwrap().text(&reading), "one\n");
    assert_eq!(tools[0].ready(OUTPUT, Direction::Write), Ok((2, false)));
    // `init` can still name another controller when somebody has ended.
    world.end(FIRST);
    assert_eq!(world.control(INIT, 21), Ok(()));
    world.press([ctrl('c')]);
    assert!(world.program(21).next_stop().unwrap().is_some());
}

/// "The terminal has kept 27 from others already: `LimitReached`. For the controller, one more place
/// is always left." For the other kind of `listen`, it is so if "192 others listen already".
#[test]
fn the_controller_can_always_listen() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    shell.buffer();
    let last = FIRST + MAX_CLIENTS as u64 - 1;
    let tools: Vec<_> = (FIRST..last)
        .map(|program| enter(&world, program))
        .collect();
    let mut kept = [Vec::new(), Vec::new()];
    for tool in &tools {
        let [own, streams] = [(); 2].map(|()| world.server.notification());
        let answer = tool.ask(Request::Listen { notification: own }).map(drop);
        let is_refused = answer == refused(Error::LimitReached);
        assert!(is_refused || answer == Ok(()), "{answer:?}");
        assert_eq!(world.server.held(own), usize::from(!is_refused));
        if !is_refused {
            kept[0].push(own);
        }
        let request = streams::Request::Listen {
            notification: streams,
        };
        let answer = tool.ask(request).map(drop);
        let is_refused = answer == refused(Error::LimitReached);
        assert!(is_refused || answer == Ok(()), "{answer:?}");
        assert_eq!(world.server.held(streams), usize::from(!is_refused));
        if !is_refused {
            kept[1].push(streams);
            assert!(!tool.can_read());
        }
    }
    assert_eq!(kept.each_ref().map(Vec::len), [27, 192]);
    // Whoever has a place can use it again.
    let again = world.server.notification();
    let request = Request::Listen {
        notification: again,
    };
    assert_eq!(tools[0].ask(request), Ok(Answer::Listen));
    kept[0][0] = again;
    // It hears of a stop.
    let notification = shell.listen(&world);
    let before = world.server.signals(notification);
    world.press([ctrl('c')]);
    assert!(world.server.signals(notification) > before);
    // All that have asked hear of the line.
    world.enter("one\n");
    assert!(kept[1].iter().all(|one| world.server.signals(*one) == 2));
    // A new one replaces the old one also when there is no other place.
    let new = shell.listen(&world);
    assert_eq!(
        (world.server.held(notification), world.server.held(new)),
        (0, 1)
    );
    // The next controller has the place of the old one.
    world.end(20);
    assert_eq!(world.control(INIT, 21), Ok(()));
    let next = world.program(21).listen(&world);
    assert_eq!(world.server.held(next), 1);
}

/// Also if the old controller goes on running, and keeps what it has.
#[test]
fn a_new_controller_can_listen_next_to_the_old_one() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let tools: Vec<_> = (FIRST..FIRST + 200)
        .map(|program| enter(&world, program))
        .collect();
    world.shell().listen(&world);
    for tool in &tools {
        let notification = world.server.notification();
        let _ = tool.ask(Request::Listen { notification });
    }
    for controller in 21..25 {
        assert_eq!(world.control(INIT, controller), Ok(()));
        let shell = world.program(controller);
        let notification = shell.listen(&world);
        let before = world.server.signals(notification);
        world.press([ctrl('c')]);
        assert!(world.server.signals(notification) > before, "{controller}");
    }
}

/// "It ends with that program, and with the one that is admitted. So the server watches both." A
/// program that never asks for anything must not take a place for ever.
#[test]
fn an_admission_ends_with_the_program_that_was_admitted() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    let let_in = |program| {
        root.server()
            .set_creator(number(program), number(shell.number));
        let program = number(program);
        let stream = OUTPUT;
        shell
            .ask(streams::Request::Admit { stream, program })
            .map(drop)
    };
    // With the shell, these are the 256 programs that the server can watch.
    for program in FIRST..FIRST + MAX_CLIENTS as u64 - 1 {
        assert_eq!(let_in(program), Ok(()), "{program}");
    }
    assert_eq!(let_in(1_000), refused(Error::LimitReached));
    world.end(FIRST);
    assert_eq!(let_in(1_000), Ok(()));
    // And one after the other, as many as there may be.
    for program in 1_000..3_000 {
        world.end(program);
        assert_eq!(let_in(program + 1), Ok(()), "{program}");
    }
    // Those that are taken back take no place either, although they go on running.
    for program in 3_000..5_000 {
        let taken_back = shell.ask(streams::Request::TakeBack { program });
        assert_eq!(taken_back, Ok(streams::Answer::TakeBack));
        assert_eq!(let_in(program + 1), Ok(()), "{program}");
    }
}

/// "This also succeeds if there is no such program [...]. Then the server keeps nothing." So these do
/// not count as some of the 256.
#[test]
fn programs_that_have_ended_take_no_admissions() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    for program in FIRST..FIRST + MAX_ADMISSIONS as u64 {
        root.server()
            .set_creator(number(program), number(shell.number));
        root.end(program);
        for stream in [INPUT, OUTPUT] {
            let program = number(program);
            let answer = shell.ask(streams::Request::Admit { stream, program });
            assert_eq!(answer, Ok(streams::Answer::Admit), "{program:?}");
        }
    }
    assert!(world.tool(1_000).ask(Request::Size).is_ok());
}

/// "Each program can have 256 admissions waiting at one server." Each stream needs its own, and an
/// admission is free again when it is used or taken back.
#[test]
fn a_program_can_have_256_admissions() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    let let_in = |stream, program| {
        let program = number(program);
        shell
            .ask(streams::Request::Admit { stream, program })
            .map(drop)
    };
    for program in FIRST..FIRST + 128 {
        root.server()
            .set_creator(number(program), number(shell.number));
        assert_eq!(let_in(INPUT, program), Ok(()), "{program}");
        assert_eq!(let_in(OUTPUT, program), Ok(()), "{program}");
    }
    let full = refused(Error::LimitReached);
    assert_eq!(let_in(OUTPUT, 1_000), full);
    // Twice is the same as once, also now.
    assert_eq!(let_in(OUTPUT, FIRST), Ok(()));
    // One uses both of its own.
    world.program(FIRST).print("x");
    assert_eq!(let_in(INPUT, 1_000), Ok(()));
    assert_eq!(let_in(OUTPUT, 1_000), Ok(()));
    assert_eq!(let_in(OUTPUT, 1_001), full);
    let program = FIRST + 2;
    shell.ask(streams::Request::TakeBack { program }).unwrap();
    assert_eq!(let_in(OUTPUT, 1_002), Ok(()));
    assert_eq!(let_in(INPUT, 1_002), Ok(()));
    assert_eq!(let_in(OUTPUT, 1_003), full);
    // Others have their own 256.
    let tool = world.program(FIRST);
    let program = number(1_003);
    let stream = OUTPUT;
    let answer = tool.ask(streams::Request::Admit { stream, program });
    assert_eq!(answer, Ok(streams::Answer::Admit));
}

/// Programs come and go for as long as the terminal runs, and none of them leaves anything behind.
#[test]
fn thousands_of_programs_one_after_the_other() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 4);
    let shell = world.shell();
    for program in 1_000..4_000 {
        let tool = world.tool(program);
        let kept = [tool.listen(&world), tool.listen_to_streams(&world)];
        assert!(!tool.can_read());
        world.press([key('a'), ctrl('u')]);
        world.end(program);
        assert_eq!(kept.map(|one| world.server.held(one)), [0, 0]);
    }
    world.enter("one\n");
    assert_eq!(shell.read_text(100), "one\n");
}
