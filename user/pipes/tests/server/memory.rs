//! When the memory of the server is used up, and when it comes back.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn nothing_is_reserved_at_the_start() {
    let root = StandIn::root();
    let world = World::new(&root);
    assert_eq!(world.used(), 0);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    assert_eq!(world.used(), PAGES);
    shell.close(writing).unwrap();
    assert_eq!(world.used(), PAGES);
    shell.close(reading).unwrap();
    assert_eq!(world.used(), 0);
}

#[test]
fn without_memory_make_fails_and_everything_else_works() {
    let root = StandIn::root();
    // Enough for two buffers and two pipes.
    let world = World::with_limit(&root, OWN_PAGES + 4 * PAGES + 15);
    let pipe = world.pipe(1, 1);
    let (reader, writer) = (&pipe.readers[0], &pipe.writers[0]);
    let shell = world.shell();
    let request = reader.read(pipe.reading, 9);
    writer.buffer();
    let (reading, writing) = shell.make().unwrap();
    for _ in 0..3 {
        assert_eq!(shell.make(), Err(own(FULL)));
    }
    // A program that the server does not know gets the same.
    assert_eq!(world.program(41).make(), Err(own(FULL)));
    assert_eq!(
        world.program(41).ask(0xe_0001, &[]),
        Err(Error::LimitReached)
    );

    writer.put(pipe.writing, b"abc");
    assert_eq!(count(&request), Some(Ok(3)));
    shell.let_in(writing, 131).unwrap();
    writer.put(writing, &pattern(1, SIZE));
    assert!(writer.uses(writing) && shell.uses(reading));

    // The memory of a pipe can be used for something else after its end.
    writer.close(writing).unwrap();
    shell.close(writing).unwrap();
    shell.close(reading).unwrap();
    assert!(world.program(41).ask(0xe_0001, &[]).is_ok());
    assert_eq!(shell.make(), Err(own(FULL)));
    world.end(41);
    // The failed ones have used up no numbers.
    assert_eq!(shell.make(), Ok((5, 6)));
}

/// The root program can have no RAM left, although the server may have more.
#[test]
fn a_computer_without_ram_is_the_same() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    root.server().refuse_after(0, Error::OutOfMemory);
    assert_eq!(shell.make(), Err(own(FULL)));
    assert_eq!(shell.make(), Ok((1, 2)));
}

/// The pipe has its memory already when the server finds out that the program has ended.
#[test]
fn a_make_that_fails_late_leaves_nothing() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    // The first request is `map`, and the second one `watch`.
    root.server().refuse_after(1, Error::NotFound);
    assert_eq!(shell.make(), Err(Error::Gone));
    assert_eq!(world.used(), 0);
    assert!(shell.make().is_ok());
}

#[test]
fn everything_comes_back_when_all_programs_have_ended() {
    let root = StandIn::root();
    let world = World::new(&root);
    for round in 0..3 {
        let first = 1_000 * (round + 1);
        for index in 0..8 {
            let maker = world.program(first + index);
            for _ in 0..16 {
                let (reading, writing) = maker.make().unwrap();
                maker.put(writing, b"x");
                // Nobody ever uses this admission.
                maker.let_in(reading, 9_999).unwrap();
            }
        }
        assert_eq!(world.used(), (128 + 8) * PAGES);
        for index in 0..8 {
            world.end(first + index);
        }
        assert_eq!(world.used(), 0);
    }
}
