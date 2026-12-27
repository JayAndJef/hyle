//! Who may use the two streams, and what happens when programs end.

use protocol::streams::{Answer, Request};
use protocol::terminal::{self as own, INPUT, MAX_CLIENTS, OUTPUT, Way};
use protocol::{Error, Failure};
use runtime::root::Root;
use runtime::stand_in::StandIn;

use crate::common::{INIT, Program, SERVER, SHELL, World, number, refused};

/// Lets another program use a stream.
fn let_in(by: &Program<'_, '_>, stream: u64, program: u64) -> Result<Answer, Failure> {
    let program = number(program);
    by.ask(Request::Admit { stream, program })
}

/// Returns whether a program uses a stream.
fn uses(program: &Program<'_, '_>, stream: u64) -> bool {
    match program.ask(Request::Kind { stream }) {
        Ok(_) => true,
        Err(Failure::Error(Error::NotFound)) => false,
        Err(other) => panic!("{other:?}"),
    }
}

#[test]
fn a_program_uses_only_the_streams_that_it_was_admitted_to() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    root.server().set_creator(number(31), number(SHELL));
    let shell = world.shell();
    assert_eq!(let_in(&shell, OUTPUT, 31), Ok(Answer::Admit));
    let tool = world.program(31);
    assert!(uses(&tool, OUTPUT) && !uses(&tool, INPUT));
    assert_eq!(tool.result(&tool.read(1)), Some(refused(Error::NotFound)));
    tool.print("x");
    // Also a program that runs already can get another one.
    assert_eq!(let_in(&shell, INPUT, 31), Ok(Answer::Admit));
    assert!(uses(&tool, INPUT) && uses(&tool, OUTPUT));
}

/// Otherwise a program could push streams at one that is not its own.
#[test]
fn only_the_creator_counts() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let stranger = world.tool(31);
    root.server().set_creator(number(32), number(SHELL));
    assert_eq!(let_in(&stranger, OUTPUT, 32), Ok(Answer::Admit));
    let tool = world.program(32);
    assert!(!uses(&tool, OUTPUT));
    // That admission is forgotten, and the right one works.
    assert_eq!(let_in(&world.shell(), OUTPUT, 32), Ok(Answer::Admit));
    assert!(uses(&tool, OUTPUT));
}

#[test]
fn every_user_can_admit_its_own_programs() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let make = world.tool(31);
    let compiler = world.tool_of(31, 32);
    make.print("a");
    compiler.print("b");
    assert_eq!(world.grid.row(0), "ab");
}

#[test]
fn take_back_ends_only_what_was_not_used() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    let take_back = |program| shell.ask(Request::TakeBack { program });
    let (used, unused) = (world.tool(31), world.tool(32));
    used.print("x");
    assert_eq!(take_back(31), Ok(Answer::TakeBack));
    assert_eq!(take_back(32), Ok(Answer::TakeBack));
    assert!(uses(&used, INPUT) && uses(&used, OUTPUT));
    assert!(!uses(&unused, INPUT) && !uses(&unused, OUTPUT));
}

#[test]
fn an_admission_ends_with_the_program_that_has_given_it() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let tool = world.tool(31);
    world.end(SHELL);
    assert!(!uses(&tool, OUTPUT));
}

#[test]
fn closing_a_stream_changes_nothing_for_others() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (tool, other) = (world.tool(31), world.tool(32));
    let stream = OUTPUT;
    assert_eq!(tool.ask(Request::Close { stream }), Ok(Answer::Close));
    let answer = tool.ask(Request::Close { stream });
    assert_eq!(answer, refused(Error::NotFound));
    assert!(uses(&tool, INPUT) && !uses(&tool, OUTPUT));
    other.print("x");
    assert_eq!(world.grid.row(0), "x");
    let answer = other.ask(Request::Close { stream: 3 });
    assert_eq!(answer, refused(Error::NotFound));
}

/// They last as long as the terminal.
#[test]
fn the_streams_do_not_end_with_their_last_user() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    world.shell().print("old");
    world.end(SHELL);
    world.enter("typed\n");
    assert_eq!(world.control(INIT, 21), Ok(()));
    let shell = world.program(21);
    shell.print("new");
    assert!(world.grid.shows("old") && world.grid.shows("new"));
    assert_eq!(shell.read_text(100), "typed\n");
}

#[test]
fn others_go_on_when_the_controller_ends() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let tool = world.tool(31);
    let reading = tool.read(100);
    world.end(SHELL);
    world.enter("one\n");
    assert_eq!(tool.text(&reading), "one\n");
    tool.print("x");
    // Nobody else becomes the controller by itself.
    assert_eq!(tool.next_stop(), refused(Error::NotAllowed));
    assert_eq!(world.control(31, 31), refused(Error::NotAllowed));
}

#[test]
fn a_program_that_ends_loses_everything() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let used = || {
        let server = Root::with_calls(root.client(SERVER));
        server.usage().unwrap().used
    };
    let before = used();
    let tool = world.tool(31);
    tool.set_way(Way::Keys).unwrap();
    let _reading = tool.read(100);
    assert_eq!(used(), before + own::BUFFER_PAGES);
    world.end(31);
    assert_eq!(used(), before);
    // The keys are free, and the terminal reads by lines.
    world.enter("one\n");
    assert_eq!(world.shell().read_text(100), "one\n");
}

/// The server watches a program from the moment of `admit`. It watches at most 256, and has a place
/// for each of them.
#[test]
fn an_admitted_program_always_finds_a_place() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let tool = world.tool(31);
    world.shell().buffer();
    let has_place = |program: &u64| {
        let answer = world.program(*program).ask(own::Request::Buffer);
        assert!(answer.is_ok() || answer == refused(Error::LimitReached));
        answer.is_ok()
    };
    // The controller and the tool are the other two.
    let others = (100..1_000).take_while(has_place).count();
    assert_eq!(others, MAX_CLIENTS - 2);
    assert!(tool.ask(own::Request::Size).is_ok());
    assert!(uses(&tool, INPUT) && uses(&tool, OUTPUT));
}

/// A first request that fails uses the admissions too, and the server still hears of the end.
#[test]
fn a_wrong_listen_can_be_the_first_request() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    for tool in 100..500 {
        let tool = world.tool(tool);
        let notification = world.server.capability();
        let answer = tool.ask(Request::Listen { notification });
        let wrong = Error::InvalidArgument(protocol::Argument::Capability);
        assert_eq!(answer, refused(wrong));
        assert!(uses(&tool, INPUT) && uses(&tool, OUTPUT));
        world.end(tool.number);
    }
}

/// A character that is cut off belongs to the program that has sent it.
#[test]
fn half_a_character_does_not_mix_with_the_text_of_others() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (a, b) = (world.tool(31), world.tool(32));
    let [first, second] = "é".as_bytes() else {
        panic!("it has two bytes");
    };
    a.write(&[*first]);
    b.print("x");
    a.write(&[*second]);
    let row = world.grid.row(0);
    // Whatever happens to the halves, `x` is there, and nothing that nobody has sent.
    let rest = row.replace(char::REPLACEMENT_CHARACTER, "");
    assert_eq!(rest, "x", "{row:?}");
    // The same if one program sends both, without others in between.
    a.write(&[*first]);
    a.write(&[*second]);
    assert!(world.grid.shows("é"));
}

#[test]
fn streams_of_different_programs_share_one_position() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (a, b) = (world.tool(31), world.tool(32));
    a.print("one ");
    b.print("two ");
    a.print("three\n");
    b.print("four");
    assert_eq!(world.grid.rows()[..2], ["one two three", "four"]);
}
