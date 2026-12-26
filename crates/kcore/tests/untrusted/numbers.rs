//! The numbers of `docs/spec/abi.md` that these tests use, and what a test can name and see.

use kcore::machine::{REGISTERS, RegisterFormat};

use crate::machine::X86;

/// All registers of a Thread.
pub type Registers = [u64; REGISTERS];

/// Where which register is, on x86-64.
pub const FORMAT: RegisterFormat = X86.registers;

/// How many ticks of the clock a turn has.
pub const TURN: u64 = X86.turn;

/// The address in a program where all its calls return to.
pub const RETURN: u64 = 0x1002;

/// More steps than any call of these tests needs.
pub const PLENTY: u32 = 100_000;

// Calls.

pub const RETYPE: u64 = 1;
pub const COPY: u64 = 2;
pub const MOVE: u64 = 3;
pub const DELETE: u64 = 4;
pub const REVOKE: u64 = 5;
pub const ATTACH: u64 = 9;
pub const SET_REGISTERS: u64 = 10;
pub const SET_PRIORITY: u64 = 11;
pub const START: u64 = 12;
pub const STOP: u64 = 13;
pub const YIELD: u64 = 14;
pub const SEND: u64 = 15;
pub const CALL: u64 = 16;
pub const RECV: u64 = 17;
pub const REPLY: u64 = 18;
pub const REPLY_RECV: u64 = 19;
pub const SIGNAL: u64 = 20;
pub const WAIT: u64 = 21;
pub const BIND: u64 = 23;
pub const SET_SHARE: u64 = 29;
pub const USE_SHARE: u64 = 30;
pub const DISTRUST: u64 = 33;

// Types of objects.

pub const UNTYPED: u64 = 0;
pub const THREAD: u64 = 2;
pub const ENDPOINT: u64 = 3;
pub const NOTIFICATION: u64 = 4;
pub const REPLY_OBJECT: u64 = 5;
pub const PAGE: u64 = 7;

// Errors.

pub const INVALID_SLOT: u64 = 2;
pub const EMPTY_SLOT: u64 = 3;
pub const WRONG_KIND: u64 = 5;
pub const NOT_STOPPED: u64 = 20;
pub const NOT_CONFIGURED: u64 = 21;
pub const NO_PROTECTION: u64 = 35;

// The slots of the table that all Threads share.

pub const TABLE: u64 = 1;
/// The Thread of the first program, which prepares everything.
pub const FIRST: u64 = 2;
pub const SPACE: u64 = 3;
pub const INTERRUPTS: u64 = 4;
pub const PORTS: u64 = 5;
pub const SHARES: u64 = 6;
/// The Untyped from which everything is made.
pub const POOL: u64 = 7;
pub const DEVICES: u64 = 8;
/// An Endpoint where a server receives.
pub const DOOR: u64 = 20;
/// The Endpoint for faults.
pub const FAULTS: u64 = 21;
/// A Notification. An interrupt signals it.
pub const BELL: u64 = 24;
/// Another one, with an interrupt of its own.
pub const OTHER_BELL: u64 = 25;
/// Slots that are empty at first: this one and the 9 after it.
pub const SPARE: u64 = 60;
/// The last slot of the table.
pub const LAST: u64 = 511;

/// How many places for a Thread there are, with that of the first program, which has number 0.
pub const PLACES: usize = 7;

fn slot(first: u64, place: usize) -> u64 {
    assert!(place < PLACES, "there is no place {place}");
    first + u64::try_from(place).unwrap()
}

/// The slot with the capability for the Thread at a place. Each place is an Untyped of 4 KiB, so
/// every Thread that is ever made there has the same address.
pub fn thread(place: usize) -> u64 {
    if place == 0 { FIRST } else { slot(100, place) }
}

/// The Untyped of a place.
pub fn untyped(place: usize) -> u64 {
    slot(120, place)
}

/// The slot for a copy of the capability for the Thread at a place.
pub fn copied(place: usize) -> u64 {
    slot(140, place)
}

/// The Reply that the Thread at a place receives with.
pub fn reply_of(place: usize) -> u64 {
    slot(30, place)
}

/// What exists when a test starts. All Threads apart from the first program are Stopped, are
/// ready to be started, and have no mark.
#[derive(Clone, Debug)]
pub struct Scene {
    /// Whether the kernel can protect others from untrusted programs.
    pub has_protection: bool,
    /// The priorities of the Threads at the places from 1 on.
    pub priorities: Vec<u64>,
    /// Whether these Threads send their faults to [`FAULTS`].
    pub has_handler: bool,
}

impl Scene {
    /// A computer that can protect others, with Threads of these priorities.
    pub fn new(priorities: &[u64]) -> Self {
        Self {
            has_protection: true,
            priorities: priorities.to_vec(),
            has_handler: false,
        }
    }

    /// The same without protection.
    pub fn without_protection(self) -> Self {
        Self {
            has_protection: false,
            ..self
        }
    }

    /// The same, but somebody can receive messages about faults.
    pub fn with_handler(self) -> Self {
        Self {
            has_handler: true,
            ..self
        }
    }
}

/// Why the kernel is entered.
#[derive(Clone, Debug)]
pub enum Cause {
    /// The Thread that runs makes the call in these registers.
    Call(Box<Registers>),
    /// The Thread that runs causes a fault.
    Fault,
    /// The interrupt that is connected with this Notification: [`BELL`] or [`OTHER_BELL`].
    Interrupt(u64),
    /// The timer.
    Timer,
}

/// What became of a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// It is over, with this result.
    Result(u64),
    /// The Thread will make it again, because it is not finished.
    Again,
    /// The Thread waits, is Stopped or is dead.
    Gone,
}

/// What the kernel must know about the Thread that is about to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Next {
    /// Whether the processor must forget its guesses before this Thread runs.
    pub forget: bool,
    /// Whether the Thread is marked. If so, the buffers are cleared at this exit, and the
    /// guesses are forgotten at the next entry.
    pub is_marked: bool,
}

/// What can be seen after an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// What became of the call, if the entry was one.
    pub answer: Option<Answer>,
    /// The address of the Thread that runs now, and what the kernel says about it. `None` if the
    /// processor sleeps.
    pub current: Option<(u64, Next)>,
    /// The registers of that Thread.
    pub registers: Option<Box<Registers>>,
    /// When the kernel must look again at the latest.
    pub deadline: Option<u64>,
}

/// The core, or the stand-in for it.
pub trait Kernel {
    /// The kernel is entered at this time. A long call may take this many steps.
    fn enter(&mut self, now: u64, cause: &Cause, steps: u32) -> Seen;

    /// Returns what can be seen at the start.
    fn look(&self) -> Seen;

    /// Returns the address of the Thread that a slot of the table names.
    fn thread_in(&self, slot: u64) -> Option<u64>;

    /// A program fills a Page of its own at this address.
    fn fill(&mut self, page: u64, value: u64);
}

/// Random numbers that are the same in each run with the same seed.
#[derive(Clone, Debug)]
pub struct Dice(pub u64);

impl Dice {
    /// Returns a number below `end`.
    pub fn below(&mut self, end: u64) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ mixed >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        (mixed ^ mixed >> 31) % end
    }

    /// Returns one of these.
    pub fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[usize::try_from(self.below(u64::try_from(all.len()).unwrap())).unwrap()]
    }

    /// Returns true once in `times`.
    pub fn once_in(&mut self, times: u64) -> bool {
        self.below(times) == 0
    }
}
