//! Who becomes a user of a stream, and when.

use pipes::MAX_CLIENTS;
use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn the_first_request_uses_all_admissions() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (a, b) = (shell.make().unwrap(), shell.make().unwrap());
    let tool = world.tool(&shell, 31, &[a.0, b.1]);
    assert_eq!(tool.ask(0xe_0000, &[]), Ok([14, 1, 0, 0]));
    // So there is nothing to take back.
    shell.take_back(31);
    assert!(tool.uses(a.0) && tool.uses(b.1));
    assert!(!tool.uses(a.1) && !tool.uses(b.0));
}

#[test]
fn an_admission_that_was_taken_back_does_not_count() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    let tool = world.tool(&shell, 31, &[reading, writing]);
    shell.take_back(31);
    assert!(!tool.uses(reading) && !tool.uses(writing));
    // It can be admitted again.
    shell.let_in(reading, 31).unwrap();
    assert!(tool.uses(reading) && !tool.uses(writing));
}

#[test]
fn only_the_creator_counts() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (shell, other) = (world.shell(), world.program(21));
    let (mine, foreign) = (shell.make().unwrap(), other.make().unwrap());
    let tool = world.tool(&shell, 31, &[mine.0]);
    other.let_in(foreign.0, 31).unwrap();
    assert!(tool.uses(mine.0));
    assert!(!tool.uses(foreign.0));
}

#[test]
fn a_tool_can_admit_its_own_programs() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    let tool = world.tool(&shell, 31, &[writing]);
    let child = world.tool(&tool, 32, &[writing]);
    tool.put(writing, b"a");
    child.put(writing, b"b");
    assert_eq!(shell.get(reading, 9), b"ab");
}

/// It counts from the next request on, also while the program waits.
#[test]
fn a_program_that_runs_can_get_another_stream() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (a, b) = (shell.make().unwrap(), shell.make().unwrap());
    let tool = world.tool(&shell, 31, &[a.0]);
    let request = tool.read(a.0, 9);
    shell.let_in(b.0, 31).unwrap();
    assert_eq!(count(&request), None);
    shell.put(a.1, b"x");
    assert_eq!(count(&request), Some(Ok(1)));
    assert!(tool.uses(b.0));
}

#[test]
fn a_program_that_is_a_user_already_stays_one() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, _) = shell.make().unwrap();
    let tool = world.tool(&shell, 31, &[reading]);
    assert!(tool.uses(reading));
    shell.let_in(reading, 31).unwrap();
    assert!(tool.uses(reading));
    // It is one user, and not two.
    tool.close(reading).unwrap();
    assert!(!tool.uses(reading));
}

#[test]
fn an_admission_without_room_is_forgotten() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, _) = shell.make().unwrap();
    let tool = world.program_of(SHELL, 31);
    let mine: Vec<_> = (0..32).map(|_| tool.make().unwrap()).collect();
    shell.let_in(reading, 31).unwrap();
    assert!(!tool.uses(reading));
    tool.close(mine[0].0).unwrap();
    assert!(!tool.uses(reading));
    shell.let_in(reading, 31).unwrap();
    assert!(tool.uses(reading));
}

/// The server watches a program from the moment of `admit`. It watches at most 256, and has a
/// place for each of them.
#[test]
fn an_admitted_program_always_finds_a_place() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    let tool = world.tool(&shell, 31, &[reading]);
    shell.close(reading).unwrap();
    // The shell and the tool are the other two.
    for other in 2..MAX_CLIENTS as u64 {
        assert!(world.program(1_000 + other).ask(0xe_0001, &[]).is_ok());
    }
    let late = world.program_of(SHELL, 32);
    assert_eq!(late.make(), Err(Error::LimitReached));
    // Nor can another one be admitted. But one of which the server hears already can.
    assert_eq!(shell.let_in(writing, 32), Err(Error::LimitReached));
    assert_eq!(shell.let_in(writing, 31), Ok(()));
    assert_eq!(shell.let_in(writing, 1_002), Ok(()));
    shell.put(writing, b"x");
    assert_eq!(tool.get(reading, 9), b"x");
    assert!(tool.uses(writing));
    world.end(1_003);
    assert_eq!(shell.let_in(writing, 32), Ok(()));
    assert!(late.uses(writing));
}

/// "This also succeeds if there is no such program, or if the caller has not created it. Then the
/// server keeps nothing."
#[test]
fn an_admission_that_could_never_count_is_not_kept() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let pipes: Vec<_> = (0..4).map(|_| shell.make().unwrap()).collect();
    world.program_of(SHELL, 31);
    root.end(31);
    for (reading, _) in &pipes {
        assert_eq!(shell.let_in(*reading, 31), Ok(()));
    }
    // This is what the root program says about a program of somebody else.
    root.server()
        .refuse_program_after(number(SERVER), 0, Error::NotFound);
    assert_eq!(shell.let_in(pipes[0].0, 32), Ok(()));
    for (reading, writing) in pipes {
        shell.close(reading).unwrap();
        let request = shell.write(writing, b"x");
        assert_eq!(count(&request), Some(Err(own(NO_READER))));
    }
    // It cannot use the stream later either.
    let other = shell.make().unwrap();
    root.server()
        .refuse_program_after(number(SERVER), 0, Error::NotFound);
    assert_eq!(shell.let_in(other.0, 33), Ok(()));
    assert!(!world.program_of(SHELL, 33).uses(other.0));
}

/// Both have ended before the server hears of either.
#[test]
fn both_programs_of_an_admission_can_end_together() {
    for order in [[21, 31], [31, 21]] {
        let root = StandIn::root();
        let world = World::new(&root);
        let shell = world.shell();
        let (reading, writing) = shell.make().unwrap();
        let giver = world.tool(&shell, 21, &[writing]);
        world.tool(&giver, 31, &[writing]);
        shell.close(writing).unwrap();
        let request = shell.read(reading, 9);
        for program in order {
            world.end_silently(program);
        }
        assert_eq!(count(&request), None);
        world.tell();
        assert_eq!(count(&request), Some(Ok(0)));
    }
}

/// An admission can be the only thing that the server keeps for a program, and it goes with it.
/// So there is always room for the next one.
#[test]
fn a_thousand_programs_can_end_without_asking() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    for tool in 1_000..2_000 {
        world.tool(&shell, tool, &[reading, writing]);
        world.end(tool);
    }
    shell.close(writing).unwrap();
    assert_eq!(shell.get(reading, 9), b"");
}

/// A program that has ended is refused, or nobody would ever free what is kept for it.
#[test]
fn a_late_request_of_a_program_that_has_ended_is_refused() {
    let root = StandIn::root();
    let world = World::new(&root);
    let late = world.program(31);
    root.end(31);
    assert_eq!(late.make(), Err(Error::Gone));
    assert_eq!(late.ask(0x5_0001, &[]), Err(Error::Gone));
    assert_eq!(world.used(), 0);
}
