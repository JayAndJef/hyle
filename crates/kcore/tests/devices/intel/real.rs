//! The core with IOMMUs of Intel. This does what the `kernel` crate does, on a computer that the
//! firmware describes with a DMAR.
//!
//! If one of the IOMMUs reads past the caches, the core notes each write and each part that it
//! writes back to RAM, and the paper IOMMU gets them in this order. Otherwise only the result
//! counts, so all changes of the tables are found in RAM after the call.

use std::collections::{BTreeSet, HashMap, HashSet};

use kcore::acpi::Controllers;
use kcore::addr::PhysAddr;
use kcore::device::Interrupt;
use kcore::iommu::areas::{AreaSets, MAX_SETS};
use kcore::iommu::dmar::{Bridges, Description};
use kcore::iommu::intel::{self, Addresses, FirstInterrupts, Round};
use kcore::iommu::{Kind, MAX_UNITS};
use kcore::mem::events::Event;

use super::copies::{DIRT, LINE};
use super::dmar::{describe, wiring};
use super::hand;
use super::paper::{Paper, Registers};
use crate::numbers::*;
use crate::real::Booted;
use crate::unit::Iommu;

/// Where the tables for areas are.
const AREA_TABLES: u64 = 0xa_0000_0000;

/// The number of the I/O APIC, which has all lines.
const CONTROLLER: u8 = 2;

/// What the core writes over the start of a finished object, only in tests and without a note.
/// The IOMMUs hear of it, so somebody notices if they can still read this RAM as a table.
const DEAD: u64 = 0xa5a5_a5a5_a5a5_a5a5;

/// The code under test.
pub struct Real {
    booted: Booted,
    description: Description,
    wiring: Controllers,
    reads_past_caches: bool,
    /// How many IOMMUs there are, and what they have written last.
    units: usize,
    count: u32,
    /// Where the tables are.
    tables: BTreeSet<u64>,
    /// What the paper IOMMU knows of the RAM, for each 4 KiB. At first, they are full of dirt.
    seen: HashMap<u64, Vec<u64>>,
}

impl Real {
    pub fn new(scene: &Scene) -> Self {
        let description = Description::read(&describe(scene, CONTROLLER), &Bridges::NONE).unwrap();
        let wiring = wiring(&[CONTROLLER]);
        description.check_flags().unwrap();
        description.check_controllers(&wiring).unwrap();
        let mut can_force = [false; MAX_UNITS];
        for (can_force, unit) in can_force.iter_mut().zip(&scene.units) {
            *can_force = unit.controls_snoop;
        }
        let reads_past_caches = scene.units.iter().any(|unit| !unit.is_coherent);
        let kind = Kind::Intel {
            reads_past_caches,
            unlimited: description.unlimited(&can_force),
        };
        Self {
            booted: Booted::new(scene, intel::TABLES, kind),
            description,
            wiring,
            reads_past_caches,
            units: scene.units.len(),
            count: 0,
            tables: BTreeSet::new(),
            seen: HashMap::new(),
        }
    }

    fn is_table(&self, at: u64) -> bool {
        self.tables.contains(&(at & !0xfff))
    }

    /// Notes what the paper IOMMU will know, and returns the step for it.
    fn write(&mut self, at: u64, word: u64) -> Step {
        let page = { self.seen.entry(at & !0xfff) }.or_insert_with(|| vec![DIRT; 512]);
        page[usize::try_from(at % 4096 / 8).unwrap()] = word;
        if self.is_table(at) {
            Step::Write { at, word }
        } else {
            Step::Elsewhere { at, count: 1, word }
        }
    }

    /// Turns what the core has done into steps, in the same order.
    fn replay(&mut self, events: &[Event]) -> Vec<Step> {
        let is_known = |at: u64| (POOL_START..POOL_START + (1 << POOL_BITS)).contains(&at);
        // An event does not say what small writes have written. It is still in RAM, unless
        // something else is there by now. Then it was dirt for the IOMMU.
        let mut is_lost = HashSet::new();
        let mut later = HashSet::new();
        for (index, event) in events.iter().enumerate().rev() {
            let (at, len) = match event {
                Event::Write(at, len) => (at.raw(), *len),
                Event::Entry(at, _) => (at.raw(), 8),
                Event::Line(_) => continue,
            };
            for word in (at & !7..at + len).step_by(8).filter(|at| is_known(*at)) {
                if !later.insert(word) {
                    is_lost.insert((index, word));
                }
            }
        }
        let mut steps: Vec<Step> = Vec::new();
        for (index, event) in events.iter().enumerate() {
            match *event {
                Event::Write(at, len) if len >= 4096 => {
                    assert!(at.raw() % 4096 == 0 && len % 4096 == 0, "{at:?} {len}");
                    // Only `clear` writes so much. If not, `compare` finds that.
                    for at in (at.raw()..at.raw() + len).step_by(4096) {
                        if !is_known(at) {
                            continue;
                        }
                        self.seen.insert(at, vec![0; 512]);
                        steps.push(if self.is_table(at) {
                            Step::Clear { at }
                        } else {
                            let (count, word) = (512, 0);
                            Step::Elsewhere { at, count, word }
                        });
                    }
                }
                Event::Write(at, len) => {
                    let at = at.raw();
                    for at in (at & !7..at + len).step_by(8).filter(|at| is_known(*at)) {
                        let is_lost = is_lost.contains(&(index, at));
                        let word = if is_lost {
                            DIRT
                        } else {
                            self.booted.ram.read(at)
                        };
                        steps.push(self.write(at, word));
                    }
                }
                Event::Entry(at, word) if is_known(at.raw()) => {
                    steps.push(self.write(at.raw(), word));
                }
                Event::Line(at) if is_known(at.raw()) => {
                    self.flush(&mut steps, at.raw());
                }
                Event::Entry(..) | Event::Line(_) => {}
            }
        }
        steps
    }

    /// Adds a line that was written back. Those of one table that follow each other are one step.
    fn flush(&self, steps: &mut Vec<Step>, line: u64) {
        assert!(line.is_multiple_of(LINE));
        if let Some(Step::Flush { at, lines } | Step::FlushElsewhere { at, lines }) =
            steps.last_mut()
            && *at + LINE * *lines == line
            && !line.is_multiple_of(4096)
        {
            *lines += 1;
            return;
        }
        let (at, lines) = (line, 1);
        steps.push(if self.is_table(at) {
            Step::Flush { at, lines }
        } else {
            Step::FlushElsewhere { at, lines }
        });
    }

    /// Finds everything in tables that differs from what the paper IOMMU knows.
    fn compare(&mut self) -> Vec<Step> {
        // Entries that are gone come first, because this order is always right.
        let (mut steps, mut later) = (Vec::new(), Vec::new());
        for table in &self.tables {
            let old = { self.seen.entry(*table) }.or_insert_with(|| vec![DIRT; 512]);
            for (at, old) in (*table..).step_by(8).zip(old) {
                let word = self.booted.ram.read(at);
                if word != *old {
                    *old = word;
                    let steps = if word == 0 { &mut steps } else { &mut later };
                    steps.push(Step::Write { at, word });
                }
            }
        }
        steps.extend(later);
        steps
    }

    /// Makes what the kernel tells each of the IOMMUs.
    fn tell(&mut self, work: &kcore::iommu::IommuWork, steps: &mut Vec<Step>) {
        self.count += 1;
        let mut first = Vec::new();
        for (unit, counter) in (0..self.units).zip((hand::ANSWERS..).step_by(8)) {
            let addresses = Addresses {
                devices: PhysAddr::new(hand::CONTEXTS),
                interrupts: PhysAddr::new(hand::INTERRUPTS),
                counter: PhysAddr::new(counter),
                count: self.count,
                reads_past_caches: self.reads_past_caches,
                processor: u8::try_from(PROCESSOR).unwrap(),
                first_vector: u8::try_from(vector_of(FIRST_MESSAGE)).unwrap(),
            };
            let round: Vec<_> = Round::new(work, &addresses).collect();
            // The tables belong to all of them, so the kernel writes only for the first one.
            let is_command = |step: &intel::Step| matches!(step, intel::Step::Command(_));
            let (commands, writes): (Vec<_>, Vec<_>) = round.iter().partition(|s| is_command(s));
            assert!(commands.len() <= Round::MAX_COMMANDS);
            // The kernel looks for this number at this address, or it would wait for ever.
            let wait = [5 | 1 << 5 | u64::from(self.count) << 32, counter];
            assert_eq!(commands.last(), Some(&intel::Step::Command(wait)));
            if unit == 0 {
                first.clone_from(&writes);
            }
            assert_eq!(writes, first, "each IOMMU must find the same");
            steps.extend(round.into_iter().filter_map(|step| match step {
                intel::Step::Command(words) => Some(Step::Order { unit, words }),
                _ if unit != 0 => None,
                intel::Step::Write { at, words } => {
                    let at = at.raw();
                    Some(Step::WritePair { at, words })
                }
                intel::Step::Flush { at } => {
                    let (at, lines) = (at.raw(), 1);
                    Some(Step::Flush { at, lines })
                }
            }));
        }
    }
}

impl Kernel for Real {
    fn call(&mut self, number: u64, arguments: &[u64], steps: u32) -> Option<Answer> {
        self.booted.call(number, arguments, steps)
    }

    fn sweep(&mut self) -> bool {
        self.booted.sweep()
    }

    fn watch(&mut self, tables: BTreeSet<u64>) {
        self.tables = tables;
    }

    fn fill(&mut self, at: u64) {
        for word in (at..at + 4096).step_by(8) {
            self.booted.ram.write(word, DIRT);
        }
        self.seen.insert(at, vec![DIRT; 512]);
    }

    fn round(&mut self) -> Vec<Step> {
        let (work, events) = self.booted.work();
        let mut steps = if self.reads_past_caches {
            let mut steps = self.replay(&events);
            for step in self.compare() {
                let is_mark = matches!(step, Step::Write { word: DEAD, .. });
                assert!(is_mark, "a write to a table was not noted: {step:x?}");
                steps.push(step);
            }
            steps
        } else {
            assert_eq!(events, [], "all IOMMUs look into the caches");
            self.compare()
        };
        if let Some(work) = work {
            self.tell(&work, &mut steps);
        }
        steps
    }

    fn word(&self, at: u64) -> Option<u64> {
        self.booted.word(at)
    }

    fn iommu(&self, scene: &Scene) -> Box<dyn Iommu> {
        // Section 11.4.10: the address, bit 11 (EIME), and 2^(X + 1) entries.
        let interrupts = intel::interrupts_register(PhysAddr::new(hand::INTERRUPTS));
        assert_eq!(interrupts & 0x7f0, 0, "these bits are reserved");
        // Section 11.4.5: the bits 11:10 are 0 for the tables of section 9.3.
        let root = intel::root_register(PhysAddr::new(hand::ROOT));
        assert_eq!(root & 0xfff, 0);
        let registers = Registers {
            root,
            interrupts: interrupts & !0xfff,
            entries: 2 << (interrupts & 0xf),
            is_wide: interrupts >> 11 & 1 == 1,
        };
        let mut paper = Paper::new(scene, registers);
        let ram = &mut paper.copies;
        ram.boot_table(hand::ROOT);
        ram.boot_table(hand::INTERRUPTS);
        for bus in 0..=u8::MAX {
            let entry = intel::root_entry(PhysAddr::new(hand::CONTEXTS), bus);
            ram.boot_table(hand::CONTEXTS + 0x1000 * u64::from(bus));
            ram.boot(hand::ROOT + 16 * u64::from(bus), &entry);
        }
        let sets = AreaSets::with_format(&self.description.areas, intel::AREAS).unwrap();
        let mut tops = [PhysAddr::new(0); MAX_SETS];
        for (set, top) in (0..sets.count()).zip(&mut tops) {
            *top = PhysAddr::new(AREA_TABLES + 0x10_0000 * u64::from(set));
            let tables = sets.tables(set);
            for (table, at) in (0..tables.count()).zip((top.raw()..).step_by(4096)) {
                ram.boot_table(at);
                for (index, at) in (0..512).zip((at..).step_by(8)) {
                    match tables.entry(table, index, *top) {
                        0 => {}
                        entry => ram.boot(at, &[entry]),
                    }
                }
            }
        }
        for place in 0..=u16::MAX {
            match intel::first_device(&sets, &tops, place) {
                [0, 0] => {}
                entry => ram.boot(hand::context_at(place), &entry),
            }
        }
        let first = FirstInterrupts {
            wiring: &self.wiring,
            places: &self.description.controllers,
            processor: u8::try_from(PROCESSOR).unwrap(),
            first_vector: u8::try_from(vector_of(0)).unwrap(),
        };
        for index in 0..intel::INTERRUPTS {
            ram.boot(hand::interrupt_at(index), &first.of(index));
        }
        Box::new(paper)
    }

    fn line(&self, number: u64) -> Option<u64> {
        let line = self.wiring.line(Interrupt::new(number).unwrap())?;
        let vector = u8::try_from(vector_of(number)).unwrap();
        let number = u8::try_from(number).unwrap();
        let [low, high] = intel::line_register(&line, number, vector).map(u64::from);
        Some(low | high << 32)
    }
}
