//! The core, booted as a computer with a first program. A test reaches it only as programs and
//! the `kernel` crate do. Besides `real`, `dmar` and `boot` of `intel`, this is the only file here
//! that names something of `kcore::iommu`.

use std::num::NonZeroU32;

use kcore::addr::{PhysAddr, SizeBits};
use kcore::boot::Block;
use kcore::calls::handle;
use kcore::device::Source;
use kcore::invariants::check_all;
use kcore::iommu::amd::{self, Addresses, Round};
use kcore::iommu::{IommuFormat, IommuWork, Kind, MAX_PIECES, MAX_REFUSED};
use kcore::machine::{DeviceFormat, Machine, REGISTERS};
use kcore::mem::events::{self, Event};
use kcore::ops::{BootObject, Budget, Core, Progress};
use kcore::thread::Priority;

use crate::intel::DIRT;
use crate::machine::{BootSpace, X86, fill_boot_tables};
use crate::mem::Ram;
use crate::numbers::*;
use crate::os::boot_amd;
use crate::unit::Iommu;

const RAM: u64 = 0x4a_0000;
const THREAD_START: u64 = RAM + 0x800;
/// 16 KiB for the kernel's connections of interrupts.
const INTERRUPT_TABLE: u64 = RAM + 0x1_4000;
/// 8 KiB for the kernel's list of connections.
const CONNECTIONS: u64 = RAM + 0x1_8000;
/// The top table without any entry, for devices that are blocked.
const EMPTY: u64 = RAM + 0x1_a000;
/// Where the IOMMU writes that it has finished a round.
const COUNTER: u64 = RAM + 0x1_b000;
/// 16 KiB for the tables of messages.
const MESSAGES: u64 = RAM + 0x1_c000;
const QUEUES: u64 = RAM + 0x2_0000;
const SPACE_START: BootSpace = BootSpace {
    slot: SPACE,
    tables: [RAM + 0x2000, RAM + 0x4000, RAM + 0x6000, RAM + 0x1_0000],
    pages: &[(0x1000, RAM + 0x1_2000, 2)],
};

/// An address in the first program, where its call returns to.
const RETURN: u64 = 0x1002;

/// The core with its first program, without the part for one maker of IOMMUs.
pub struct Booted {
    pub core: Core,
    /// The kernel looks here, so it is declared after `core`, and dropped after it.
    pub ram: Ram,
}

impl Booted {
    /// Boots a computer whose IOMMUs read such entries.
    pub fn new(scene: &Scene, device_tables: DeviceFormat, kind: Kind) -> Self {
        let blocks = usize::try_from((POOL_START - RAM + (1 << POOL_BITS)) >> 12).unwrap();
        let (ram, window) = Ram::new(blocks, RAM);
        fill_boot_tables(&ram, &X86.tables, &SPACE_START);
        for word in 0..512 {
            ram.write(EMPTY + 8 * word, 0);
        }
        // Only now can it hold something else than the kernel has written. For Miri, this takes
        // too long, and the dirt that `Ram` starts with is enough.
        if !cfg!(miri) {
            for word in (POOL_START..POOL_START + (1 << POOL_BITS)).step_by(8) {
                ram.write(word, DIRT);
            }
        }
        let iommu = scene.has_iommu.then(|| format(scene, kind));
        let machine = Machine {
            iommu,
            device_tables,
            ..X86
        };
        let mut core = Core::new(window, PhysAddr::new(RAM), machine);
        let size = |bits: u64| SizeBits::new(u8::try_from(bits).unwrap()).unwrap();
        let table = core.boot_table(PhysAddr::new(TABLE_START), size(15));
        let slot = |core: &Core, index| core.slot(table, index).unwrap();
        let thread = slot(&core, FIRST_THREAD);
        core.boot_object(thread, BootObject::Thread, PhysAddr::new(THREAD_START));
        let space = slot(&core, SPACE);
        let top = PhysAddr::new(SPACE_START.tables[0]);
        core.boot_object(space, BootObject::AddressSpace, top);
        for (index, start, bits, is_device) in [
            (POOL, POOL_START, POOL_BITS, false),
            (DEVICE_POOL, DEVICE_START, DEVICE_BITS, true),
        ] {
            let target = slot(&core, index);
            core.boot_untyped(target, PhysAddr::new(start), size(bits), is_device);
        }
        let sources = std::array::from_fn(|number| match number {
            128..176 => Source::Message,
            176 => Source::Timer,
            _ => Source::Missing,
        });
        core.boot_interrupts(PhysAddr::new(INTERRUPT_TABLE), sources);
        let ranges = [INTERRUPTS, PORTS, SHARES, DEVICES].map(|index| slot(&core, index));
        let [interrupts, ports, shares, devices] = ranges;
        core.boot_ranges(interrupts, ports, devices);
        core.boot_shares(shares, PhysAddr::new(QUEUES));
        core.attach(thread, 1, table).unwrap();
        core.attach(thread, 2, space).unwrap();
        core.boot_start(thread, Priority::HIGHEST).unwrap();
        assert_eq!(core.schedule(), Some(PhysAddr::new(THREAD_START)));
        let _ = core.take_flush();
        let _ = events::take();
        Self { core, ram }
    }

    pub fn call(&mut self, number: u64, arguments: &[u64], steps: u32) -> Option<Answer> {
        let format = X86.registers;
        // Registers that the call does not use hold rubbish.
        let mut registers = [0xbad0_0000_0000_0000; REGISTERS];
        for (at, argument) in format.arguments.into_iter().zip(arguments) {
            registers[at] = *argument;
        }
        registers[format.number] = number;
        registers[format.instruction] = RETURN;
        self.core.save_registers(&registers);
        let mut budget = Budget::new(NonZeroU32::new(steps).unwrap());
        let _ = handle(&mut self.core, &mut budget);
        let after = self.core.registers().unwrap();
        (after[format.instruction] == RETURN).then(|| Answer {
            error: after[format.number],
            message: (after[format.badge], after[format.label]),
        })
    }

    pub fn sweep(&mut self) -> bool {
        let mut budget = Budget::new(NonZeroU32::new(1).unwrap());
        self.core.sweep(&mut budget) == Progress::Done
    }

    pub fn word(&self, at: u64) -> Option<u64> {
        let end = POOL_START + (1 << POOL_BITS);
        (RAM..end).contains(&at).then(|| self.ram.read(at))
    }

    /// Returns what the IOMMUs must be told, and what the core has written before that. The
    /// harness calls this after each entry into the kernel, before anything else.
    pub fn work(&mut self) -> (Option<IommuWork>, Vec<Event>) {
        // First of all: "the kernel must do all of it before the next call of any method".
        let work = self.core.take_iommu_work();
        let events = events::take();
        let _ = self.core.take_flush();
        let _ = self.core.schedule();
        if !cfg!(miri) {
            assert_eq!(check_all(&self.core), Ok(()));
        }
        (work, events)
    }
}

/// The code under test.
pub struct Real {
    booted: Booted,
    addresses: Addresses,
}

impl Real {
    pub fn new(scene: &Scene) -> Self {
        let booted = Booted::new(scene, amd::TABLES, Kind::Amd);
        let addresses = Addresses {
            empty: PhysAddr::new(EMPTY),
            messages: PhysAddr::new(MESSAGES),
            counter: PhysAddr::new(COUNTER),
            count: 0,
            areas: u8::try_from(scene.area_sets().len()).unwrap(),
            processor: u8::try_from(PROCESSOR).unwrap(),
            first_vector: u8::try_from(vector_of(FIRST_MESSAGE)).unwrap(),
        };
        Self { booted, addresses }
    }
}

/// What boot tells the core about the IOMMU.
fn format(scene: &Scene, kind: Kind) -> IommuFormat {
    let mut refused = [None; MAX_REFUSED];
    for (entry, place) in refused.iter_mut().zip(&scene.refused) {
        *entry = Some(*place);
    }
    let mut ram = [None; MAX_PIECES];
    ram[0] = Some(Block {
        start: PhysAddr::new(EMPTY),
        len: QUEUES - EMPTY,
    });
    IommuFormat {
        table: PhysAddr::new(CONNECTIONS),
        refused,
        ram,
        kind,
    }
}

/// Returns the entry for the place of an interrupt controller, and the address of the table
/// without entries that it names.
pub fn controller() -> ([u64; 4], u64) {
    (amd::interrupt_controller(PhysAddr::new(EMPTY)), EMPTY)
}

impl Kernel for Real {
    fn call(&mut self, number: u64, arguments: &[u64], steps: u32) -> Option<Answer> {
        self.booted.call(number, arguments, steps)
    }

    fn sweep(&mut self) -> bool {
        self.booted.sweep()
    }

    fn round(&mut self) -> Vec<Step> {
        let (work, events) = self.booted.work();
        assert_eq!(events, [], "these IOMMUs always look into the caches");
        self.addresses.count += 1;
        let steps = work.map_or_else(Vec::new, |work| {
            Round::new(&work, &self.addresses).map(translate).collect()
        });
        let commands = { steps.iter() }.filter(|step| matches!(step, Step::Command(_)));
        assert!(commands.count() <= Round::MAX_COMMANDS);
        if let Some(last) = steps.last() {
            // The kernel looks for this number at this address, or it would wait for ever.
            let wait = [1 << 60 | COUNTER | 1, self.addresses.count];
            assert_eq!(*last, Step::Command(wait));
        }
        steps
    }

    fn word(&self, at: u64) -> Option<u64> {
        self.booted.word(at)
    }

    fn iommu(&self, scene: &Scene) -> Box<dyn Iommu> {
        boot_amd(self, scene)
    }
}

impl Tables for Real {
    fn blocked_entry(&self) -> [u64; 4] {
        amd::blocked_device(self.addresses.empty)
    }

    fn message_table(&self, connection: u8) -> u64 {
        MESSAGES + amd::MESSAGE_TABLE_SIZE * u64::from(connection)
    }

    fn area_device(&self, top: u64, set: u8) -> [u64; 4] {
        amd::device_with_areas(PhysAddr::new(top), set)
    }

    fn area_page(&self, at: u64) -> u64 {
        at | amd::TABLES.page | amd::TABLES.read | amd::TABLES.write
    }

    fn area_table(&self, at: u64, level: u64) -> u64 {
        at | amd::TABLES.tables[usize::try_from(level - 1).unwrap()]
    }
}

fn translate(step: amd::Step) -> Step {
    match step {
        amd::Step::Message {
            connection,
            index,
            value,
        } => Step::Message {
            connection,
            index,
            value,
        },
        amd::Step::Memory { place, words } => Step::Memory { place, words },
        amd::Step::Interrupts { place, word } => Step::Interrupts { place, word },
        amd::Step::Command(words) => Step::Command(words),
    }
}
