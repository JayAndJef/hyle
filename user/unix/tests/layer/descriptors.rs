//! The table of descriptors, against a model that knows only what POSIX says about it.

use std::collections::BTreeMap;

use proptest::prelude::*;
use unix::errno::Errno;
use unix::numbers::{file, request};

use crate::program::{Answer, BOTH, Program, READ};

/// How many descriptors a program can have.
const MOST: u64 = 256;

/// `FD_CLOEXEC`.
const CLOSE_AT_EXEC: u64 = 1;

/// Something that a program does with its descriptors.
#[derive(Clone, Copy, Debug)]
enum Action {
    /// `open("/dev/null", …)`, for reading, writing or both, and with `O_CLOEXEC` or without.
    Open(u64, bool),
    /// `pipe2`, with `O_CLOEXEC` or without.
    Pipe(bool),
    /// `close`.
    Close(u64),
    /// `dup`.
    Dup(u64),
    /// `dup2`.
    Dup2(u64, u64),
    /// `dup3`.
    Dup3(u64, u64, bool),
    /// `fcntl` with `F_DUPFD` or `F_DUPFD_CLOEXEC`.
    DupFrom(u64, u64, bool),
    /// `fcntl` with `F_SETFD`.
    Mark(u64, bool),
    /// `fcntl` with `F_SETFL`, to wait or not.
    Wait(u64, bool),
}

/// Returns a strategy for descriptors: mostly low ones, so that they are often open.
fn descriptor() -> impl Strategy<Value = u64> {
    prop_oneof![8 => 0..12_u64, 1 => 252..260_u64, 1 => Just(u64::from(u32::MAX))]
}

/// Returns a strategy for actions.
fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        3 => (0..3_u64, any::<bool>()).prop_map(|(usage, mark)| Action::Open(usage, mark)),
        1 => any::<bool>().prop_map(Action::Pipe),
        3 => descriptor().prop_map(Action::Close),
        2 => descriptor().prop_map(Action::Dup),
        3 => (descriptor(), descriptor()).prop_map(|(from, to)| Action::Dup2(from, to)),
        2 => (descriptor(), descriptor(), any::<bool>())
            .prop_map(|(from, to, mark)| Action::Dup3(from, to, mark)),
        3 => (descriptor(), descriptor(), any::<bool>())
            .prop_map(|(from, least, mark)| Action::DupFrom(from, least, mark)),
        2 => (descriptor(), any::<bool>()).prop_map(|(at, mark)| Action::Mark(at, mark)),
        2 => (descriptor(), any::<bool>()).prop_map(|(at, never)| Action::Wait(at, never)),
    ]
}

/// What the program has open, as POSIX sees it.
#[derive(Debug, Default)]
struct Model {
    /// For each descriptor, what it leads to, and whether `exec` closes it.
    table: BTreeMap<u64, (usize, bool)>,
    /// For each thing that was ever opened, the flags of `F_GETFL`.
    things: Vec<u64>,
}

impl Model {
    /// Returns the lowest free number from here on.
    fn free(&self, least: u64) -> Result<u64, Errno> {
        let free = (least..MOST).find(|number| !self.table.contains_key(number));
        free.ok_or(Errno::EMFILE)
    }

    /// Opens something at the lowest free number.
    fn open(&mut self, flags: u64, mark: bool) -> Answer {
        let number = self.free(0)?;
        self.things.push(flags);
        self.table.insert(number, (self.things.len() - 1, mark));
        Ok(number)
    }

    /// Returns what a descriptor leads to.
    fn thing(&self, number: u64) -> Result<usize, Errno> {
        self.table
            .get(&number)
            .map(|found| found.0)
            .ok_or(Errno::EBADF)
    }

    /// Lets a second descriptor lead to the same.
    fn copy(&mut self, from: u64, to: u64, mark: bool) -> Answer {
        let thing = self.thing(from)?;
        if to >= MOST {
            return Err(Errno::EBADF);
        }
        self.table.insert(to, (thing, mark));
        Ok(to)
    }

    /// Does the same as the program.
    fn act(&mut self, action: Action) -> Answer {
        match action {
            Action::Open(usage, mark) => self.open(usage, mark),
            Action::Pipe(mark) => {
                let first = self.free(0)?;
                // Both or none.
                self.free(first + 1)?;
                self.open(READ, mark)?;
                self.open(file::WRITE_ONLY, mark)
            }
            Action::Close(at) => self.table.remove(&at).map(|_| 0).ok_or(Errno::EBADF),
            Action::Dup(from) => {
                self.thing(from)?;
                self.copy(from, self.free(0)?, false)
            }
            // It keeps its mark.
            Action::Dup2(from, to) if from == to => self.thing(from).map(|_| to),
            Action::Dup2(from, to) => self.copy(from, to, false),
            Action::Dup3(from, to, mark) => self.copy(from, to, mark),
            Action::DupFrom(from, least, mark) => {
                self.thing(from)?;
                if least >= MOST {
                    return Err(Errno::EINVAL);
                }
                self.copy(from, self.free(least)?, mark)
            }
            Action::Mark(at, mark) => {
                let found = self.table.get_mut(&at).ok_or(Errno::EBADF)?;
                found.1 = mark;
                Ok(0)
            }
            Action::Wait(at, never) => {
                let thing = self.thing(at)?;
                self.things[thing] &= !file::NEVER_WAIT;
                self.things[thing] |= if never { file::NEVER_WAIT } else { 0 };
                Ok(0)
            }
        }
    }
}

/// Lets the program do something. Of a pipe, it returns the end for writing.
fn act(p: &Program, action: Action) -> Answer {
    let flag = |mark: bool| if mark { file::CLOSE_AT_EXEC } else { 0 };
    match action {
        Action::Open(usage, mark) => p.open("/dev/null", usage | flag(mark)),
        Action::Pipe(mark) => p.pipe(flag(mark)).map(|[_, to]| to),
        Action::Close(at) => p.close(at),
        Action::Dup(from) => p.ask(request::DUP, [from]),
        Action::Dup2(from, to) => p.ask(request::DUP2, [from, to]),
        Action::Dup3(from, to, mark) => p.ask(request::DUP3, [from, to, flag(mark)]),
        Action::DupFrom(from, least, false) => p.fcntl(from, file::F_DUPFD, least),
        Action::DupFrom(from, least, true) => p.fcntl(from, file::F_DUPFD_CLOEXEC, least),
        Action::Mark(at, mark) => p.fcntl(at, file::F_SETFD, u64::from(mark)),
        Action::Wait(at, never) => {
            let flags = if never { file::NEVER_WAIT } else { 0 };
            p.fcntl(at, file::F_SETFL, flags)
        }
    }
}

/// Compares all descriptors that a program can have.
fn compare(p: &Program, model: &Model) {
    for number in 0..MOST + 2 {
        let found = model.table.get(&number).ok_or(Errno::EBADF);
        let mark = found.map(|found| u64::from(found.1) * CLOSE_AT_EXEC);
        assert_eq!(p.fcntl(number, file::F_GETFD, 0), mark, "{number}");
        let known = file::ACCESS | file::NEVER_WAIT | file::APPEND;
        let flags = p.fcntl(number, file::F_GETFL, 0).map(|flags| flags & known);
        assert_eq!(flags, found.map(|found| model.things[found.0]), "{number}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Every answer, every `FD_CLOEXEC` and every flag is as the model says.
    #[test]
    fn the_table_is_like_the_model(
        actions in prop::collection::vec(action(), 1..50),
        is_full in prop::bool::weighted(0.2),
    ) {
        let p = Program::new();
        let mut model = Model::default();
        if is_full {
            // Only a few are free, so `EMFILE` comes.
            for _ in 0..MOST - 3 {
                assert_eq!(act(p, Action::Open(BOTH, false)), model.act(Action::Open(BOTH, false)));
            }
        }
        for action in actions {
            if let Action::Dup3(from, to, _) = action && from == to {
                // POSIX does not say which error comes first if it is closed too.
                assert!(matches!(act(p, action), Err(Errno::EINVAL | Errno::EBADF)));
                continue;
            }
            assert_eq!(act(p, action), model.act(action), "{action:?}");
        }
        compare(p, &model);
        p.finish();
    }
}

/// `dup3` knows only `O_CLOEXEC`, and `pipe2` also `O_NONBLOCK`.
#[test]
fn flags_that_do_not_belong_there_are_errors() {
    let p = Program::new();
    let null = p.open("/dev/null", READ).unwrap();
    assert_eq!(p.ask(request::DUP3, [null, 9, 1]), Err(Errno::EINVAL));
    assert_eq!(
        p.ask(request::DUP3, [null, 9, file::NEVER_WAIT]),
        Err(Errno::EINVAL)
    );
    assert_eq!(p.pipe(file::CREATE).err(), Some(Errno::EINVAL));
    let [from, to] = p.pipe(file::NEVER_WAIT).unwrap();
    assert_eq!([from, to], [null + 1, null + 2]);
    assert_eq!(p.read(from, 1), Err(Errno::EAGAIN));
}

/// "`F_SETFL` changes only `O_NONBLOCK`. Locks fail with `ENOLCK`, and `F_SETOWN` with `EINVAL`."
#[test]
fn what_fcntl_cannot_do() {
    let p = Program::new();
    p.make_file("a", b"");
    let plain = p.open("a", BOTH).unwrap();
    let append = p.open("a", BOTH | file::APPEND).unwrap();
    assert_eq!(
        p.fcntl(append, file::F_GETFL, 0).unwrap() & file::APPEND,
        file::APPEND
    );
    assert_eq!(
        p.fcntl(plain, file::F_SETFL, file::APPEND),
        Err(Errno::EINVAL)
    );
    assert_eq!(p.fcntl(append, file::F_SETFL, 0), Err(Errno::EINVAL));
    // The access and the flags of `open` are ignored, as POSIX wants.
    let more = file::WRITE_ONLY | file::CREATE | file::TRUNCATE | file::NEVER_WAIT;
    assert_eq!(p.fcntl(plain, file::F_SETFL, more), Ok(0));
    let flags = p.fcntl(plain, file::F_GETFL, 0).unwrap();
    assert_eq!(
        flags & (file::ACCESS | file::NEVER_WAIT),
        BOTH | file::NEVER_WAIT
    );
    let lock = [0_u64; 4];
    for command in [file::F_GETLK, file::F_SETLK, file::F_SETLKW] {
        let answer = p.fcntl(plain, command, crate::memory::address(&lock));
        assert_eq!(answer, Err(Errno::ENOLCK), "{command}");
        assert_eq!(
            p.fcntl(99, command, crate::memory::address(&lock)),
            Err(Errno::EBADF)
        );
    }
    assert_eq!(p.fcntl(plain, file::F_SETOWN, 12), Err(Errno::EINVAL));
    assert_eq!(p.fcntl(plain, 12_345, 0), Err(Errno::EINVAL));
}

/// "256, of which at most 64 lead to the same server." Afterwards, nothing is lost.
#[test]
fn only_64_files_are_open() {
    let p = Program::new();
    p.make_file("a", b"text");
    for number in 0..64 {
        assert_eq!(p.open("a", READ), Ok(number));
    }
    assert_eq!(p.open("a", READ), Err(Errno::EMFILE));
    // Other servers and the files of the layer still work.
    assert!(p.pipe(0).is_ok());
    assert!(p.open("/dev/zero", READ).is_ok());
    p.close(7).unwrap();
    assert_eq!(p.open("a", READ), Ok(7));
    assert_eq!(p.read(7, 9), Ok(b"text".to_vec()));
}

/// With one free descriptor, `pipe` fails and leaves nothing open.
#[test]
fn half_a_pipe_does_not_exist() {
    let p = Program::new();
    for number in 0..MOST - 1 {
        assert_eq!(p.open("/dev/null", READ), Ok(number));
    }
    // If it lost streams, `pipes` would refuse one in the end.
    for _ in 0..100 {
        assert_eq!(p.pipe(0).err(), Some(Errno::EMFILE));
    }
    assert_eq!(p.open("/dev/null", READ), Ok(MOST - 1));
    p.close(3).unwrap();
    p.close(8).unwrap();
    assert_eq!(p.pipe(0), Ok([3, 8]));
}

/// A descriptor from `dup` keeps the thing open, and shares its position.
#[test]
fn copies_share_the_position() {
    let p = Program::new();
    p.make_file("a", b"abcdefghi");
    let first = p.open("a", READ).unwrap();
    let second = p.ask(request::DUP, [first]).unwrap();
    let other = p.open("a", READ).unwrap();
    assert_eq!(p.read(first, 3), Ok(b"abc".to_vec()));
    assert_eq!(p.read(second, 3), Ok(b"def".to_vec()));
    assert_eq!(p.read(other, 3), Ok(b"abc".to_vec()));
    p.close(first).unwrap();
    assert_eq!(p.read(second, 9), Ok(b"ghi".to_vec()));
    // `dup2` closes what was there: then nobody can write any more.
    let [from, to] = p.pipe(0).unwrap();
    assert_eq!(p.ask(request::DUP2, [second, to]), Ok(to));
    assert_eq!(p.read(from, 1), Ok(Vec::new()));
}
