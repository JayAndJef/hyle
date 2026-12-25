//! The example of the page about pipes, step by step.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn the_example_of_the_page_about_pipes_works() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.new_program(20, 1);
    let mut ls = world.new_program(31, 20);
    let mut cat = world.new_program(32, 20);

    assert_eq!(shell.ask(MAKE, &[]), Ok([1, 2, 0, 0]));
    assert_eq!(shell.let_in(2, 31), Ok(()));
    assert_eq!(shell.let_in(1, 32), Ok(()));
    assert_eq!(shell.close(1), Ok(()));
    assert_eq!(shell.close(2), Ok(()));
    cat.open_buffer();
    let read = cat.begin_read(1, 65_536);
    assert!(read.is_waiting());
    ls.open_buffer();
    assert_eq!(ls.begin_write(2, b"a.txt\n").count(), Ok(6));
    assert_eq!(cat.bytes(&read).unwrap(), b"a.txt\n");
    let read = cat.begin_read(1, 65_536);
    assert!(read.is_waiting());
    world.end(31);
    assert_eq!(read.count(), Ok(0));
    assert_eq!(shell.take_back(31), Ok(()));
    world.end(32);
    // The pipe is gone, so there can be as many others as at first.
    assert_eq!(world.free_pipes(100), MAX_PIPES);
    assert_eq!(shell.take_back(32), Ok(()));
    assert_eq!(shell.direction(1), Err(Error::NotFound));
}
