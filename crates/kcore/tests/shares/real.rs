//! The core, booted and furnished as a scene says. A test reaches it only as programs and the
//! `kernel` crate do: by calls in the registers of the current Thread, by the time, and by
//! asking who runs.

use std::num::NonZeroU32;

use kcore::addr::{PhysAddr, SizeBits};
use kcore::calls::handle;
use kcore::cap::Cap;
use kcore::device::{Interrupt, Source};
use kcore::invariants::check_all;
use kcore::ops::{BootObject, Budget, Core, Progress};
use kcore::slot::SlotAddr;
use kcore::thread::Priority;

use crate::machine::{BootSpace, X86, fill_boot_tables};
use crate::mem::Ram;
use crate::model::RETURN;
use crate::numbers::*;
use crate::os::{Ask, PLENTY};

const RAM: u64 = 0x4a_0000;
const FIRST_START: u64 = RAM + 0x800;
const TABLE_START: u64 = RAM + 0x8000;
const CONNECTIONS: u64 = RAM + 0x1_4000;
/// 64 KiB for the queues of those who use a share, at a multiple of 64 KiB.
const QUEUES: u64 = RAM + 0x2_0000;
const SPACE_START: BootSpace = BootSpace {
    slot: SPACE,
    tables: [RAM + 0x2000, RAM + 0x4000, RAM + 0x6000, RAM + 0x1_0000],
    pages: &[(0x1000, RAM + 0x1_2000, 2)],
};

/// The interrupt that is connected with Notification 0. It is a message.
const INTERRUPT: u64 = 130;

/// The code under test.
pub struct Real {
    core: Core,
    /// Slot 1 of the table.
    table: SlotAddr,
    /// The address of each Thread, by its number.
    threads: Vec<PhysAddr>,
    /// How often the kernel was entered.
    entries: usize,
    /// The kernel looks here, so it is declared after `core`, and dropped after it.
    _ram: Ram,
}

impl Real {
    pub fn new(scene: &Scene) -> Self {
        // Most scenes fit into 32 KiB, and `check_all` is faster with less RAM.
        // The start and the size of the Untyped from which all objects are made.
        let (start, bits) = match scene.threads.len() {
            0..=12 => (0x3_0000, 15),
            13..=110 => (0x6_0000, 18),
            _ => (0x6_0000, 19),
        };
        let blocks = usize::try_from(start >> 12).unwrap() + (1 << (bits - 12));
        let (ram, window) = Ram::new(blocks, RAM);
        fill_boot_tables(&ram, &X86.tables, &SPACE_START);
        let mut core = Core::new(window, PhysAddr::new(RAM), X86);
        let size = |bits| SizeBits::new(bits).unwrap();
        let table = core.boot_table(PhysAddr::new(TABLE_START), size(15));
        let slot = |core: &Core, index| core.slot(table, index).unwrap();
        let thread = slot(&core, FIRST_SLOT);
        core.boot_object(thread, BootObject::Thread, PhysAddr::new(FIRST_START));
        let space = slot(&core, SPACE);
        let top = PhysAddr::new(SPACE_START.tables[0]);
        core.boot_object(space, BootObject::AddressSpace, top);
        let pool = slot(&core, POOL);
        core.boot_untyped(pool, PhysAddr::new(RAM + start), size(bits), false);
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
        core.attach(thread, 1, table).unwrap();
        core.attach(thread, 2, space).unwrap();
        core.boot_start(thread, Priority::HIGHEST).unwrap();
        assert_eq!(core.schedule(), Some(PhysAddr::new(FIRST_START)));
        let _ = core.take_flush();
        let mut real = Self {
            core,
            table,
            threads: vec![PhysAddr::new(FIRST_START)],
            entries: 0,
            _ram: ram,
        };
        real.furnish(scene);
        real
    }

    /// Makes the objects of the scene, before any time passes.
    fn furnish(&mut self, scene: &Scene) {
        for number in 0..scene.endpoints {
            self.make(Object::Endpoint(number), 3, 6);
        }
        for number in 0..scene.replies {
            self.make(Object::Reply(number), 5, 6);
        }
        for number in 0..scene.bells {
            self.make(Object::Bell(number), 4, 6);
        }
        for (priority, number) in scene.threads.iter().zip(1..) {
            let thread = Object::Thread(number);
            self.make(thread, 2, 11);
            self.does(ATTACH, &[thread.slot(), 1, TABLE]);
            self.does(ATTACH, &[thread.slot(), 2, SPACE]);
            self.does(SET_PRIORITY, &[thread.slot(), *priority]);
        }
        for (thread, endpoint) in &scene.handlers {
            let endpoint = Object::Endpoint(*endpoint).slot();
            self.does(ATTACH, &[Object::Thread(*thread).slot(), 3, endpoint]);
        }
        if scene.bells > 0 {
            self.does(BIND, &[INTERRUPTS, INTERRUPT, Object::Bell(0).slot()]);
        }
        // The registers of a first program that has made no call yet.
        self.core.save_registers(&FORMAT.initial);
    }

    /// Makes an object, mostly in an Untyped of its own.
    fn make(&mut self, object: Object, kind: u64, bits: u64) {
        let (slot, untyped) = (object.slot(), object.slot() + UNTYPED_OF);
        if object.has_untyped() {
            self.does(RETYPE, &[POOL, 0, bits, 1, untyped]);
            self.does(RETYPE, &[untyped, kind, 0, 1, slot]);
        } else {
            self.does(RETYPE, &[POOL, kind, 0, 1, slot]);
        }
        if let Cap::Thread { object, .. } = self.core.cap(self.core.slot(self.table, slot).unwrap())
        {
            self.threads.push(object);
        }
    }

    /// Lets the first program make a call until it succeeds.
    fn does(&mut self, number: u64, arguments: &[u64]) {
        let registers = Ask::new(number, arguments).0;
        for _ in 0..1000 {
            self.core.save_registers(&registers);
            self.handle(PLENTY);
            let after = self.core.registers().unwrap();
            if after[FORMAT.instruction] == RETURN {
                let result = after[FORMAT.number];
                assert_eq!(result, 0, "call {number} {arguments:x?}");
                return;
            }
        }
        panic!("call {number} never ends");
    }

    fn handle(&mut self, steps: u32) {
        let mut budget = Budget::new(NonZeroU32::new(steps).unwrap());
        // What is left to do for a device does not matter here.
        let _ = handle(&mut self.core, &mut budget);
        let _ = self.core.take_flush();
    }
}

impl Kernel for Real {
    fn enter(&mut self, now: u64, cause: &Cause, steps: u32) -> Seen {
        if let Cause::Call(registers) = cause {
            self.core.save_registers(registers);
        }
        self.core.advance(now);
        match cause {
            Cause::Call(_) => self.handle(steps),
            Cause::Fault(words) => {
                self.core.fault(*words);
            }
            Cause::Interrupt => {
                let _ = self.core.interrupt(Interrupt::new(INTERRUPT).unwrap());
            }
            Cause::Timer => {}
            Cause::Sweep => {
                let is_done = (0..1000).any(|_| {
                    let mut budget = Budget::new(NonZeroU32::new(PLENTY).unwrap());
                    let progress = self.core.sweep(&mut budget);
                    let _ = self.core.take_flush();
                    progress == Progress::Done
                });
                assert!(is_done, "the dying objects never end");
            }
        }
        let _ = self.core.schedule();
        let _ = self.core.take_flush();
        self.entries += 1;
        // Miri is too slow for this. With more than 100 Threads, it takes 10 ms.
        let is_large = self.threads.len() > 100;
        if !cfg!(miri) && (!is_large || self.entries.is_multiple_of(50)) {
            assert_eq!(check_all(&self.core), Ok(()));
        }
        self.look()
    }

    fn look(&self) -> Seen {
        let current = self.core.current().map(|object| {
            let mut threads = self.threads.iter();
            threads.position(|thread| *thread == object).unwrap()
        });
        Seen {
            current,
            registers: self.core.registers().map(Box::new),
            deadline: self.core.deadline(),
        }
    }
}
