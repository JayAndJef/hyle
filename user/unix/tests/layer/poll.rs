//! `poll` and `select`.

use unix::errno::Errno;
use unix::numbers::{file, request};

use crate::memory::{address, place};
use crate::program::{Answer, BOTH, ERROR, GONE, IN, INVALID, OUT, Program, Wish, set};
use crate::world::PROGRAM;

/// Asks for several descriptors at once, and returns what is there.
fn poll<const COUNT: usize>(
    p: &Program,
    wishes: [(u64, u16); COUNT],
    pause: i32,
) -> (Answer, [u16; COUNT]) {
    let mut wishes = wishes.map(|(number, events)| Wish::new(number, events));
    let answer = p.poll(&mut wishes, pause);
    (answer, wishes.map(|wish| wish.found))
}

/// Files are always ready, and so is everything that never waits.
#[test]
fn files_are_always_ready() {
    let p = Program::new();
    p.make_file("a", b"");
    let a = p.open("a", BOTH).unwrap();
    let null = p.open("/dev/null", BOTH).unwrap();
    let folder = p.open(".", 0).unwrap();
    let (answer, found) = poll(p, [(a, IN | OUT), (null, IN | OUT), (folder, IN)], -1);
    assert_eq!((answer, found), (Ok(3), [IN | OUT, IN | OUT, IN]));
}

/// Pipes that are empty, half full, full, and without somebody at the other end.
#[test]
fn pipes_in_all_states() {
    let p = Program::new();
    let [from, to] = p.pipe(0).unwrap();
    assert_eq!(poll(p, [(from, IN), (to, OUT)], 0), (Ok(1), [0, OUT]));
    p.write(to, b"x").unwrap();
    assert_eq!(poll(p, [(from, IN), (to, OUT)], 0), (Ok(2), [IN, OUT]));
    p.write(to, &[0; 65_535]).unwrap();
    assert_eq!(poll(p, [(from, IN), (to, OUT)], 0), (Ok(1), [IN, 0]));
    // What nobody asks for does not count.
    assert_eq!(poll(p, [(from, 0), (to, 0)], 0), (Ok(0), [0, 0]));
    // "A pipe without a writer gives `POLLHUP`, and one without a reader `POLLERR`."
    let copy = p.ask(request::DUP, [from]).unwrap();
    p.close(from).unwrap();
    p.close(to).unwrap();
    let (answer, found) = poll(p, [(copy, IN)], -1);
    assert_eq!((answer, found), (Ok(1), [IN | GONE]));
    p.read(copy, 65_536).unwrap();
    // These come without a wish.
    assert_eq!(poll(p, [(copy, 0)], -1), (Ok(1), [GONE]));
    let [from, to] = p.pipe(0).unwrap();
    p.close(from).unwrap();
    let (answer, found) = poll(p, [(to, 0)], -1);
    assert_eq!((answer, found[0] & ERROR), (Ok(1), ERROR));
}

/// A closed descriptor is `POLLNVAL`, and a negative one is skipped.
#[test]
fn descriptors_that_are_not_open() {
    let p = Program::new();
    let [from, _to] = p.pipe(0).unwrap();
    let mut wishes = [Wish::new(99, IN), Wish::new(from, IN), Wish::new(0, IN)];
    wishes[2].number = -1;
    assert_eq!(p.poll(&mut wishes, -1), Ok(1));
    assert_eq!(wishes.map(|wish| wish.found), [INVALID, 0, 0]);
    let answer = p.ask(request::POLL, [address(&wishes), 257, 0]);
    assert_eq!(answer, Err(Errno::EINVAL));
}

/// A pause with nobody is a pause. It is never too short, and at most 2 ms too long.
#[test]
fn poll_ends_in_time() {
    let p = Program::new();
    let [from, to] = p.pipe(0).unwrap();
    let time = |work: &dyn Fn()| {
        let before = p.now();
        work();
        (p.now() - before) / 1_000_000
    };
    assert_eq!(
        time(&|| assert_eq!(poll(p, [(from, IN)], 0), (Ok(0), [0]))),
        0
    );
    for pause in [1, 30, 5_000] {
        let took = time(&|| assert_eq!(poll(p, [(from, IN)], pause), (Ok(0), [0])));
        let pause = u64::try_from(pause).unwrap();
        assert!(
            (pause..pause + 2).contains(&took),
            "{took} instead of {pause}"
        );
        let took = time(&|| assert_eq!(p.poll(&mut [], i32::try_from(pause).unwrap()), Ok(0)));
        assert!(
            (pause..pause + 2).contains(&took),
            "{took} instead of {pause}"
        );
    }
    // Something that others do meanwhile and that nobody asked for does not make it longer.
    let stream = p.stream(to);
    let child = p.fork().unwrap();
    p.after(10, move || child.write(stream, b"x"));
    let took = time(&|| assert_eq!(poll(p, [(from, 0)], 20), (Ok(0), [0])));
    assert!((20..22).contains(&took), "{took}");
    assert_eq!(poll(p, [(from, IN)], 20), (Ok(1), [IN]));
}

/// `ppoll` changes the blocked signals only while it waits, so no signal falls between.
#[test]
fn ppoll_lets_a_signal_through() {
    let p = Program::new();
    p.handle(10, 0, || {});
    p.mask(0, &[10]);
    p.kill(i64::try_from(PROGRAM).unwrap(), 10).unwrap();
    let none = 0_u64;
    let answer = p.ask(request::PPOLL, [0, 0, 0, address(&none), 8]);
    assert_eq!(answer, Err(Errno::EINTR));
    assert_eq!(p.take_ran(), [10]);
    assert_eq!(p.mask(0, &[]), set(&[10]));
    let time = [0_i64, -1];
    let answer = p.ask(request::PPOLL, [0, 0, address(&time), 0, 8]);
    assert_eq!(answer, Err(Errno::EINVAL));
}

/// `select` counts every bit that stays, and clears the others.
#[test]
fn select_changes_its_sets() {
    let p = Program::new();
    let [from, to] = p.pipe(0).unwrap();
    // A descriptor beyond the first word of the set.
    let high = p.fcntl(from, file::F_DUPFD, 70).unwrap();
    let ask = |reads: &[u64], writes: &[u64], pause: Option<[i64; 2]>| {
        let bits = |numbers: &[u64]| {
            let mut words = [0_u64; 16];
            for number in numbers {
                words[usize::try_from(number / 64).unwrap()] |= 1 << (number % 64);
            }
            words
        };
        let (mut reads, mut writes) = (bits(reads), bits(writes));
        let pause = pause.as_ref().map_or(0, address);
        let words = [71, place(&mut reads), place(&mut writes), 0, pause];
        let answer = p.ask(request::SELECT, words);
        let list = |words: [u64; 16]| {
            let is_in = |number: &u64| {
                words[usize::try_from(number / 64).unwrap()] >> (number % 64) & 1 != 0
            };
            (0..1_024).filter(is_in).collect::<Vec<u64>>()
        };
        (answer, list(reads), list(writes))
    };
    assert_eq!(ask(&[from, high], &[to], None), (Ok(1), vec![], vec![to]));
    p.write(to, b"x").unwrap();
    assert_eq!(
        ask(&[from, high], &[to], None),
        (Ok(3), vec![from, high], vec![to])
    );
    p.read(from, 1).unwrap();
    assert_eq!(
        ask(&[from, high], &[], Some([0, 0])),
        (Ok(0), vec![], vec![])
    );
    let before = p.now();
    assert_eq!(
        ask(&[from, high], &[], Some([0, 7_000])),
        (Ok(0), vec![], vec![])
    );
    assert!((7..9).contains(&((p.now() - before) / 1_000_000)));
    assert_eq!(ask(&[60], &[], None).0, Err(Errno::EBADF));
    assert_eq!(ask(&[from], &[], Some([-1, 0])).0, Err(Errno::EINVAL));
    assert_eq!(
        p.ask(request::SELECT, [1_025, 0, 0, 0, 0]),
        Err(Errno::EINVAL)
    );
    // Without a writer, `read` would not wait, so the pipe is ready.
    p.close(to).unwrap();
    assert_eq!(ask(&[from], &[], None), (Ok(1), vec![from], vec![]));
}
