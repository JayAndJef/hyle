//! The numbers of `docs/spec/abi.md` and `processor-time.md` that these tests use.
//!
//! The crate `abi` does not have those for shares yet, so all of them are written down here,
//! from the page and not from the code.

use kcore::machine::{REGISTERS, RegisterFormat};

use crate::machine::X86;

/// All registers of a Thread.
pub type Registers = [u64; REGISTERS];

/// Where which register is, on x86-64.
pub const FORMAT: RegisterFormat = X86.registers;

// Time. The clock of these tests ticks 100,000 times per second, so a tick is 10
// microseconds, and every limit of the specification is a whole number of ticks.

/// 1 ms.
pub const MS: u64 = X86.ticks_per_second / 1000;
/// "A turn is 10 ms of processor time."
pub const TURN: u64 = X86.turn;
/// "Time is divided into periods of 100 ms."
pub const PERIOD: u64 = 100 * MS;
/// What an amount of one thousandth stands for in a period.
pub const PART: u64 = PERIOD / 1000;
/// "It looks again after at most 50 microseconds."
pub const LOOK: u64 = X86.ticks_per_second / 20_000;
/// One tick in nanoseconds, which is what `time_used` returns.
pub const TICK: u64 = 1_000_000_000 / X86.ticks_per_second;

const _: () = assert!(TURN == 10 * MS && PART == 10 && LOOK == 5 && TICK == 10_000);

/// "64, with the numbers 0 to 63."
pub const SHARE_COUNT: u64 = 64;
/// "0 to 1,000 thousandths."
pub const MOST_AMOUNT: u64 = 1000;
/// "Servers in a chain that one client pays for."
pub const LONGEST_CHAIN: u32 = 8;
/// "The kernel moves at most 64 of them each time it is entered."
pub const MOST_MOVED: usize = 64;

// Calls.

pub const RETYPE: u64 = 1;
pub const COPY: u64 = 2;
pub const MOVE: u64 = 3;
pub const DELETE: u64 = 4;
pub const REVOKE: u64 = 5;
pub const ATTACH: u64 = 9;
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
pub const NARROW: u64 = 22;
pub const BIND: u64 = 23;
pub const SET_SHARE: u64 = 29;
pub const USE_SHARE: u64 = 30;
pub const TIME_USED: u64 = 31;

// Errors.

pub const INVALID_SLOT: u64 = 2;
pub const EMPTY_SLOT: u64 = 3;
pub const SLOT_IN_USE: u64 = 4;
pub const WRONG_KIND: u64 = 5;
pub const INVALID_COUNT: u64 = 8;
pub const INVALID_PRIORITY: u64 = 19;
pub const REPLY_IN_USE: u64 = 23;
pub const NO_CALLER: u64 = 24;
pub const CANCELLED: u64 = 25;
pub const NO_REPLY: u64 = 26;
pub const OUT_OF_RANGE: u64 = 27;
pub const NOTIFICATION_IN_USE: u64 = 29;
pub const INVALID_AMOUNT: u64 = 30;

/// The label of a message about a fault.
pub const FAULT: u64 = 0xfa17;

// The slots of the table that all Threads share.

pub const TABLE: u64 = 1;
/// The Thread of the first program, which prepares everything.
pub const FIRST_SLOT: u64 = 2;
pub const SPACE: u64 = 3;
pub const INTERRUPTS: u64 = 4;
pub const PORTS: u64 = 5;
/// The places of all devices.
pub const DEVICES: u64 = 8;
/// "Shares, for all numbers."
pub const SHARES: u64 = 6;
/// The Untyped from which everything is made.
pub const POOL: u64 = 7;
/// Slots that are empty at first: this one and the 9 after it.
pub const SPARE: u64 = 60;
/// The last slot of the table.
pub const LAST: u64 = 511;
/// Most objects lie in an Untyped of their own, whose slot is this much further on. See
/// [`Object::has_untyped`].
pub const UNTYPED_OF: u64 = 200;

const FIRST_ENDPOINT: u64 = 20;
const FIRST_REPLY: u64 = 36;
const FIRST_BELL: u64 = 52;
const FIRST_THREAD: u64 = 100;
/// Only the test with the most servers needs more Replies than 16.
const MORE_REPLIES: u64 = 420;
/// Only the same test needs more Threads than 119.
const MORE_THREADS: u64 = 260;

/// An object of the scene, by its number from 0 on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    /// Number 0 is the first program.
    Thread(usize),
    Endpoint(usize),
    Reply(usize),
    /// A Notification.
    Bell(usize),
}

impl Object {
    /// Returns the slot that names it.
    pub fn slot(self) -> u64 {
        let (first, number) = match self {
            Self::Thread(0) => return FIRST_SLOT,
            Self::Thread(number @ 120..) => (MORE_THREADS, number - 120),
            Self::Reply(number @ 16..) => (MORE_REPLIES, number - 16),
            Self::Thread(number) => (FIRST_THREAD, number),
            Self::Endpoint(number) => (FIRST_ENDPOINT, number),
            Self::Reply(number) => (FIRST_REPLY, number),
            Self::Bell(number) => (FIRST_BELL, number),
        };
        first + u64::try_from(number).unwrap()
    }

    /// Reports whether it has an Untyped of its own, so that a test can destroy it.
    pub fn has_untyped(self) -> bool {
        !matches!(self, Self::Thread(120..) | Self::Reply(16..))
    }

    /// Returns the object that this slot names at first.
    pub fn in_slot(slot: u64) -> Option<Self> {
        let number = |first: u64| usize::try_from(slot - first).unwrap();
        Some(match slot {
            FIRST_SLOT => Self::Thread(0),
            FIRST_ENDPOINT..FIRST_REPLY => Self::Endpoint(number(FIRST_ENDPOINT)),
            FIRST_REPLY..FIRST_BELL => Self::Reply(number(FIRST_REPLY)),
            FIRST_BELL..SPARE => Self::Bell(number(FIRST_BELL)),
            FIRST_THREAD..220 => Self::Thread(number(FIRST_THREAD)),
            MORE_THREADS..300 => Self::Thread(number(MORE_THREADS) + 120),
            MORE_REPLIES..=LAST => Self::Reply(number(MORE_REPLIES) + 16),
            _ => return None,
        })
    }
}

/// What exists when a test starts. All Threads apart from the first program are Stopped, have
/// what they need, and use no share.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    /// The priorities of the Threads 1, 2 and so on.
    pub threads: Vec<u64>,
    pub endpoints: usize,
    pub replies: usize,
    /// How many Notifications there are. The interrupt is connected with number 0.
    pub bells: usize,
    /// These Threads send their faults to these Endpoints.
    pub handlers: Vec<(usize, usize)>,
}

/// Why the kernel is entered.
#[derive(Clone, Debug)]
pub enum Cause {
    /// The current Thread makes the call in these registers.
    Call(Box<Registers>),
    /// The current Thread causes a fault with these four words.
    Fault([u64; 4]),
    /// The interrupt that is connected with Notification 0.
    Interrupt,
    /// The timer.
    Timer,
    /// The timer, and the kernel empties all dying objects.
    Sweep,
}

/// What can be seen after an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// The Thread that runs.
    pub current: Option<usize>,
    /// Its registers.
    pub registers: Option<Box<Registers>>,
    /// When the kernel must look again at the latest.
    pub deadline: Option<u64>,
}

/// Something that behaves like the kernel: the core, or a model that stands in for it.
pub trait Kernel {
    /// The kernel is entered at this time. A long call may take this many steps.
    fn enter(&mut self, now: u64, cause: &Cause, steps: u32) -> Seen;

    /// Returns what can be seen at the start.
    fn look(&self) -> Seen;
}

/// Random numbers that are the same in each run with the same seed.
#[derive(Clone, Debug, PartialEq, Eq)]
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

    /// Returns an index below `end`.
    pub fn index(&mut self, end: usize) -> usize {
        usize::try_from(self.below(u64::try_from(end).unwrap())).unwrap()
    }

    /// Returns one of these.
    pub fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.index(all.len())]
    }

    /// Returns true once in `times`.
    pub fn once_in(&mut self, times: u64) -> bool {
        self.below(times) == 0
    }
}
