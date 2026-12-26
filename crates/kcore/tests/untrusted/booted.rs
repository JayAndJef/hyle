//! The core, booted as a computer with a first program, which has furnished the scene. The
//! stand-in and the core share it, so nothing here is about marks. The tests reach it as
//! programs and the `kernel` crate do.

use std::num::NonZeroU32;

use abi::SlotName;
use kcore::addr::{PhysAddr, SizeBits};
use kcore::calls::handle;
use kcore::cap::Cap;
use kcore::device::{Interrupt, Source};
use kcore::invariants::check_all;
use kcore::machine::Machine;
use kcore::ops::{BootObject, Budget, Core, Progress};
use kcore::slot::SlotAddr;
use kcore::thread::Priority;

use crate::machine::{BootSpace, X86, fill_boot_tables};
use crate::mem::Ram;
use crate::numbers::*;
use crate::os::Ask;

const RAM: u64 = 0x4a_0000;
const FIRST_START: u64 = RAM + 0x800;
const TABLE_START: u64 = RAM + 0x8000;
const CONNECTIONS: u64 = RAM + 0x1_4000;
/// 64 KiB for the queues of those who use a share.
const QUEUES: u64 = RAM + 0x2_0000;
/// 64 KiB for all objects.
const POOL_START: u64 = RAM + 0x3_0000;
const POOL_BITS: u8 = 16;
const SPACE_START: BootSpace = BootSpace {
    slot: SPACE,
    tables: [RAM + 0x2000, RAM + 0x4000, RAM + 0x6000, RAM + 0x1_0000],
    pages: &[(0x1000, RAM + 0x1_2000, 2)],
};

/// The interrupt that is connected with [`BELL`]. That of [`OTHER_BELL`] is the next one. Both
/// are messages.
const INTERRUPT: u64 = 130;

/// The core with its first program.
pub struct Booted {
    pub core: Core,
    /// Whether to check all invariants.
    is_checked: bool,
    /// How often somebody was chosen.
    choices: u32,
    /// Slot 1 of the table.
    table: SlotAddr,
    /// The kernel looks here, so it is declared after `core`, and dropped after it.
    pub ram: Ram,
}

impl Booted {
    pub fn new(scene: &Scene, machine: Machine, is_checked: bool) -> Self {
        let blocks = usize::try_from((POOL_START - RAM + (1 << POOL_BITS)) >> 12).unwrap();
        let (ram, window) = Ram::new(blocks, RAM);
        fill_boot_tables(&ram, &X86.tables, &SPACE_START);
        let mut core = Core::new(window, PhysAddr::new(RAM), machine);
        let size = |bits| SizeBits::new(bits).unwrap();
        let table = core.boot_table(PhysAddr::new(TABLE_START), size(15));
        let slot = |core: &Core, index| core.slot(table, index).unwrap();
        let first = slot(&core, FIRST);
        core.boot_object(first, BootObject::Thread, PhysAddr::new(FIRST_START));
        let space = slot(&core, SPACE);
        let top = PhysAddr::new(SPACE_START.tables[0]);
        core.boot_object(space, BootObject::AddressSpace, top);
        let pool = slot(&core, POOL);
        core.boot_untyped(pool, PhysAddr::new(POOL_START), size(POOL_BITS), false);
        let sources = std::array::from_fn(|number| match number {
            128..176 => Source::Message,
            176 => Source::Timer,
            _ => Source::Missing,
        });
        core.boot_interrupts(PhysAddr::new(CONNECTIONS), sources);
        let ranges = [INTERRUPTS, PORTS, SHARES, DEVICES].map(|index| slot(&core, index));
        let [interrupts, ports, shares, devices] = ranges;
        core.boot_ranges(interrupts, ports, devices);
        core.boot_shares(shares, PhysAddr::new(QUEUES));
        core.attach(first, 1, table).unwrap();
        core.attach(first, 2, space).unwrap();
        core.boot_start(first, Priority::HIGHEST).unwrap();
        assert_eq!(core.schedule(), Some(PhysAddr::new(FIRST_START)));
        let _ = core.take_flush();
        let mut booted = Self {
            core,
            is_checked,
            choices: 0,
            table,
            ram,
        };
        booted.furnish(scene);
        booted
    }

    /// The first program makes the objects of the scene, before any time passes.
    fn furnish(&mut self, scene: &Scene) {
        // The places first, because each needs a multiple of 4 KiB.
        for (place, priority) in (1..PLACES).zip(&scene.priorities) {
            self.does(RETYPE, &[POOL, UNTYPED, 12, 1, untyped(place)]);
            self.does(RETYPE, &[untyped(place), THREAD, 0, 1, thread(place)]);
            self.does(ATTACH, &[thread(place), 1, TABLE]);
            self.does(ATTACH, &[thread(place), 2, SPACE]);
            self.does(SET_PRIORITY, &[thread(place), *priority]);
        }
        for endpoint in [DOOR, FAULTS] {
            self.does(RETYPE, &[POOL, ENDPOINT, 0, 1, endpoint]);
        }
        for bell in [BELL, OTHER_BELL] {
            self.does(RETYPE, &[POOL, NOTIFICATION, 0, 1, bell]);
        }
        for place in 0..PLACES {
            self.does(RETYPE, &[POOL, REPLY_OBJECT, 0, 1, reply_of(place)]);
        }
        if scene.has_handler {
            for place in 1..=scene.priorities.len() {
                self.does(ATTACH, &[thread(place), 3, FAULTS]);
            }
        }
        for bell in [BELL, OTHER_BELL] {
            self.does(BIND, &[INTERRUPTS, INTERRUPT + bell - BELL, bell]);
        }
        // The registers of a first program that has made no call yet.
        self.core.save_registers(&FORMAT.initial);
    }

    /// The first program makes a call that succeeds.
    fn does(&mut self, number: u64, arguments: &[u64]) {
        let ask = Ask::new(number, arguments);
        let cause = Cause::Call(Box::new(ask.0));
        let is_done = (0..1000).any(|_| match self.enter(0, &cause, PLENTY) {
            Some(Answer::Again) => false,
            answer => {
                assert_eq!(answer, Some(Answer::Result(0)), "{number} {arguments:x?}");
                true
            }
        });
        assert!(is_done, "the call {number} never ends");
    }

    /// What the kernel does at an entry, up to the choice of who runs next.
    pub fn enter(&mut self, now: u64, cause: &Cause, steps: u32) -> Option<Answer> {
        if let Cause::Call(registers) = cause {
            self.core.save_registers(registers);
        }
        self.core.advance(now);
        match cause {
            Cause::Call(_) => {
                let mut budget = Budget::new(NonZeroU32::new(steps).unwrap());
                let _ = handle(&mut self.core, &mut budget);
                let _ = self.core.take_flush();
                return Some(self.answer());
            }
            Cause::Fault => {
                self.core.fault([14, 0x5000, 4, 0x1000]);
            }
            Cause::Interrupt(bell) => {
                let number = INTERRUPT + bell - BELL;
                let _ = self.core.interrupt(Interrupt::new(number).unwrap());
            }
            Cause::Timer => {}
        }
        None
    }

    /// Returns what became of the call that the core has handled last.
    pub fn answer(&self) -> Answer {
        match self.core.registers() {
            None => Answer::Gone,
            Some(after) if after[FORMAT.instruction] == RETURN => {
                Answer::Result(after[FORMAT.number])
            }
            Some(_) => Answer::Again,
        }
    }

    /// Chooses who runs next, as the kernel does: if nobody can, it empties dying objects,
    /// because that can wake somebody. Then it looks again.
    pub fn choose(&mut self) -> Option<u64> {
        for _ in 0..100_000 {
            if let Some(thread) = self.core.schedule() {
                self.check();
                return Some(thread.raw());
            }
            let mut budget = Budget::new(NonZeroU32::new(1).unwrap());
            let is_clean = self.core.sweep(&mut budget) == Progress::Done;
            let _ = self.core.take_flush();
            if is_clean && self.core.schedule().is_none() {
                self.check();
                return None;
            }
        }
        panic!("the dying objects never end");
    }

    /// Checks all invariants, at first after every entry, and in a long sequence after every
    /// eighth one, because this takes far more time than everything else. Miri is too slow for it.
    fn check(&mut self) {
        self.choices += 1;
        let is_its_turn = self.choices < 40 || self.choices.is_multiple_of(8);
        if self.is_checked && is_its_turn && !cfg!(miri) {
            assert_eq!(check_all(&self.core), Ok(()));
        }
    }

    /// Returns what can be seen now, with what is said about the Thread that runs.
    pub fn look(&self, answer: Option<Answer>, next: Option<Next>) -> Seen {
        let current = self.core.current().map(PhysAddr::raw);
        Seen {
            answer,
            current: current.map(|thread| (thread, next.expect("a Thread runs"))),
            registers: self.core.registers().map(Box::new),
            deadline: self.core.deadline(),
        }
    }

    /// Returns the Thread that a slot of the shared table names, whoever runs.
    pub fn thread_in(&self, slot: u64) -> Option<u64> {
        match self.core.cap(self.core.slot(self.table, slot).unwrap()) {
            Cap::Thread { object, .. } => Some(object.raw()),
            _ => None,
        }
    }

    /// Returns the Thread that the current one calls by this name, or the error of finding it.
    pub fn named(&self, name: u64) -> Result<u64, u64> {
        let slot = self.core.find(SlotName::from_raw(name));
        match self.core.cap(slot.map_err(|error| error.number())?) {
            Cap::Thread { object, .. } => Ok(object.raw()),
            Cap::Empty => Err(EMPTY_SLOT),
            _ => Err(WRONG_KIND),
        }
    }

    /// Fills a Page.
    pub fn fill(&mut self, page: u64, value: u64) {
        for word in 0..512 {
            self.ram.write(page + 8 * word, value);
        }
    }
}
