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
    let mine: Vec<_> = (0..16).map(|_| tool.make().unwrap()).collect();
    shell.let_in(reading, 31).unwrap();
    assert!(!tool.uses(reading));
    tool.close(mine[0].0).unwrap();
    assert!(!tool.uses(reading));
    shell.let_in(reading, 31).unwrap();
    assert!(tool.uses(reading));
}

/// The admissions stay until there is room for the program.
#[test]
fn a_program_without_a_place_can_try_again() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    let tool = world.tool(&shell, 31, &[reading]);
    shell.close(reading).unwrap();
    for other in 1..MAX_CLIENTS as u64 {
        assert!(world.program(1_000 + other).ask(0xe_0001, &[]).is_ok());
    }
    assert_eq!(tool.ask(0xe_0000, &[]), Err(Error::LimitReached));
    assert_eq!(world.program(32).make(), Err(Error::LimitReached));
    // The admission is still the only user, so writing works.
    shell.put(writing, b"x");
    world.end(1_001);
    assert!(tool.uses(reading));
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
