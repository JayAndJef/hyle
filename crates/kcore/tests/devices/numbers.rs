//! The numbers of `docs/spec/abi.md` and `device-spaces.md` that these tests use, and the
//! interface between the tests and what they test. All numbers are written down here from the
//! pages, and not taken from the code.

use std::collections::BTreeSet;

use crate::machine::X86;
use crate::unit::Iommu;

// Calls.

pub const RETYPE: u64 = 1;
pub const COPY: u64 = 2;
pub const MOVE: u64 = 3;
pub const DELETE: u64 = 4;
pub const REVOKE: u64 = 5;
pub const MAP_PAGE: u64 = 6;
pub const MAP_TABLE: u64 = 7;
pub const UNMAP: u64 = 8;
pub const NARROW: u64 = 22;
pub const MESSAGE_OF: u64 = 25;
pub const CONNECT_DEVICE: u64 = 32;

// Errors.

pub const INVALID_SLOT: u64 = 2;
pub const EMPTY_SLOT: u64 = 3;
pub const SLOT_IN_USE: u64 = 4;
pub const WRONG_KIND: u64 = 5;
pub const INVALID_TYPE: u64 = 6;
pub const INVALID_SIZE: u64 = 7;
pub const INVALID_COUNT: u64 = 8;
pub const NOT_ENOUGH_RAM: u64 = 9;
pub const DEVICE_MEMORY: u64 = 10;
pub const CANNOT_COPY: u64 = 11;
pub const INVALID_BADGE: u64 = 12;
pub const INVALID_ADDRESS: u64 = 13;
pub const INVALID_ACCESS: u64 = 14;
pub const ALREADY_MAPPED: u64 = 15;
pub const ADDRESS_IN_USE: u64 = 16;
pub const NO_PAGE_TABLE: u64 = 17;
pub const TABLE_NOT_EMPTY: u64 = 18;
pub const OUT_OF_RANGE: u64 = 27;
pub const INVALID_INTERRUPT: u64 = 28;
pub const NO_IOMMU: u64 = 31;
pub const NOT_CONNECTED: u64 = 32;
pub const INVALID_DEVICE: u64 = 33;
pub const TOO_MANY_DEVICES: u64 = 34;

// Types for `retype`.

pub const UNTYPED: u64 = 0;
pub const CAP_TABLE: u64 = 1;
pub const ENDPOINT: u64 = 3;
pub const PAGE_TABLE: u64 = 6;
pub const PAGE: u64 = 7;
pub const ADDRESS_SPACE: u64 = 8;
pub const DEVICE_SPACE: u64 = 9;

// Bits of `access` and `rights`.

pub const READ: u64 = 1;
pub const WRITE: u64 = 2;
pub const EXTRA: u64 = 4;
pub const COMBINE: u64 = 8;

// The slots of the first program.

pub const TABLE: u64 = 1;
pub const FIRST_THREAD: u64 = 2;
pub const SPACE: u64 = 3;
pub const INTERRUPTS: u64 = 4;
pub const PORTS: u64 = 5;
pub const SHARES: u64 = 6;
pub const DEVICES: u64 = 7;
/// The Untyped from which everything is made.
pub const POOL: u64 = 8;
/// An Untyped of device memory with 4 Pages.
pub const DEVICE_POOL: u64 = 9;
/// The last slot of the table.
pub const LAST: u64 = 511;

/// Where [`POOL`] starts, and its size as a power of two: 1 MiB.
pub const POOL_START: u64 = 0x50_0000;
pub const POOL_BITS: u64 = 20;
/// The same for [`DEVICE_POOL`].
pub const DEVICE_START: u64 = 0xc000_0000;
pub const DEVICE_BITS: u64 = 14;
/// Where the CapTable of the first program is.
pub const TABLE_START: u64 = 0x4a_8000;

// Limits.

/// "At most 64 devices can be connected."
pub const MOST_DEVICES: u64 = 64;
/// "65,536, which is one group of buses."
pub const PLACES: u64 = 65_536;
/// The first number of a message, and the first one after them. Together 48.
pub const FIRST_MESSAGE: u64 = 128;
pub const AFTER_MESSAGES: u64 = 176;
/// "From `0x80_0000_0000` (512 GiB) on."
pub const DEVICE_END: u64 = 0x80_0000_0000;
/// "`0xfee0_0000` to `0xfeef_ffff`, where a write is an interrupt."
pub const MESSAGE_START: u64 = 0xfee0_0000;
pub const MESSAGE_LAST: u64 = 0xfeef_ffff;
/// The end of the addresses that `map_page` takes for any space.
pub const PROGRAM_END: u64 = 0x7fff_ffff_f000;

/// Reports whether a DeviceSpace refuses this address.
pub const fn is_refused(address: u64) -> bool {
    address >= DEVICE_END || (MESSAGE_START <= address && address <= MESSAGE_LAST)
}

/// The vector with which this number arrives at the processor. The machine decides that.
pub const fn vector_of(number: u64) -> u64 {
    X86.first_vector + number
}

/// The number of the interrupt controller of the processor. In the address of a message, it is
/// in the bits 12 to 19.
pub const PROCESSOR: u64 = X86.message_address >> 12 & 0xff;

/// One write to the tables of an IOMMU, or one command, in the order in which `kernel` does
/// them. After a command that waits, the kernel has seen its answer.
///
/// The first four have the same parts as `Step` of `kcore`, so that the stand-in does not need
/// that one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// 4 bytes in the table for the messages of a connection.
    Message {
        connection: u8,
        index: u8,
        value: u32,
    },
    /// The first 16 bytes of the entry of a device, in one write.
    Memory {
        place: u16,
        words: [u64; 2],
    },
    /// The next 8 bytes, in one write.
    Interrupts {
        place: u16,
        word: u64,
    },
    Command([u64; 2]),

    // For IOMMUs of Intel, whose tables all lie in RAM. The processor writes to its caches
    // first. See `intel`.
    /// 8 bytes in a table, in one write.
    Write {
        at: u64,
        word: u64,
    },
    /// 16 bytes in a table, in one write that nobody can see half done.
    WritePair {
        at: u64,
        words: [u64; 2],
    },
    /// 4 KiB of zeros, for a new table.
    Clear {
        at: u64,
    },
    /// A program has filled these 4 KiB with what suits it.
    Dirty {
        at: u64,
    },
    /// The lines of 64 bytes from this address on leave the caches of the processor.
    Flush {
        at: u64,
        lines: u64,
    },
    /// So many words of 8 bytes, somewhere in the RAM of the pool, but in no table that exists
    /// before or after the call. They matter when a table lies there later.
    Elsewhere {
        at: u64,
        count: u64,
        word: u64,
    },
    /// The same as `Flush`, there.
    FlushElsewhere {
        at: u64,
        lines: u64,
    },
    /// A command for the IOMMU with this number.
    Order {
        unit: usize,
        words: [u64; 2],
    },
}

/// What a finished call returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    /// 0 for success.
    pub error: u64,
    /// The address and the value of `message_of`. Rubbish after other calls.
    pub message: (u64, u64),
}

/// An area that the firmware asks for: a place, the first address, and how many Pages.
pub type Area = (u16, u64, u64);

/// An IOMMU of Intel. The names in brackets are those of the manual (section 11.4).
#[derive(Clone, Debug)]
pub struct Unit {
    /// The devices whose accesses it sees. `None` for all that no other one names.
    pub scope: Option<Vec<u16>>,
    /// Whether it reads its tables through the caches of the processor (`ECAP.C`).
    pub is_coherent: bool,
    /// Whether it can force the accesses of devices through them (`ECAP.SC`).
    pub controls_snoop: bool,
    /// Whether it remembers entries that are missing (`CAP.CM`).
    pub remembers_missing: bool,
    /// How many bits the address of a device can have (`CAP.MGAW`).
    pub width: u32,
}

/// A line that an interrupt controller reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    /// The place from which the controller sends its interrupts.
    pub place: u16,
    pub number: u64,
    /// Whether the line stays active until the device is served.
    pub stays_active: bool,
}

/// The computer on which a test runs.
#[derive(Clone, Debug)]
pub struct Scene {
    pub has_iommu: bool,
    /// The places of IOMMUs and interrupt controllers.
    pub refused: Vec<u16>,
    pub areas: Vec<Area>,
    /// The IOMMUs, if they are from Intel. Those of AMD differ in nothing that matters here.
    pub units: Vec<Unit>,
    /// The lines that the kernel sends through the tables of Intel.
    pub lines: Vec<Line>,
}

impl Scene {
    /// Returns the different areas. Devices with the same one share a set of tables.
    pub fn area_sets(&self) -> Vec<(u64, u64)> {
        let mut sets: Vec<_> = { self.areas.iter() }
            .map(|(_, start, count)| (*start, *count))
            .collect();
        sets.sort_unstable();
        sets.dedup();
        sets
    }

    /// Returns the number of the set that a device uses.
    pub fn area_set(&self, (_, start, count): Area) -> u8 {
        let mut sets = self.area_sets().into_iter();
        let index = sets.position(|set| set == (start, count)).unwrap();
        u8::try_from(index).unwrap()
    }
    pub const IOMMU: u16 = 0x0002;
    pub const CONTROLLER: u16 = 0x00a0;

    pub fn with_iommu() -> Self {
        Self {
            has_iommu: true,
            refused: vec![Self::IOMMU, Self::CONTROLLER],
            areas: Vec::new(),
            units: Vec::new(),
            lines: Vec::new(),
        }
    }

    pub fn is_intel(&self) -> bool {
        !self.units.is_empty()
    }

    /// Returns the number of the IOMMU that sees this device, if they are from Intel.
    pub fn unit_of(&self, place: u16) -> Option<usize> {
        let names = |unit: &Unit| { unit.scope.iter() }.any(|scope| scope.contains(&place));
        let named = self.units.iter().position(names);
        named.or_else(|| self.units.iter().position(|unit| unit.scope.is_none()))
    }

    /// Reports whether nobody can connect this place. "It refuses only the places of the IOMMUs
    /// and of the interrupt controllers, those behind an IOMMU that cannot protect the caches,
    /// and with Intel's IOMMUs those that none covers."
    pub fn is_refused(&self, place: u16) -> bool {
        let is_unlimited = match self.unit_of(place) {
            Some(unit) => !self.units[unit].controls_snoop,
            None => self.is_intel(),
        };
        self.refused.contains(&place) || is_unlimited
    }

    pub fn without_iommu() -> Self {
        Self {
            has_iommu: false,
            ..Self::with_iommu()
        }
    }
}

/// What the tests need from a kernel, whether it is the core or a stand-in.
pub trait Kernel {
    /// The first program makes a call, which may take this many steps. Returns `None` if it
    /// has to make the same call again.
    fn call(&mut self, number: u64, arguments: &[u64], steps: u32) -> Option<Answer>;

    /// Takes one step of emptying dying objects. Returns whether none is left.
    fn sweep(&mut self) -> bool;

    /// Returns what the IOMMUs must be told now, before anything else happens.
    fn round(&mut self) -> Vec<Step>;

    /// Reads 8 bytes of RAM as an IOMMU does. `None` if there is no RAM.
    fn word(&self, at: u64) -> Option<u64>;

    /// Says where the tables are, before each [`Self::round`].
    fn watch(&mut self, _tables: BTreeSet<u64>) {}

    /// A program fills its new Page with dirt.
    fn fill(&mut self, _at: u64) {}

    /// Makes the IOMMUs as boot leaves them behind.
    fn iommu(&self, scene: &Scene) -> Box<dyn Iommu>;

    /// Returns the register of an interrupt controller for this line, if the kernel uses the
    /// new format of Intel there.
    fn line(&self, _number: u64) -> Option<u64> {
        None
    }
}

/// The tables for an IOMMU of AMD that boot makes.
pub trait Tables {
    /// Returns the entry of every device that nobody has connected yet, and that has no area.
    fn blocked_entry(&self) -> [u64; 4];

    /// Returns where the table for the messages of a connection is.
    fn message_table(&self, connection: u8) -> u64;

    /// Returns the entry of a device that reaches only areas of the firmware. Their tables
    /// start at `top`. Each set of areas has a number.
    fn area_device(&self, top: u64, set: u8) -> [u64; 4];

    /// Returns the entry for a Page of an area.
    fn area_page(&self, at: u64) -> u64;

    /// Returns the entry in the tables of an area that leads to a table of this level.
    fn area_table(&self, at: u64, level: u64) -> u64;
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
        let index = self.below(u64::try_from(all.len()).unwrap());
        all[usize::try_from(index).unwrap()]
    }

    /// Returns true once in `times`.
    pub fn once_in(&mut self, times: u64) -> bool {
        self.below(times) == 0
    }
}
