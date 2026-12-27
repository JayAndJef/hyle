//! The program under test, with a function for each request of the C library that it needs.

use std::cell::RefCell;
use std::ops::Deref;

use protocol::programs::SignalSet;
use protocol::start_page::{Nowhere, Streams, UnixStart};
use unix::errno::Errno;
use unix::files::Stat;
use unix::layer::{Layer, call};
use unix::numbers::{file, request};
use unix::signals::{Action, Info};
use unix::table::Object;
use unix::time::Timespec;

use crate::memory::{address, caller, place, start, text};
use crate::world::{Calls, Computer, Other, PROGRAM, TERMINAL, World, keep, name, number};

/// `AT_FDCWD`: the current folder.
pub const HERE: u64 = file::AT_FOLDER;

/// Only reading, for [`Program::open`].
pub const READ: u64 = 0;
/// Reading and writing.
pub const BOTH: u64 = file::READ_WRITE;
/// Reading and writing, and the file is made if it is missing.
pub const MAKE: u64 = file::READ_WRITE | file::CREATE;

/// `POLLIN`.
pub const IN: u16 = 1;
/// `POLLOUT`.
pub const OUT: u16 = 4;
/// `POLLERR`.
pub const ERROR: u16 = 8;
/// `POLLHUP`.
pub const GONE: u16 = 16;
/// `POLLNVAL`.
pub const INVALID: u16 = 32;

/// The answer of a request: a number, or `errno`.
pub type Answer = Result<u64, Errno>;

/// The program under test. It stays until all tests are over, so handlers can use it.
pub struct Program {
    /// What is around it.
    pub world: &'static World,
    /// The layer.
    pub layer: RefCell<Layer<Calls, Computer>>,
}

impl Deref for Program {
    type Target = World;

    fn deref(&self) -> &World {
        self.world
    }
}

/// One descriptor for `poll`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wish {
    /// The descriptor.
    pub number: i32,
    /// What the program wants to know.
    pub events: u16,
    /// What is there.
    pub found: u16,
}

impl Wish {
    /// Asks for these events.
    pub fn new(number: u64, events: u16) -> Self {
        Self {
            number: i32::try_from(number).unwrap(),
            events,
            // It must be written in any case.
            found: 0xffff,
        }
    }
}

/// How `wait` tells of a program that has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    /// Its number.
    pub program: u64,
    /// The word with its code or signal.
    pub status: u32,
}

/// Returns a set with these signals.
pub fn set(signals: &[u64]) -> u64 {
    signals
        .iter()
        .fold(0, |sum, signal| sum | 1 << (signal - 1))
}

/// Returns what a program finds that has no terminal, no alarm, and nothing set for signals.
pub fn plain_start() -> UnixStart {
    UnixStart {
        streams: Streams::default(),
        nowhere: Nowhere::default(),
        terminal: None,
        program: number(PROGRAM),
        creator: number(1),
        ignored: SignalSet::EMPTY,
        blocked: SignalSet::EMPTY,
        alarm: None,
        interval: 0,
        umask: 0o022,
    }
}

impl Program {
    /// Starts everything, and the program without a descriptor and without a terminal.
    pub fn new() -> &'static Self {
        Self::with(&plain_start())
    }

    /// Does the same, with [the terminal](TERMINAL) of its session.
    pub fn at_terminal() -> &'static Self {
        Self::with(&UnixStart {
            terminal: Some(name(TERMINAL)),
            ..plain_start()
        })
    }

    /// Starts everything, and the program with this start.
    pub fn with(start: &UnixStart) -> &'static Self {
        let world = World::new();
        world.let_in(PROGRAM);
        let computer = Computer {
            world,
            program: PROGRAM,
        };
        let layer = Layer::new(world.network.root(PROGRAM), computer, start).unwrap();
        world.note_program(PROGRAM);
        keep(Self {
            world,
            layer: RefCell::new(layer),
        })
    }

    /// Sends a request with these words, and zeros behind them.
    pub fn ask<const COUNT: usize>(&self, number: u64, words: [u64; COUNT]) -> Answer {
        let mut all = [0; 6];
        all[..COUNT].copy_from_slice(&words);
        let word = call(&self.layer, caller(), number, all);
        u64::try_from(word).map_err(|_| Errno(u16::try_from(-word).unwrap()))
    }

    /// `open`.
    pub fn open(&self, path: impl AsRef<[u8]>, flags: u64) -> Answer {
        self.open_at(HERE, path, flags)
    }

    /// `openat`.
    pub fn open_at(&self, folder: u64, path: impl AsRef<[u8]>, flags: u64) -> Answer {
        let path = text(path);
        self.ask(request::OPENAT, [folder, start(&path), flags, 0o666])
    }

    /// `close`.
    pub fn close(&self, descriptor: u64) -> Answer {
        self.ask(request::CLOSE, [descriptor])
    }

    /// `read`. Returns the bytes.
    pub fn read(&self, descriptor: u64, most: usize) -> Result<Vec<u8>, Errno> {
        let mut bytes = vec![0xee; most];
        let to = place(&mut bytes[..]);
        let count = self.ask(request::READ, [descriptor, to, most as u64])?;
        bytes.truncate(usize::try_from(count).unwrap());
        Ok(bytes)
    }

    /// `write`.
    pub fn write(&self, descriptor: u64, bytes: &[u8]) -> Answer {
        let size = bytes.len() as u64;
        self.ask(request::WRITE, [descriptor, address(bytes), size])
    }

    /// `pread`.
    pub fn read_at(&self, descriptor: u64, most: usize, at: u64) -> Result<Vec<u8>, Errno> {
        let mut bytes = vec![0xee; most];
        let to = place(&mut bytes[..]);
        let count = self.ask(request::PREAD64, [descriptor, to, most as u64, at])?;
        bytes.truncate(usize::try_from(count).unwrap());
        Ok(bytes)
    }

    /// `pwrite`.
    pub fn write_at(&self, descriptor: u64, bytes: &[u8], at: u64) -> Answer {
        let size = bytes.len() as u64;
        self.ask(request::PWRITE64, [descriptor, address(bytes), size, at])
    }

    /// `lseek`.
    pub fn seek(&self, descriptor: u64, by: i64, from: u64) -> Answer {
        self.ask(request::LSEEK, [descriptor, by.cast_unsigned(), from])
    }

    /// `pipe2`. Returns the end for reading, and that for writing.
    pub fn pipe(&self, flags: u64) -> Result<[u64; 2], Errno> {
        let mut ends = [0_u32; 2];
        self.ask(request::PIPE2, [place(&mut ends), flags])?;
        Ok(ends.map(u64::from))
    }

    /// `fcntl`.
    pub fn fcntl(&self, descriptor: u64, command: u64, value: u64) -> Answer {
        self.ask(request::FCNTL, [descriptor, command, value])
    }

    /// Sends a request with a path and up to two more words.
    pub fn with_path(&self, number: u64, path: impl AsRef<[u8]>, more: [u64; 2]) -> Answer {
        let path = text(path);
        self.ask(number, [start(&path), more[0], more[1]])
    }

    /// `mkdir`.
    pub fn make_folder(&self, path: impl AsRef<[u8]>) -> Answer {
        self.with_path(request::MKDIR, path, [0o777, 0])
    }

    /// `symlink`.
    pub fn link(&self, target: impl AsRef<[u8]>, path: impl AsRef<[u8]>) -> Answer {
        let target = text(target);
        let path = text(path);
        self.ask(request::SYMLINK, [start(&target), start(&path)])
    }

    /// Makes a file with this text.
    pub fn make_file(&self, path: impl AsRef<[u8]>, bytes: &[u8]) {
        let file = self.open(path, MAKE | file::TRUNCATE).unwrap();
        assert_eq!(self.write(file, bytes), Ok(bytes.len() as u64));
        assert_eq!(self.close(file), Ok(0));
    }

    /// `fstatat`.
    pub fn stat_at(&self, folder: u64, path: impl AsRef<[u8]>, flags: u64) -> Result<Stat, Errno> {
        let path = text(path);
        let mut stat = Stat::default();
        let to = place(&mut stat);
        self.ask(request::NEWFSTATAT, [folder, start(&path), to, flags])?;
        Ok(stat)
    }

    /// `stat`.
    pub fn stat(&self, path: impl AsRef<[u8]>) -> Result<Stat, Errno> {
        self.stat_at(HERE, path, 0)
    }

    /// `fstat`.
    pub fn stat_of(&self, descriptor: u64) -> Result<Stat, Errno> {
        let mut stat = Stat::default();
        let to = place(&mut stat);
        self.ask(request::FSTAT, [descriptor, to])?;
        Ok(stat)
    }

    /// `getcwd`.
    pub fn folder(&self) -> Result<String, Errno> {
        let mut bytes = vec![0_u8; 5_000];
        let to = place(&mut bytes[..]);
        let size = self.ask(request::GETCWD, [to, 5_000])?;
        bytes.truncate(usize::try_from(size).unwrap());
        assert_eq!(bytes.pop(), Some(0));
        Ok(String::from_utf8(bytes).unwrap())
    }

    /// Reads the rest of a list with `getdents64`, in pieces of this size.
    pub fn list(&self, descriptor: u64, size: usize) -> Result<Vec<String>, Errno> {
        let mut names = Vec::new();
        loop {
            // The entries begin at a multiple of 8.
            let mut words = vec![0_u64; size / 8];
            let to = place(&mut words[..]);
            let count = self.ask(request::GETDENTS64, [descriptor, to, size as u64])?;
            if count == 0 {
                return Ok(names);
            }
            let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            let mut rest = &bytes[..usize::try_from(count).unwrap()];
            while !rest.is_empty() {
                let size = usize::from(u16::from_le_bytes([rest[16], rest[17]]));
                let name = rest[19..size].split(|byte| *byte == 0).next().unwrap();
                names.push(String::from_utf8(name.to_vec()).unwrap());
                rest = &rest[size..];
            }
        }
    }

    /// Returns the number of the stream behind a descriptor, for [`Other`].
    pub fn stream(&self, descriptor: u64) -> u64 {
        match self.layer.borrow().table.get(descriptor).unwrap().object {
            Object::Stream(open) => open.number,
            ref object => panic!("{object:?} is no stream"),
        }
    }

    /// `fork`. Returns the child.
    pub fn fork(&self) -> Result<Other, Errno> {
        let number = self.ask(request::FORK, [])?;
        Ok(self.world.other(number))
    }

    /// `wait4` for a program, a group, or any child, with −1.
    pub fn wait(&self, who: i64, options: u64) -> Result<Option<Ended>, Errno> {
        let mut status = 0xeeee_eeee_u32;
        let to = place(&mut status);
        let program = self.ask(request::WAIT4, [who.cast_unsigned(), to, options, 0])?;
        Ok((program != 0).then_some(Ended { program, status }))
    }

    /// `waitid`, with the kind of number first.
    pub fn wait_id(&self, kind: u64, id: u64, options: u64) -> Result<Info, Errno> {
        let mut info = Info::default();
        let to = place(&mut info);
        self.ask(request::WAITID, [kind, id, to, options, 0])?;
        Ok(info)
    }

    /// `sigaction`, with the address of a handler, 0 for the usual, or 1 to ignore it.
    pub fn action(&self, signal: u64, handler: u64, flags: u64, mask: u64) -> Answer {
        let action = Action {
            handler,
            flags,
            restorer: 0,
            mask,
        };
        self.ask(request::RT_SIGACTION, [signal, address(&action), 0, 8])
    }

    /// Lets a function handle a signal.
    pub fn handle(&self, signal: u64, flags: u64, work: impl Fn() + 'static) {
        let handler = self.world.handler(move |_| work());
        assert_eq!(self.action(signal, handler, flags, 0), Ok(0));
    }

    /// `sigprocmask`: 0 blocks more signals, 1 fewer, and 2 exactly these. Returns those from before.
    pub fn mask(&self, how: u64, signals: &[u64]) -> u64 {
        let (new, mut old) = (set(signals), 0_u64);
        let to = place(&mut old);
        let answer = self.ask(request::RT_SIGPROCMASK, [how, address(&new), to, 8]);
        assert_eq!(answer, Ok(0));
        old
    }

    /// `sigpending`.
    pub fn pending(&self) -> u64 {
        let mut signals = 0_u64;
        let to = place(&mut signals);
        assert_eq!(self.ask(request::RT_SIGPENDING, [to, 8]), Ok(0));
        signals
    }

    /// `kill`.
    pub fn kill(&self, to: i64, signal: u64) -> Answer {
        self.ask(request::KILL, [to.cast_unsigned(), signal])
    }

    /// `poll`, with a pause in thousandths of a second, or −1.
    pub fn poll(&self, wishes: &mut [Wish], pause: i32) -> Answer {
        let (count, to) = (wishes.len() as u64, place(wishes));
        self.ask(request::POLL, [to, count, i64::from(pause).cast_unsigned()])
    }

    /// `nanosleep`. Also returns what is written as the rest.
    pub fn sleep(&self, seconds: i64, nanoseconds: i64) -> (Answer, Timespec) {
        let time = Timespec {
            seconds,
            nanoseconds,
        };
        let mut rest = Timespec {
            seconds: -1,
            nanoseconds: -1,
        };
        let to = place(&mut rest);
        let answer = self.ask(request::NANOSLEEP, [address(&time), to]);
        (answer, rest)
    }
}
