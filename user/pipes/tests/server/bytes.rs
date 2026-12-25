//! What goes into a pipe comes out of it: every byte once, and in the same order.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn bytes_come_out_in_the_same_order() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 1);
    let (reader, writer) = (&pipe.readers[0], &pipe.writers[0]);
    writer.put(pipe.writing, b"one ");
    writer.put(pipe.writing, b"two ");
    assert_eq!(reader.get(pipe.reading, 2), b"on");
    writer.put(pipe.writing, b"three");
    // As many as there are, and not only those of one `write`.
    assert_eq!(reader.get(pipe.reading, 100), b"e two three");
}

/// A pipe is a ring inside. So this goes over its end at many places.
#[test]
fn many_bytes_go_through_in_all_sizes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 1);
    let (reader, writer) = (&pipe.readers[0], &pipe.writers[0]);
    let bytes = pattern(1, 1_000_000);
    let sizes = [1, 4_095, 4_096, 4_097, 30_000, 65_535, 65_536, 7];
    let (mut written, mut read) = (0, Vec::new());
    for round in 0.. {
        let size = sizes[round % sizes.len()];
        let part = &bytes[written..(written + size).min(bytes.len())];
        if !part.is_empty() {
            let request = writer.write(pipe.writing, part);
            // The pipe is not full, because the last round has read something.
            let taken = count(&request).unwrap().unwrap() as usize;
            let room = 65_536 - (written - read.len());
            assert_eq!(taken, part.len().min(room));
            written += taken;
        }
        let most = sizes[(round / 3) % sizes.len()] as u64;
        read.extend(reader.get(pipe.reading, most));
        if read.len() == bytes.len() {
            break;
        }
    }
    assert!(read == bytes);
}

#[test]
fn a_pipe_holds_65536_bytes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 1);
    let (reader, writer) = (&pipe.readers[0], &pipe.writers[0]);
    let bytes = pattern(2, SIZE);
    writer.put(pipe.writing, &bytes[..60_000]);
    // The rest has no room, so the server takes only a part of it.
    let request = writer.write(pipe.writing, &bytes[..10_000]);
    assert_eq!(count(&request), Some(Ok(5_536)));
    let request = writer.write(pipe.writing, b"x");
    assert_eq!(count(&request), None);
    let read = reader.get(pipe.reading, SIZE);
    assert!(read == [&bytes[..60_000], &bytes[..5_536]].concat());
    assert_eq!(count(&request), Some(Ok(1)));
    assert_eq!(reader.get(pipe.reading, SIZE), b"x");
}

#[test]
fn a_whole_buffer_fits_at_once() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 1);
    let (reader, writer) = (&pipe.readers[0], &pipe.writers[0]);
    let bytes = pattern(3, SIZE);
    writer.put(pipe.writing, &bytes);
    assert!(reader.get(pipe.reading, SIZE) == bytes);
}

#[test]
fn each_byte_goes_to_one_of_several_readers() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(3, 2);
    let [a, b, c] = &pipe.readers[..] else {
        panic!("there are three");
    };
    let requests = [
        a.read(pipe.reading, 2),
        b.read(pipe.reading, 3),
        c.read(pipe.reading, 4),
    ];
    // Whoever has waited longest is served first. The third one goes on waiting.
    pipe.writers[0].put(pipe.writing, b"12345");
    assert_eq!(a.bytes(&requests[0]).unwrap(), b"12");
    assert_eq!(b.bytes(&requests[1]).unwrap(), b"345");
    assert_eq!(count(&requests[2]), None);
    pipe.writers[1].put(pipe.writing, b"6789ab");
    assert_eq!(c.bytes(&requests[2]).unwrap(), b"6789");
    assert_eq!(a.get(pipe.reading, 9), b"ab");
}

#[test]
fn one_program_can_use_both_ends() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    // It has one buffer for both. The bytes in the pipe are a copy.
    shell.put(writing, b"abc");
    shell.put(writing, b"def");
    assert_eq!(shell.get(reading, 4), b"abcd");
    shell.close(writing).unwrap();
    assert_eq!(shell.get(reading, 4), b"ef");
    assert_eq!(shell.get(reading, 4), b"");
    // The end stays the end.
    assert_eq!(shell.get(reading, 4), b"");
}

#[test]
fn pipes_do_not_mix() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (a, b) = (shell.make().unwrap(), shell.make().unwrap());
    shell.put(a.1, b"a");
    shell.put(b.1, b"b");
    assert_eq!(shell.get(b.0, 9), b"b");
    assert_eq!(shell.get(a.0, 9), b"a");
}

/// Otherwise a program could see what others have written into an older pipe.
#[test]
fn a_reader_sees_only_what_was_written() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    shell.put(writing, &pattern(4, SIZE));
    shell.close(reading).unwrap();
    shell.close(writing).unwrap();

    let other = world.program(31);
    let (reading, writing) = other.make().unwrap();
    other.put(writing, b"mine");
    other.buffer().write(0, &[7; 100]).unwrap();
    assert_eq!(other.get(reading, SIZE), b"mine");
    // Nothing behind the bytes has changed either.
    assert_eq!(other.first(100)[4..], [7; 96]);
}

/// The client can change its buffer while it waits. Then these bytes go through, and nobody else
/// notices anything.
#[test]
fn a_waiting_writer_can_only_change_its_own_bytes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 2);
    let (reader, [a, b]) = (&pipe.readers[0], &pipe.writers[..]) else {
        panic!("there are two writers");
    };
    let full = pattern(5, SIZE);
    a.put(pipe.writing, &full);
    let requests = [a.write(pipe.writing, b"aaaa"), b.write(pipe.writing, b"bb")];
    a.buffer().write(0, b"AA").unwrap();
    // The server looks at the length only once.
    assert!(reader.get(pipe.reading, SIZE) == full);
    assert_eq!(requests.each_ref().map(count), [Some(Ok(4)), Some(Ok(2))]);
    assert_eq!(reader.get(pipe.reading, SIZE), b"AAaabb");
}

#[test]
fn a_failed_request_changes_nothing() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    shell.put(writing, b"abc");
    assert_eq!(shell.ask(READ, &[reading, 0]), Err(wrong(2)));
    assert_eq!(shell.ask(READ, &[reading, 1, 1]), Err(wrong(0)));
    assert_eq!(shell.ask(READ, &[writing, 1]), Err(Error::NotAllowed));
    assert_eq!(shell.ask(WRITE, &[reading, 1]), Err(Error::NotAllowed));
    assert_eq!(shell.ask(WRITE, &[writing, SIZE + 1]), Err(wrong(2)));
    assert_eq!(shell.get(reading, 9), b"abc");
}
