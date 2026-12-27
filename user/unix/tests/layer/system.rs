//! Memory, the computer, and the end of the program.
//!
//! On this system the layer gets addresses that lead nowhere, so no test here uses the memory.

use unix::errno::Errno;
use unix::numbers::{file, memory, request};

use crate::memory::place;
use crate::program::{Answer, BOTH, Program, READ};
use crate::world::{End, until_end};

/// The size of a Page.
const PAGE: u64 = 4_096;
/// New memory that nobody shares.
const NEW: u64 = memory::PRIVATE | memory::ANONYMOUS;
/// −1 as a descriptor.
const NOTHING: u64 = u64::MAX;

/// `mmap`, with the address chosen by the layer.
fn map(p: &Program, size: u64, access: u64, flags: u64, descriptor: u64) -> Answer {
    p.ask(request::MMAP, [0, size, access, flags, descriptor, 0])
}

/// New memory "counts at once", so "`ENOMEM` comes early". With `PROT_NONE`, it counts nothing.
#[test]
fn memory_counts_at_once() {
    let p = Program::new();
    p.set_pot(1_000);
    let usual = memory::READ | memory::WRITE;
    let first = map(p, 300 * PAGE, usual, NEW, NOTHING).unwrap();
    let second = map(p, 300 * PAGE - 1, usual, NEW, NOTHING).unwrap();
    assert_eq!((first % PAGE, second % PAGE), (0, 0));
    assert!(first.abs_diff(second) >= 300 * PAGE);
    assert_eq!(map(p, 500 * PAGE, usual, NEW, NOTHING), Err(Errno::ENOMEM));
    let kept = map(p, 100_000 * PAGE, 0, NEW, NOTHING).unwrap();
    assert_eq!(
        p.ask(request::MPROTECT, [kept, 500 * PAGE, usual]),
        Err(Errno::ENOMEM)
    );
    assert_eq!(p.ask(request::MUNMAP, [first, 300 * PAGE]), Ok(0));
    assert_eq!(p.ask(request::MPROTECT, [kept, 200 * PAGE, usual]), Ok(0));
    assert!(map(p, 100 * PAGE, usual, NEW, NOTHING).is_ok());
}

/// What the page calls missing or different.
#[test]
fn memory_that_is_missing() {
    let p = Program::new();
    let usual = memory::READ | memory::WRITE;
    let all = usual | memory::EXECUTE;
    assert_eq!(map(p, PAGE, all, NEW, NOTHING), Err(Errno::ENOTSUP));
    assert_eq!(map(p, 0, usual, NEW, NOTHING), Err(Errno::EINVAL));
    // Neither `MAP_PRIVATE` nor `MAP_SHARED`.
    assert_eq!(
        map(p, PAGE, usual, memory::ANONYMOUS, NOTHING),
        Err(Errno::EINVAL)
    );
    let shared = memory::SHARED | memory::ANONYMOUS;
    assert_eq!(map(p, PAGE, usual, shared, NOTHING), Err(Errno::ENOTSUP));
    let [from, _] = p.pipe(0).unwrap();
    let folder = p.open(".", file::FOLDER).unwrap();
    for other in [from, folder] {
        assert_eq!(
            map(p, PAGE, READ + 1, memory::PRIVATE, other),
            Err(Errno::ENODEV)
        );
    }
    assert_eq!(map(p, PAGE, usual, memory::PRIVATE, 99), Err(Errno::EBADF));
    p.make_file("a", b"abc");
    let a = p.open("a", BOTH).unwrap();
    assert_eq!(map(p, PAGE, usual, memory::SHARED, a), Err(Errno::ENOTSUP));

    let used = map(p, 4 * PAGE, usual, NEW, NOTHING).unwrap();
    // "Works if nothing changes. Otherwise it is missing."
    assert_eq!(p.ask(request::MPROTECT, [used, PAGE, usual]), Ok(0));
    assert_eq!(
        p.ask(request::MPROTECT, [used, PAGE, memory::READ]),
        Err(Errno::ENOTSUP)
    );
    assert_eq!(
        p.ask(request::MPROTECT, [used + 1, PAGE, usual]),
        Err(Errno::EINVAL)
    );
    assert_eq!(p.ask(request::MUNMAP, [used + 1, PAGE]), Err(Errno::EINVAL));
    assert_eq!(p.ask(request::MADVISE, [used, PAGE, 3]), Ok(0));
    assert_eq!(
        p.ask(request::MADVISE, [used, PAGE, memory::DONT_NEED]),
        Err(Errno::EINVAL)
    );
    // In the middle, and again: POSIX allows memory that is not there.
    assert_eq!(p.ask(request::MUNMAP, [used + PAGE, PAGE]), Ok(0));
    assert_eq!(p.ask(request::MUNMAP, [used, 4 * PAGE]), Ok(0));
}

/// `uname` gives the names of the page, and `getpriority` and `nice` change nothing.
#[test]
fn what_the_computer_is() {
    let p = Program::new();
    let mut names = [[0_u8; 65]; 6];
    let to = place(&mut names);
    assert_eq!(p.ask(request::UNAME, [to]), Ok(0));
    let name = |at: usize| {
        let bytes = names[at].split(|byte| *byte == 0).next().unwrap();
        std::str::from_utf8(bytes).unwrap()
    };
    assert_eq!([name(0), name(1), name(4)], ["Hyle", "hyle", "x86_64"]);
    assert!(!name(2).is_empty());
    assert_eq!(p.ask(request::SETPRIORITY, [0, 0, 5]), Err(Errno::EPERM));
    // All times of processors are 0.
    let mut times = [9_u64; 4];
    let to = place(&mut times);
    assert!(p.ask(request::TIMES, [to]).is_ok());
    assert_eq!(times, [0; 4]);
}

/// "The lowest 8 bits reach the parent."
#[test]
fn the_end() {
    for (code, expected) in [(0, 0), (3, 3), (0x1ff, 0xff), (u64::MAX, 0xff)] {
        let p = Program::new();
        let end = until_end(|| p.ask(request::EXIT_GROUP, [code]));
        let End::Exit(found) = end else {
            panic!("{end:?}");
        };
        assert_eq!(found & 0xff, expected);
        p.finish();
    }
}
