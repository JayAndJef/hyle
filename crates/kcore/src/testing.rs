//! What the unit tests of several modules share.

use core::num::NonZeroU32;

use abi::Error;

use crate::addr::{PhysAddr, ProgramAddr, SizeBits};
use crate::cap::{ObjectType, Rights, ThreadSize};
use crate::device::{Interrupt, Source};
use crate::iommu::{IommuFormat, Kind, MAX_PIECES, MAX_REFUSED, Places};
use crate::machine::{DeviceFormat, Machine, REGISTERS, RegisterFormat, TableFormat, VectorFormat};
use crate::mem::Window;
use crate::mem::testing::with_window;
use crate::ops::{BootObject, Budget, Core, Count, Progress};
use crate::slot::SlotAddr;
use crate::thread::Priority;

/// A processor with the table format of x86-64 and an order of registers that no
/// real kernel would choose, so that no position is right by accident.
pub(crate) const MACHINE: Machine = Machine {
    tables: TableFormat {
        table: 0b111,
        pages: [
            (1 << 63) | 0b101,
            (1 << 63) | 0b111,
            0b101,
            // Bit 9 is free for the kernel. It keeps this one apart from `table`.
            (1 << 9) | 0b111,
        ],
        device: 0b1_1000,
        combine: 0b0_1000,
        set_by_processor: 0b110_0000,
        kernel: [
            (256, 0x7000_0003),
            (511, 0x7000_2003),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
        ],
    },
    // Like the processor's format, but different in every kind of entry.
    device_tables: DeviceFormat {
        tables: [0x203, 0x403, 0x603],
        page: 1 << 60 | 0b1,
        read: 1 << 61,
        write: 1 << 62,
    },
    iommu: None,
    registers: RegisterFormat {
        initial: {
            let mut initial = [0; REGISTERS];
            initial[20] = 0x202;
            initial[21] = 0x2b;
            initial
        },
        instruction: 17,
        stack: 3,
        number: 9,
        arguments: [5, 1, 8, 2, 23],
        // The first two and three words share registers with arguments, as on
        // x86-64.
        badge: 5,
        label: 1,
        words: [8, 2, 23, 0],
        capability: 11,
        target: 14,
        reply: 6,
        arrived: 19,
        call_length: 2,
    },
    // Neither size is one of a real processor.
    vectors: VectorFormat {
        small: 520,
        large: 1048,
        initial: [(5, 0x1f80), (64, 0x037f << 32)],
    },
    ticks_per_second: 100_000,
    turn: 1000,
    message_address: 0xfee0_3000,
    first_vector: 64,
    can_protect: true,
};

/// What the core knows about the IOMMUs in [`with_iommu`].
pub(crate) const IOMMU: IommuFormat = IommuFormat {
    table: PhysAddr::new(START + 0x3_c000),
    refused: {
        let mut refused = [None; MAX_REFUSED];
        refused[0] = Some(REFUSED);
        refused
    },
    ram: [None; MAX_PIECES],
    kind: Kind::Amd,
};

/// The same for IOMMUs of Intel that read their tables past the processor's caches. Nobody
/// can connect the devices at the places 0x100 to 0x1ff.
pub(crate) const INTEL: IommuFormat = IommuFormat {
    kind: Kind::Intel {
        reads_past_caches: true,
        unlimited: {
            let mut places = Places::NONE;
            places.add(0x100, 0x1ff);
            places
        },
    },
    ..IOMMU
};

/// The place of the only IOMMU there.
pub(crate) const REFUSED: u16 = 0x10;

/// Where the window of [`with_program`] starts: a multiple of 512 KiB.
pub(crate) const START: u64 = 0x40_0000;

/// The start of the Untyped of 256 KiB that a program made by [`with_program`]
/// holds.
pub(crate) const RAM: u64 = START + 0x4_0000;

/// The most that [`Charge::charge`] lets pass: far more than any turn. After the largest
/// number of 64 bits, no time could pass any more.
const LONG: u64 = 1 << 40;

/// The time as a difference. [`Core`] itself gets the time since boot.
pub(crate) trait Charge {
    /// Lets this much time pass, which the current Thread uses.
    fn charge(&mut self, used: u64);

    /// Returns the time until the deadline, which is the rest of the current Thread's
    /// turn.
    fn time_left(&self) -> Option<u64>;
}

impl Charge for Core {
    fn charge(&mut self, used: u64) {
        self.advance(self.now() + used.min(LONG));
    }

    fn time_left(&self) -> Option<u64> {
        self.deadline().map(|deadline| deadline - self.now())
    }
}

pub(crate) fn steps(steps: u32) -> Budget {
    Budget::new(NonZeroU32::new(steps).unwrap())
}

/// Numbers that look random and are the same in every run.
pub(crate) struct Numbers(pub u64);

impl Numbers {
    /// Returns a number below `end`.
    pub(crate) fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }

    /// Returns one of these.
    pub(crate) fn one_of(&mut self, choices: &[u64]) -> u64 {
        let count = u64::try_from(choices.len()).unwrap();
        choices[usize::try_from(self.below(count)).unwrap()]
    }
}

/// A first program with priority 40: its table of 63 slots, in the slots 1 to 3
/// what `docs/spec/abi.md` says, and in slot 4 an Untyped that is not clear.
pub(crate) struct Program {
    pub core: Core,
    pub table: SlotAddr,
}

/// The tables of the first program, from the AddressSpace down to level 1.
pub(crate) const BOOT_TABLES: [u64; 4] = [
    START + 0x2000,
    START + 0x4000,
    START + 0x6000,
    START + 0x8000,
];

/// The two Pages that boot mapped for the first program, at the addresses 0x1000
/// and 0x2000.
pub(crate) const BOOT_PAGES: [u64; 2] = [START + 0xa000, START + 0xb000];

/// Fills the tables of the first program, as the `kernel` crate does: only the
/// entries, in clear RAM.
fn build_boot_tables(mem: &mut Window) {
    let [top, three, two, one] = BOOT_TABLES;
    let format = MACHINE.tables;
    mem.clear(PhysAddr::new(top), 0x8000);
    // The back link of an entry for the kernel. `boot_object` has to clear it.
    mem.write_word(PhysAddr::new(top + 4096 + 8 * 300), 0x40);
    for (table, below) in [(top, three), (three, two), (two, one)] {
        let value = format.table_entry(PhysAddr::new(below));
        mem.write_entry(PhysAddr::new(table), value);
    }
    for (index, page) in (1..).zip(BOOT_PAGES) {
        let value = format.page_entry(PhysAddr::new(page), Rights::ALL, false);
        mem.write_entry(PhysAddr::new(one + 8 * index), value);
    }
}

/// Where [`Program::add_devices`] puts the kernel's table for connections.
pub(crate) const CONNECTIONS: u64 = START + 0xc000;

/// The slots with the ranges that [`Program::add_devices`] makes.
pub(crate) const INTERRUPTS: u64 = 60;
pub(crate) const PORTS: u64 = 61;
pub(crate) const DEVICES: u64 = 62;

/// Where [`Program::add_shares`] puts the RAM for the queues.
pub(crate) const QUEUES: u64 = START + 0x1_0000;

/// The slot with the capability that [`Program::add_shares`] makes.
pub(crate) const SHARES: u64 = 59;

/// A computer with 24 lines, as QEMU has them: number 0 arrives on line 2, so there
/// is no number 2.
pub(crate) fn sources() -> [Source; Interrupt::COUNT] {
    let mut sources = [Source::Missing; Interrupt::COUNT];
    sources[..16].fill(Source::Changes);
    sources[2] = Source::Missing;
    sources[16..24].fill(Source::StaysActive);
    sources[128..].fill(Source::Message);
    sources[176] = Source::Timer;
    sources
}

/// Runs `test` with a first program that is the current Thread. Boot mapped two
/// Pages for it, so there is a PageTable of every level for the first 2 MiB.
pub(crate) fn with_program(test: impl FnOnce(Program)) {
    with_program_on(MACHINE, test);
}

/// The same on a computer where the kernel uses the IOMMUs.
pub(crate) fn with_iommu(test: impl FnOnce(Program)) {
    let iommu = Some(IOMMU);
    with_program_on(Machine { iommu, ..MACHINE }, test);
}

/// The same on this machine.
pub(crate) fn with_program_on(machine: Machine, test: impl FnOnce(Program)) {
    with_window(START, 128, |mut mem| {
        build_boot_tables(&mut mem);
        let space = PhysAddr::new(BOOT_TABLES[0]);
        let mut core = Core::new(mem, PhysAddr::new(START), machine);
        let size = SizeBits::new(12).unwrap();
        let table = core.boot_table(PhysAddr::new(START + 0x1000), size);
        let mut program = Program { core, table };
        let [thread, space_slot, untyped] = [2, 3, 4].map(|index| program.slot(index));
        let core = &mut program.core;
        core.boot_object(thread, BootObject::Thread, PhysAddr::new(START + 0x800));
        core.boot_object(space_slot, BootObject::AddressSpace, space);
        core.attach(thread, 1, table).unwrap();
        core.attach(thread, 2, space_slot).unwrap();
        let entry = ProgramAddr::new(0x1000).unwrap();
        core.set_registers(thread, entry, 0x2000, 7).unwrap();
        let size = SizeBits::new(18).unwrap();
        core.boot_untyped(untyped, PhysAddr::new(RAM), size, false);
        core.boot_start(thread, Priority::new(40).unwrap()).unwrap();
        assert_eq!(core.schedule(), Some(PhysAddr::new(START + 0x800)));
        test(program);
    });
}

impl Program {
    /// Returns slot `index` of the program's table.
    pub(crate) fn slot(&self, index: u64) -> SlotAddr {
        self.core.slot(self.table, index).unwrap()
    }

    /// Makes `count` objects from slot 4 and puts them into the slots from
    /// `first` on. Removes old translations between two runs.
    pub(crate) fn retype(&mut self, kind: ObjectType, count: u64, first: u64) {
        assert_eq!(self.try_retype(kind, count, first), Ok(()));
    }

    /// Like [`Program::retype`], but returns the error.
    pub(crate) fn try_retype(
        &mut self,
        kind: ObjectType,
        count: u64,
        first: u64,
    ) -> Result<(), Error> {
        loop {
            let count = Count::new(count)?;
            let target = self.core.slots(self.table, first, count)?;
            let run = self
                .core
                .retype(self.slot(4), kind, target, &mut steps(100))?;
            if run == Progress::Done {
                return Ok(());
            }
            // As the kernel does between two runs.
            let _ = self.core.take_flush();
            let _ = self.core.take_iommu_work();
        }
    }

    /// Makes the kernel's table for connections, and puts the capabilities for all
    /// interrupts, ports and places into the slots [`INTERRUPTS`], [`PORTS`] and [`DEVICES`].
    pub(crate) fn add_devices(&mut self) {
        let table = PhysAddr::new(CONNECTIONS);
        self.core.boot_interrupts(table, sources());
        let [interrupts, ports, devices] =
            [INTERRUPTS, PORTS, DEVICES].map(|index| self.slot(index));
        self.core.boot_ranges(interrupts, ports, devices);
    }

    /// Puts the capability for all shares into the slot [`SHARES`].
    pub(crate) fn add_shares(&mut self) {
        let slot = self.slot(SHARES);
        self.core.boot_shares(slot, PhysAddr::new(QUEUES));
    }

    /// Makes three PageTables in the slots from `first` on, and maps them on the
    /// way to `address`, where none may be yet.
    pub(crate) fn map_three_tables(&mut self, address: u64, first: u64) {
        self.map_three_tables_in(3, address, first);
    }

    /// The same for the AddressSpace or DeviceSpace in the slot `space`.
    pub(crate) fn map_three_tables_in(&mut self, space: u64, address: u64, first: u64) {
        self.retype(ObjectType::PageTable, 3, first);
        let address = ProgramAddr::new(address).unwrap();
        for index in first..first + 3 {
            let (table, space) = (self.slot(index), self.slot(space));
            self.core.map_table(table, space, address).unwrap();
        }
    }

    /// Maps the Page in the slot `page` at `address` for the first program.
    pub(crate) fn map_page(
        &mut self,
        page: SlotAddr,
        address: u64,
        access: Rights,
    ) -> Result<(), Error> {
        let space = self.slot(3);
        let address = ProgramAddr::new(address)?;
        self.core.map_page(page, space, address, access, false)
    }

    /// Makes a Thread in slot `index` that can be started, with this priority.
    /// Returns where it is.
    pub(crate) fn make_thread(&mut self, index: u64, priority: u64) -> PhysAddr {
        self.make_thread_of(ThreadSize::Small, index, priority)
    }

    /// Makes one of 4,096 bytes in the same way.
    pub(crate) fn make_large_thread(&mut self, index: u64, priority: u64) -> PhysAddr {
        self.make_thread_of(ThreadSize::Large, index, priority)
    }

    fn make_thread_of(&mut self, size: ThreadSize, index: u64, priority: u64) -> PhysAddr {
        self.retype(ObjectType::Thread(size), 1, index);
        let thread = self.slot(index);
        let space = self.slot(3);
        let priority = Priority::new(priority).unwrap();
        self.core.attach(thread, 1, self.table).unwrap();
        self.core.attach(thread, 2, space).unwrap();
        self.core.set_priority(thread, priority).unwrap();
        self.object(index)
    }

    /// Returns where the object of the capability in slot `index` starts.
    pub(crate) fn object(&self, index: u64) -> PhysAddr {
        self.core.cap(self.slot(index)).object().unwrap().0
    }

    /// Checks the invariants, except under Miri, which takes seconds for it. There
    /// the tests of `invariants` run the same code.
    pub(crate) fn check_rules(&self) {
        if !cfg!(miri) {
            assert_eq!(self.broken_rule(), None);
        }
    }

    /// Returns the rule that does not hold, if there is one.
    pub(crate) fn broken_rule(&self) -> Option<u8> {
        crate::invariants::check_all(&self.core)
            .err()
            .map(|violation| violation.rule)
    }
}
