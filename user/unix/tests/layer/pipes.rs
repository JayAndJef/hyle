//! Pipes: a queue with room for 65,536 bytes.

use std::collections::VecDeque;

use proptest::prelude::*;
use unix::errno::Errno;
use unix::numbers::{file, request};

use crate::program::Program;

/// How many bytes a pipe holds.
const ROOM: usize = 65_536;
/// `PIPE_BUF`.
const WHOLE: usize = 4_096;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Without waiting, a pipe is a queue. Up to `PIPE_BUF` bytes go in together or not at all, and
    /// of more bytes, at least one goes in if there is room.
    #[test]
    fn a_pipe_is_a_queue(
        actions in prop::collection::vec((any::<bool>(), prop_oneof![
            0..9_usize, WHOLE - 2..WHOLE + 3, 0..40_000_usize, Just(70_000)
        ]), 1..40),
    ) {
        let p = Program::new();
        let [from, to] = p.pipe(file::NEVER_WAIT).unwrap();
        let mut queue = VecDeque::new();
        let mut next = 0_u8;
        for (writes, size) in actions {
            if writes {
                let bytes: Vec<u8> = (0..size).map(|_| { next = next.wrapping_add(7); next }).collect();
                let free = ROOM - queue.len();
                let answer = p.write(to, &bytes);
                let count = match answer {
                    Ok(count) => usize::try_from(count).unwrap(),
                    Err(errno) => {
                        prop_assert_eq!(errno, Errno::EAGAIN);
                        prop_assert!(if size <= WHOLE { free < size } else { free < WHOLE }, "{} in {}", size, free);
                        0
                    }
                };
                prop_assert!(count <= free && count <= size);
                if size <= WHOLE && answer.is_ok() {
                    prop_assert_eq!(count, size);
                }
                queue.extend(&bytes[..count]);
            } else {
                let expected = if size == 0 {
                    Ok(Vec::new())
                } else if queue.is_empty() {
                    Err(Errno::EAGAIN)
                } else {
                    Ok(queue.iter().copied().take(size).collect())
                };
                let found = p.read(from, size);
                prop_assert_eq!(found.is_ok(), expected.is_ok());
                if let (Ok(found), Ok(expected)) = (found, expected) {
                    // POSIX allows fewer, but not none.
                    prop_assert!(found.is_empty() == expected.is_empty());
                    prop_assert_eq!(&found[..], &expected[..found.len()]);
                    queue.drain(..found.len());
                }
            }
        }
        p.finish();
    }
}

/// `read` returns what is there, and does not wait for more.
#[test]
fn read_does_not_wait_for_everything() {
    let p = Program::new();
    let [from, to] = p.pipe(0).unwrap();
    p.write(to, b"ab").unwrap();
    p.write(to, b"cd").unwrap();
    assert_eq!(p.read(from, 3), Ok(b"abc".to_vec()));
    assert_eq!(p.read(from, 3), Ok(b"d".to_vec()));
    assert_eq!(p.read(from, 0), Ok(Vec::new()));
    p.close(to).unwrap();
    assert_eq!(p.read(from, 3), Ok(Vec::new()));
}

/// "A write into a pipe that is never split: 4,096 bytes." Between two writers, each stays whole.
#[test]
fn short_writes_stay_whole() {
    let p = Program::new();
    let [from, to] = p.pipe(0).unwrap();
    let (reads, writes) = (p.stream(from), p.stream(to));
    let child = p.fork().unwrap();
    p.write(to, &[0; ROOM - 100]).unwrap();
    // In 5 ms there is room for a part, and the other writer takes some. Later there is more.
    p.after(5, move || {
        assert_eq!(child.read(reads, 1_000).unwrap().len(), 1_000);
        child.write(writes, &[2; 50]);
    });
    p.after(9, move || {
        assert_eq!(child.read(reads, 10_000).unwrap().len(), 10_000)
    });
    assert_eq!(p.write(to, &[1; WHOLE]), Ok(WHOLE as u64));
    let mut all = Vec::new();
    p.fcntl(from, file::F_SETFL, file::NEVER_WAIT).unwrap();
    while let Ok(more) = p.read(from, 60_000) {
        all.extend(more);
    }
    let first = all.iter().position(|byte| *byte == 1).unwrap();
    assert_eq!(all[first - 50..first], [2; 50]);
    assert_eq!(all[first..], [1; WHOLE]);
}

/// `O_NONBLOCK` "is shared by descriptors from `dup`".
#[test]
fn copies_share_whether_to_wait() {
    let p = Program::new();
    let [from, _to] = p.pipe(0).unwrap();
    let copy = p.ask(request::DUP, [from]).unwrap();
    p.fcntl(copy, file::F_SETFL, file::NEVER_WAIT).unwrap();
    assert_eq!(p.read(from, 1), Err(Errno::EAGAIN));
    p.fcntl(from, file::F_SETFL, 0).unwrap();
    assert_eq!(
        p.fcntl(copy, file::F_GETFL, 0).unwrap() & file::NEVER_WAIT,
        0
    );
}

/// The ends have a direction, and no position.
#[test]
fn what_a_pipe_cannot_do() {
    let p = Program::new();
    let [from, to] = p.pipe(0).unwrap();
    assert_eq!(p.write(from, b"x"), Err(Errno::EBADF));
    assert_eq!(p.read(to, 1), Err(Errno::EBADF));
    for end in [from, to] {
        assert_eq!(p.seek(end, 0, 1), Err(Errno::ESPIPE));
        assert!(matches!(
            p.ask(request::FTRUNCATE, [end, 0]),
            Err(Errno::EINVAL)
        ));
        assert_eq!(p.list(end, 512), Err(Errno::ENOTDIR));
    }
    assert_eq!(p.read_at(from, 1, 0), Err(Errno::ESPIPE));
    assert_eq!(p.write_at(to, b"x", 0), Err(Errno::ESPIPE));
}

/// One program can have 32 pipes, because each has two streams at the same server, and at most 64
/// are allowed there. The next one is `EMFILE`.
#[test]
fn a_program_has_32_pipes() {
    let p = Program::new();
    let ends: Vec<[u64; 2]> = (0..32).map(|_| p.pipe(0).unwrap()).collect();
    assert_eq!(p.pipe(0).err(), Some(Errno::EMFILE));
    for end in ends[7] {
        p.close(end).unwrap();
    }
    assert_eq!(p.pipe(0), Ok(ends[7]));
}

/// "`ENFILE` if there are 128 pipes in Hyle", whoever has made them.
#[test]
fn hyle_has_128_pipes() {
    let p = Program::new();
    for other in 40..44 {
        p.other(other).make_pipes(32);
    }
    assert_eq!(p.pipe(0).err(), Some(Errno::ENFILE));
}

/// If the server ends, its pipes fail with `EIO`. New ones at the next server work, also for somebody
/// who has to wait, and are not mistaken for the old ones with the same numbers.
#[test]
fn pipes_of_the_next_server() {
    let p = Program::new();
    let [old, old_to] = p.pipe(0).unwrap();
    p.write(old_to, b"old").unwrap();
    assert_eq!(p.read(old, 1), Ok(b"o".to_vec()));
    p.end_server("pipes");
    p.start_pipes();
    let [from, to] = p.pipe(0).unwrap();
    assert_eq!(p.stream(from), 1);
    let (stream, child) = (p.stream(to), p.fork().unwrap());
    p.after(5, move || child.write(stream, b"new"));
    assert_eq!(p.read(from, 9), Ok(b"new".to_vec()));
    assert_eq!(p.read(old, 9), Err(Errno::EIO));
    assert_eq!(p.write(old_to, b"x"), Err(Errno::EIO));
}
