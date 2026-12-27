//! The examples of `docs/spec/pipes.md` and `docs/design/pipes.md`, step by step.

use runtime::stand_in::StandIn;

use crate::common::{SIZE, World, count, pattern};

#[test]
fn the_shell_runs_ls_and_cat() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    assert_eq!(shell.make(), Ok((1, 2)));
    let (ls, cat) = (world.program_of(20, 31), world.program_of(20, 32));
    assert_eq!(shell.let_in(2, 31), Ok(()));
    assert_eq!(shell.let_in(1, 32), Ok(()));
    assert_eq!(shell.close(1), Ok(()));
    assert_eq!(shell.close(2), Ok(()));

    let reading = cat.read(1, 65_536);
    assert_eq!(count(&reading), None);
    ls.put(2, b"a.txt\n");
    assert_eq!(cat.bytes(&reading).as_deref(), Ok(&b"a.txt\n"[..]));

    let reading = cat.read(1, 65_536);
    assert_eq!(count(&reading), None);
    world.end(31);
    assert_eq!(count(&reading), Some(Ok(0)));
    shell.take_back(31);

    // Only the buffer of 32 is left after the pipe.
    world.end(32);
    assert_eq!(world.used(), 0);
    shell.take_back(32);
}

/// `sleep 1 | cat`: the first program never uses its stream, and its end is the end of the pipe.
#[test]
fn the_shell_runs_sleep_and_cat() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    world.tool(&shell, 31, &[writing]);
    let cat = world.tool(&shell, 32, &[reading]);
    shell.close(reading).unwrap();
    shell.close(writing).unwrap();

    let request = cat.read(reading, 100);
    assert_eq!(count(&request), None);
    world.end(31);
    assert_eq!(count(&request), Some(Ok(0)));
    shell.take_back(31);
}

/// The example of `docs/design/pipes.md`.
#[test]
fn a_full_pipe_becomes_empty() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    assert_eq!(shell.make(), Ok((1, 2)));
    let writer = world.tool(&shell, 31, &[2]);
    let reader = world.tool(&shell, 32, &[1]);
    shell.close(1).unwrap();
    shell.close(2).unwrap();
    let bytes = pattern(1, SIZE + 5_000);
    writer.put(2, &bytes[..65_536]);

    let writing = writer.write(2, &bytes[65_536..]);
    assert_eq!(count(&writing), None);
    let mut read = reader.get(1, 4_096);
    assert_eq!(read.len(), 4_096);
    assert_eq!(count(&writing), Some(Ok(4_096)));
    let writing = writer.write(2, &bytes[65_536 + 4_096..]);
    assert_eq!(count(&writing), None);
    read.extend(reader.get(1, 65_536));
    assert_eq!(read.len(), 4_096 + 65_536);
    assert_eq!(count(&writing), Some(Ok(904)));
    read.extend(reader.get(1, 65_536));
    assert!(read == bytes);

    let reading = reader.read(1, 65_536);
    assert_eq!(count(&reading), None);
    world.end(31);
    assert_eq!(count(&reading), Some(Ok(0)));
    world.end(32);
    assert_eq!(world.used(), 0);
}
