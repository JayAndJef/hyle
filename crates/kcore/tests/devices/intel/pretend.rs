//! A stand-in for a kernel with IOMMUs of Intel: the model, with tables, flushes and commands as
//! `hand` writes them.

use std::collections::{BTreeMap, BTreeSet};

use super::hand;
use super::paper::{Paper, Registers};
use crate::machine::X86;
use crate::model::Model;
use crate::numbers::*;
use crate::unit::Iommu;

/// Where the tables for areas are.
const AREA_TABLES: u64 = 0xa_0000_0000;

/// The domain of the first set of areas. Connection 0 has the domain 1.
const FIRST_AREA: u16 = 65;

/// The index of a message is its number minus 128. The lines come after the 48 messages.
const FIRST_LINE: u16 = 64;

/// Returns the entry of the table for interrupts that belongs to this number.
fn index_of(number: u64) -> u16 {
    let number = u16::try_from(number).unwrap();
    number.checked_sub(128).unwrap_or(FIRST_LINE + number)
}

/// Returns the register of an interrupt controller for a line.
pub fn line(scene: &Scene, number: u64) -> Option<u64> {
    let line = scene.lines.iter().find(|line| line.number == number)?;
    let vector = vector_of(number);
    let is_low = line.stays_active;
    Some(hand::register(
        index_of(number),
        vector,
        line.stays_active,
        is_low,
    ))
}

/// What the IOMMUs must know, apart from the tables for programs.
#[derive(Clone, Debug, Default)]
pub struct Entries {
    /// By the place. Those that are missing are not here.
    contexts: BTreeMap<u16, [u64; 2]>,
    /// By the index.
    interrupts: BTreeMap<u16, [u64; 2]>,
}

impl Entries {
    /// What boot has written.
    pub fn boot(scene: &Scene) -> Self {
        let mut entries = Self::default();
        for (place, start, count) in &scene.areas {
            let set = scene.area_set((*place, *start, *count));
            let entry = hand::context(area_table(set, 0), FIRST_AREA + u16::from(set));
            entries.contexts.insert(*place, entry);
        }
        for line in &scene.lines {
            let [low, high] = hand::interrupt(line.place, vector_of(line.number), PROCESSOR);
            let level = if line.stays_active { hand::LEVEL } else { 0 };
            let index = index_of(line.number);
            entries.interrupts.insert(index, [low | level, high]);
        }
        entries
    }

    /// A device uses this DeviceSpace from now on, or none.
    pub fn connect(&mut self, place: u16, space: Option<(u64, u8)>) {
        match space {
            Some((top, connection)) => {
                let entry = hand::context(top, 1 + u16::from(connection));
                self.contexts.insert(place, entry);
            }
            None => {
                self.contexts.remove(&place);
            }
        }
    }

    /// A message belongs to this device from now on, or to none.
    pub fn give(&mut self, number: u64, place: Option<u16>) {
        match place {
            Some(place) => {
                let entry = hand::interrupt(place, vector_of(number), PROCESSOR);
                self.interrupts.insert(index_of(number), entry);
            }
            None => {
                self.interrupts.remove(&index_of(number));
            }
        }
    }

    /// Returns the steps that make this out of `old`. The translations of `domains` have
    /// changed too.
    pub fn steps(&self, scene: &Scene, old: &Self, mut domains: BTreeSet<u16>) -> Vec<Step> {
        let mut steps = Vec::new();
        let mut write = |at, words: Option<&[u64; 2]>| {
            let words = words.copied().unwrap_or_default();
            steps.push(Step::WritePair { at, words });
            steps.push(Step::Flush { at, lines: 1 });
        };
        let mut commands = Vec::new();
        let mut last = Vec::new();
        for index in changes(&old.interrupts, &self.interrupts) {
            write(hand::interrupt_at(index), self.interrupts.get(&index));
            last.push(hand::forget_interrupt(index));
        }
        let domain = |entry: Option<&[u64; 2]>| {
            entry.map_or(0, |[_, high]| u16::try_from(high >> 8).unwrap())
        };
        for place in changes(&old.contexts, &self.contexts) {
            let (before, after) = (old.contexts.get(&place), self.contexts.get(&place));
            write(hand::context_at(place), after);
            commands.push(hand::forget_context(place, domain(before)));
            domains.extend([domain(before), domain(after)]);
        }
        domains.remove(&0);
        commands.extend(domains.into_iter().map(hand::forget_domain));
        commands.extend(last);
        if commands.is_empty() {
            return steps;
        }
        for (unit, answer) in (0..scene.units.len()).zip((hand::ANSWERS..).step_by(8)) {
            let all = commands.iter().copied().chain([hand::wait(answer)]);
            steps.extend(all.map(|words| Step::Order { unit, words }));
        }
        steps
    }
}

/// Returns the keys whose values differ.
fn changes<K: Ord + Copy, V: PartialEq>(old: &BTreeMap<K, V>, new: &BTreeMap<K, V>) -> Vec<K> {
    let keys: BTreeSet<K> = old.keys().chain(new.keys()).copied().collect();
    let has_changed = |key: &K| old.get(key) != new.get(key);
    keys.into_iter().filter(has_changed).collect()
}

/// Returns where a set of areas has a table. The top table has the number 0.
fn area_table(set: u8, number: u64) -> u64 {
    AREA_TABLES + 0x10_0000 * u64::from(set) + 0x1000 * number
}

/// Makes the IOMMUs as boot leaves them behind.
pub fn boot(scene: &Scene) -> Paper {
    let registers = Registers {
        root: hand::ROOT,
        interrupts: hand::INTERRUPTS,
        entries: 256,
        // The kernel uses x2APIC.
        is_wide: true,
    };
    let mut paper = Paper::new(scene, registers);
    let ram = &mut paper.copies;
    ram.boot_table(hand::ROOT);
    ram.boot_table(hand::INTERRUPTS);
    for bus in 0..256 {
        let contexts = hand::CONTEXTS + 0x1000 * bus;
        ram.boot_table(contexts);
        ram.boot(hand::ROOT + 16 * bus, &hand::root(contexts));
    }
    for (set, (start, count)) in (0..).zip(scene.area_sets()) {
        let can_snoop = |area: &&Area| {
            let unit = scene.unit_of(area.0).unwrap();
            scene.area_set(**area) != set || scene.units[unit].controls_snoop
        };
        let snoops = scene.areas.iter().filter(can_snoop).count() == scene.areas.len();
        // The tables that exist, by their level and the addresses below them.
        let mut tables = BTreeMap::from([((4, 0), area_table(set, 0))]);
        ram.boot_table(area_table(set, 0));
        for page in (start..start + 4096 * count).step_by(4096) {
            let prefix = |level: u64| page >> (12 + 9 * level);
            for level in [3, 2, 1] {
                let next = area_table(set, u64::try_from(tables.len()).unwrap());
                let above = tables[&(level + 1, prefix(level + 1))];
                let entry = above + 8 * (prefix(level) & 511);
                tables.entry((level, prefix(level))).or_insert_with(|| {
                    ram.boot_table(next);
                    ram.boot(entry, &[hand::table(next)]);
                    next
                });
            }
            let entry = tables[&(1, prefix(1))] + 8 * (page >> 12 & 511);
            ram.boot(entry, &[hand::page(page, true, snoops)]);
        }
    }
    let entries = Entries::boot(scene);
    for (place, words) in &entries.contexts {
        ram.boot(hand::context_at(*place), words);
    }
    for (index, words) in &entries.interrupts {
        ram.boot(hand::interrupt_at(*index), words);
    }
    paper
}

/// The stand-in.
pub struct Pretend {
    model: Model,
    scene: Scene,
    /// The number of each connection.
    connections: BTreeMap<u16, u8>,
    /// What the IOMMUs have heard last.
    told: Entries,
    /// The tables that they can read, and the entries in them that are not empty.
    tables: BTreeSet<u64>,
    entries: BTreeMap<u64, u64>,
}

impl Pretend {
    pub fn new(scene: &Scene) -> Self {
        Self {
            model: Model::new(scene),
            scene: scene.clone(),
            connections: BTreeMap::new(),
            told: Entries::boot(scene),
            tables: BTreeSet::new(),
            entries: BTreeMap::new(),
        }
    }

    /// Returns all entries of tables that are not empty.
    fn mapped(&self) -> BTreeMap<u64, u64> {
        { self.model.mappings() }
            .map(|(spot, target)| {
                let word = match spot.level {
                    0 => hand::page(target, spot.can_write, true),
                    _ => hand::table(target),
                };
                (spot.table + 8 * spot.index, word)
            })
            .collect()
    }

    /// Writes the tables for programs and devices. Returns whether an entry has changed.
    fn write_tables(&mut self, steps: &mut Vec<Step>) -> bool {
        let tables = self.model.tables();
        for at in tables.difference(&self.tables) {
            steps.push(Step::Clear { at: *at });
            steps.push(Step::Flush { at: *at, lines: 64 });
        }
        let is_alive = |at: &u64| tables.contains(&(at & !0xfff));
        let new = self.mapped();
        let changed = changes(&self.entries, &new);
        for at in changed.iter().copied().filter(is_alive) {
            let word = new.get(&at).copied().unwrap_or(0);
            steps.push(Step::Write { at, word });
            steps.push(Step::Flush { at, lines: 1 });
        }
        self.tables = tables;
        self.entries = new;
        !changed.is_empty()
    }
}

impl Kernel for Pretend {
    fn call(&mut self, number: u64, arguments: &[u64], _: u32) -> Option<Answer> {
        let error = self.model.call(number, arguments).err().unwrap_or(0);
        let message = match number {
            MESSAGE_OF => (hand::MESSAGE, arguments[1].wrapping_sub(FIRST_MESSAGE)),
            _ => (X86.message_address, 0),
        };
        Some(Answer { error, message })
    }

    fn sweep(&mut self) -> bool {
        self.model.sweep();
        true
    }

    fn round(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        let has_changed = self.write_tables(&mut steps);
        let mut domains = BTreeSet::new();
        if has_changed {
            domains.extend(
                self.connections
                    .values()
                    .map(|number| 1 + u16::from(*number)),
            );
        }
        let connected = self.model.connected();
        let mut entries = self.told.clone();
        for place in self.told.contexts.keys() {
            let is_area = !self.connections.contains_key(place) && !self.model.is_touched(*place);
            if !connected.contains(place) && !is_area {
                entries.connect(*place, None);
            }
        }
        self.connections
            .retain(|place, _| connected.contains(place));
        for place in connected {
            let is_free = |number: &u8| self.connections.values().all(|used| used != number);
            let free = (0..64).find(is_free);
            let number = *self
                .connections
                .entry(place)
                .or_insert_with(|| free.unwrap());
            let top = self.model.space_of(place).unwrap();
            entries.connect(place, Some((top, number)));
        }
        for number in FIRST_MESSAGE..AFTER_MESSAGES {
            entries.give(number, self.model.owner(number));
        }
        steps.extend(entries.steps(&self.scene, &self.told, domains));
        self.told = entries;
        steps
    }

    fn word(&self, at: u64) -> Option<u64> {
        let is_ram = (POOL_START..POOL_START + (1 << POOL_BITS)).contains(&at);
        is_ram.then(|| self.mapped().get(&at).copied().unwrap_or(0))
    }

    fn iommu(&self, scene: &Scene) -> Box<dyn Iommu> {
        Box::new(boot(scene))
    }

    fn line(&self, number: u64) -> Option<u64> {
        line(&self.scene, number)
    }
}
