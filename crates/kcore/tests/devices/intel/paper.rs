//! IOMMUs of Intel on paper, written from the manual D51397, revision 5.20.
//!
//! As that of AMD, each one answers with **every result that the manual allows:**
//!
//! - It remembers all that it has read, until a command names it. Next to that, it always reads
//!   the RAM again. If it does not look into the caches of the processor, it can read every
//!   version of a line that was not flushed. See [`Copies`].
//! - A translation that it remembers for a device counts even if the device has another context
//!   entry by now, or none (section 6.2.7).
//! - A command ends at some time before the next wait ends. It forgets translations only after
//!   all commands for context entries that came earlier (section 6.5.2.12). No other order is
//!   promised.
//! - It remembers the accesses that a device has begun, until a command makes it wait for them
//!   (section 6.5.4).
//!
//! It works in legacy mode, without any feature that one of the scenes does not name. So bits
//! that belong to such a feature must be 0.

use std::collections::{BTreeSet, HashMap};

use super::copies::Copies;
use crate::numbers::{
    DEVICE_END, MESSAGE_LAST, MESSAGE_START, POOL_BITS, POOL_START, Scene, Step, Unit,
};
use crate::unit::{Begun, Iommu, Memory, Outcome, Sent};

/// How many bits a physical address has (HAW). Client computers have as few as 39.
const PHYSICAL_BITS: u32 = 39;

/// How many domains there are (`CAP.ND` = 010).
const DOMAINS: u64 = 256;

/// The bits of an entry that hold an address.
const ADDRESS: u64 = (1 << PHYSICAL_BITS) - 0x1000;

const RESERVED: &str = "a command has a reserved bit";

/// The registers that boot has set.
#[derive(Clone, Copy, Debug)]
pub struct Registers {
    /// `RTADDR_REG`: the root table.
    pub root: u64,
    /// `IRTA_REG`: the table for interrupts.
    pub interrupts: u64,
    /// The same register: how many entries that table has.
    pub entries: u64,
    /// `IRTA_REG.EIME`: the number of a processor has 32 bits.
    pub is_wide: bool,
}

/// Commands that cannot have ended yet, by their numbers since the last wait. If one of them
/// had, the thing that they belong to would be forgotten.
type Doom = BTreeSet<usize>;

/// Something that an IOMMU can remember.
#[derive(Clone, Debug)]
struct Known<T> {
    value: T,
    doom: Doom,
}

/// Which entry of a table this is: that of a domain, in a table of this level, for the
/// addresses that start with these bits. Where the table lies does not matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    domain: u16,
    level: u64,
    prefix: u64,
}

/// An entry of a table, with what the entries above allow together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    word: u64,
    can_read: bool,
    can_write: bool,
}

/// What an IOMMU has found for a Page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Translation {
    domain: u16,
    /// Whether the context entry forbids reports (FPD).
    is_silent: bool,
    found: Found,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    Missing,
    /// The entry of the Page, with the rights of all levels.
    Page(Entry),
    Broken(&'static str),
}

/// As [`Begun`], with the domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Access {
    domain: u16,
    place: u16,
    address: u64,
    is_write: bool,
    reaches: u64,
}

/// What a context entry says.
enum Context {
    Missing {
        is_silent: bool,
    },
    Tables {
        top: u64,
        domain: u16,
        is_silent: bool,
    },
}

/// What the entry for an interrupt says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interrupt {
    Blocked,
    BlockedInSilence,
    Broken(&'static str),
    Arrives {
        vector: u64,
        processor: u64,
        stays_active: bool,
    },
}

/// Which context entries or translations a command names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    All,
    Domain(u16),
    /// Only for context entries: one device, without the bits of its place in the mask.
    Device {
        domain: u16,
        place: u16,
        mask: u16,
    },
    /// Only for translations.
    Pages {
        domain: u16,
        first: u64,
        last: u64,
        /// The hint (IH) that no entry has changed that leads to a table.
        keeps_tables: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    ForgetContexts(Reach),
    ForgetPages {
        reach: Reach,
        waits_for_reads: bool,
        waits_for_writes: bool,
    },
    ForgetInterrupts {
        first: u64,
        last: u64,
    },
    Wait,
}

/// All IOMMUs of a computer, and the RAM.
#[derive(Clone, Debug)]
pub struct Paper {
    pub copies: Copies,
    scene: Scene,
    units: Vec<Remembering>,
}

/// One IOMMU, with what it remembers.
#[derive(Clone, Debug)]
struct Remembering {
    unit: Unit,
    registers: Registers,
    /// By the place of the device.
    contexts: HashMap<u16, Vec<Known<[u64; 2]>>>,
    /// Entries that lead to tables (section 6.2.5).
    tables: HashMap<Key, Vec<Known<Entry>>>,
    /// By the place of the device and the number of the Page (section 6.2.4).
    translations: HashMap<(u16, u64), Vec<Known<Translation>>>,
    interrupts: HashMap<u64, Vec<Known<[u64; 2]>>>,
    /// The accesses that can still be on their way. Each can have been begun in several ways.
    begun: HashMap<Access, Vec<Doom>>,
    /// The commands since the last wait.
    commands: Vec<Command>,
    problem: Option<&'static str>,
}

impl Paper {
    /// Makes IOMMUs that remember nothing, and RAM in which only dirt is.
    pub fn new(scene: &Scene, registers: Registers) -> Self {
        let remembering = |unit: &Unit| Remembering {
            unit: unit.clone(),
            registers,
            contexts: HashMap::new(),
            tables: HashMap::new(),
            translations: HashMap::new(),
            interrupts: HashMap::new(),
            begun: HashMap::new(),
            commands: Vec::new(),
            problem: None,
        };
        Self {
            copies: Copies::new(POOL_START..POOL_START + (1 << POOL_BITS)),
            scene: scene.clone(),
            units: scene.units.iter().map(remembering).collect(),
        }
    }
}

impl Iommu for Paper {
    fn step(&mut self, step: &Step) {
        match *step {
            Step::Write { at, word } => self.copies.write(at, &[word]),
            Step::WritePair { at, words } => {
                assert!(
                    at.is_multiple_of(16),
                    "{at:#x}: the processor cannot do this at once"
                );
                self.copies.write(at, &words);
            }
            Step::Clear { at } => self.copies.fill(at, 0),
            Step::Dirty { at } => self.copies.fill(at, super::copies::DIRT),
            Step::Elsewhere {
                at,
                count: 512,
                word,
            } => self.copies.fill(at, word),
            Step::Elsewhere { at, count, word } => {
                for at in (at..).step_by(8).take(usize::try_from(count).unwrap()) {
                    self.copies.write(at, &[word]);
                }
            }
            Step::Flush { at, lines } | Step::FlushElsewhere { at, lines } => {
                self.copies.flush(at, lines);
            }
            Step::Order { unit, words } => self.units[unit].order(words),
            Step::Message { .. }
            | Step::Memory { .. }
            | Step::Interrupts { .. }
            | Step::Command(_) => unreachable!("this step is for an IOMMU of AMD"),
        }
    }

    fn problem(&self) -> Option<&'static str> {
        self.units.iter().find_map(|unit| unit.problem)
    }

    fn begun(&self) -> Vec<Begun> {
        let begun = |access: &Access| Begun {
            place: access.place,
            address: access.address,
            is_write: access.is_write,
            reaches: access.reaches,
        };
        let units = self.units.iter();
        units
            .flat_map(|unit| unit.begun.keys().map(begun))
            .collect()
    }

    fn access(
        &mut self,
        _: &dyn Memory,
        place: u16,
        address: u64,
        is_write: bool,
    ) -> BTreeSet<Outcome> {
        match self.scene.unit_of(place) {
            Some(unit) => self.units[unit].access(&self.copies, place, address, is_write),
            None => BTreeSet::from([Outcome::ReachesPastCaches(address)]),
        }
    }

    fn message(&mut self, _: &dyn Memory, place: u16, address: u64, value: u64) -> BTreeSet<Sent> {
        assert!((MESSAGE_START..=MESSAGE_LAST).contains(&address));
        match self.scene.unit_of(place) {
            Some(unit) => {
                let mut lines = self.scene.lines.iter();
                let has_lines = lines.any(|line| line.place == place);
                self.units[unit].message(&self.copies, (place, has_lines), address, value)
            }
            None => BTreeSet::from([Sent::Unchecked]),
        }
    }

    /// The indexes of all messages and lines are below 192 in each kernel of these tests, or at
    /// least not far above. The last ones have wrong bits, or lie outside of the table.
    fn tried_messages(&self) -> Vec<(u64, u64)> {
        let whole = |index: u64| (MESSAGE_START | 1 << 4 | index << 5, 0);
        let split =
            |(handle, rest): (u64, u64)| (MESSAGE_START | 1 << 4 | 1 << 3 | handle << 5, rest);
        let mut all: Vec<_> = [0, 1, 47, 48, 65, 80, 191, 255].map(whole).into();
        all.extend([(0, 47), (1, 47), (100, 28), (0, 256), (0, 0x1_0000)].map(split));
        all.extend([whole(256), (MESSAGE_START | 1 << 4 | 1 << 2, 0)]);
        all
    }

    fn line(&mut self, place: u16, register: u64) -> Option<BTreeSet<Sent>> {
        let unit = self.scene.unit_of(place)?;
        Some(self.units[unit].line(&self.copies, place, register))
    }
}

impl Remembering {
    // Commands.

    /// The kernel gives a command.
    fn order(&mut self, words: [u64; 2]) {
        // An invalid command stops the queue (section 6.5.2.11).
        if self.problem.is_some() {
            return;
        }
        let command = match decode(words) {
            Ok(command) => command,
            Err(problem) => {
                self.problem = Some(problem);
                return;
            }
        };
        if command == Command::Wait {
            self.finish();
            return;
        }
        let number = self.commands.len();
        self.commands.push(command);
        for (place, all) in &mut self.contexts {
            doom(all, number, |words| command.names_context(*place, *words));
        }
        for (key, all) in &mut self.tables {
            doom(all, number, |_| command.names_table(*key));
        }
        for ((_, page), all) in &mut self.translations {
            doom(all, number, |known| command.names_page(known.domain, *page));
        }
        for (index, all) in &mut self.interrupts {
            doom(all, number, |_| command.names_interrupt(*index));
        }
        for (access, ways) in &mut self.begun {
            if command.waits_for(*access) {
                for doom in ways {
                    doom.insert(number);
                }
            }
        }
    }

    /// All commands so far have ended.
    fn finish(&mut self) {
        // Section 6.5.2.1: "software must always follow a context-cache invalidation with […] an
        // IOTLB invalidation", and that one must not be smaller.
        for (number, command) in self.commands.iter().enumerate() {
            let is_enough = |later: &Command| match (command, later) {
                (Command::ForgetContexts(Reach::All), Command::ForgetPages { reach, .. }) => {
                    *reach == Reach::All
                }
                (_, Command::ForgetPages { reach, .. }) => !matches!(reach, Reach::Pages { .. }),
                _ => false,
            };
            let needs_more = matches!(command, Command::ForgetContexts(_));
            if needs_more && !self.commands[number..].iter().any(is_enough) {
                self.problem = Some("translations must be forgotten after context entries");
            }
        }
        self.commands.clear();
        self.contexts.retain(|_, all| retain(all));
        self.tables.retain(|_, all| retain(all));
        self.translations.retain(|_, all| retain(all));
        self.interrupts.retain(|_, all| retain(all));
        self.begun.retain(|_, ways| ways.iter().any(Doom::is_empty));
        for ways in self.begun.values_mut() {
            ways.retain(Doom::is_empty);
        }
    }

    /// Something new was read with the help of things that these commands doom. So these have
    /// not ended, and will still make the IOMMU forget what is new, if they name it. If one of
    /// them is for context entries, the same goes for all later ones for translations.
    fn doom_of(&self, pending: &Doom, names: impl Fn(Command) -> bool) -> Doom {
        let is_context =
            |number: &&usize| matches!(self.commands[**number], Command::ForgetContexts(_));
        let first = pending.iter().find(is_context);
        let waits = |number: &usize| {
            first.is_some_and(|first| first < number)
                && matches!(self.commands[*number], Command::ForgetPages { .. })
        };
        (0..self.commands.len())
            .filter(|number| pending.contains(number) || waits(number))
            .filter(|number| names(self.commands[*number]))
            .collect()
    }

    // Memory.

    /// Returns every context entry that the IOMMU can use for this device now.
    fn contexts(&mut self, copies: &Copies, place: u16) -> Vec<Known<[u64; 2]>> {
        let (bus, function) = (u64::from(place >> 8), u64::from(place & 0xff));
        let is_coherent = self.unit.is_coherent;
        let roots = copies.read::<2>(self.registers.root + 16 * bus, is_coherent);
        let mut all = self.contexts.get(&place).cloned().unwrap_or_default();
        for [low, high] in roots.unwrap_or_default() {
            // Section 9.1.
            let mut found = vec![[0; 2]];
            if bit(low, 0) {
                if low & !(ADDRESS | 1) != 0 || high != 0 {
                    self.problem = Some("an entry of the root table has a reserved bit");
                }
                match copies.read::<2>((low & ADDRESS) + 16 * function, is_coherent) {
                    Some(words) => found = words,
                    None => self.problem = Some("a context table does not lie in RAM"),
                }
            }
            for value in found {
                remember(&mut all, value, Doom::new());
            }
        }
        let is_kept = |known: &&Known<[u64; 2]>| {
            // Section 6.2.2. An entry with an error stays an error until somebody changes it.
            self.unit.remembers_missing || bit(known.value[0], 0)
        };
        let kept: Vec<_> = all.iter().filter(is_kept).cloned().collect();
        let is_new = |known: &Known<[u64; 2]>| {
            let mut old = self.contexts.get(&place).into_iter().flatten();
            old.all(|old| old.value != known.value)
        };
        let has_new = kept.iter().any(is_new);
        if !kept.is_empty() {
            self.contexts.insert(place, kept);
        }
        // Only an entry that nobody has seen before can start a conflict.
        if has_new && self.has_conflict() {
            self.problem = Some("two devices have the same domain, but different tables");
        }
        all
    }

    /// Section 9.3: "Context-entries programmed with the same domain identifier must always
    /// reference same address translation."
    fn has_conflict(&self) -> bool {
        // A device can have several entries here, an old one and a new one. So each is compared
        // with all others.
        let mut users: HashMap<u64, Vec<(u16, u64)>> = HashMap::new();
        for (place, all) in &self.contexts {
            for known in all {
                let [low, high] = known.value;
                if !bit(low, 0) {
                    continue;
                }
                let top = low & ADDRESS;
                let others = users.entry(high >> 8 & 0xffff).or_default();
                if { others.iter() }.any(|(other, table)| other != place && *table != top) {
                    return true;
                }
                others.push((*place, top));
            }
        }
        false
    }

    fn access(
        &mut self,
        copies: &Copies,
        place: u16,
        address: u64,
        is_write: bool,
    ) -> BTreeSet<Outcome> {
        let mut outcomes = BTreeSet::new();
        if (MESSAGE_START..=MESSAGE_LAST).contains(&address) {
            // Section 3.15: a read is blocked, and a write never goes to memory.
            outcomes.insert(Outcome::Blocked);
            return outcomes;
        }
        let page = address >> 12;
        let old = self.translations.remove(&(place, page));
        let mut all = old.unwrap_or_default();
        for context in self.contexts(copies, place) {
            match read_context(context.value, &self.unit) {
                Err(problem) => {
                    outcomes.insert(Outcome::Broken(problem));
                }
                Ok(Context::Missing { is_silent }) => {
                    outcomes.insert(blocked(is_silent));
                }
                Ok(Context::Tables { is_silent, .. })
                    if address >> self.unit.width.min(48) != 0 =>
                {
                    outcomes.insert(blocked(is_silent));
                }
                Ok(Context::Tables {
                    top,
                    domain,
                    is_silent,
                }) => {
                    for (found, doom) in self.walk(copies, top, domain, address, &context.doom) {
                        let value = Translation {
                            domain,
                            is_silent,
                            found,
                        };
                        remember(&mut all, value, doom);
                    }
                }
            }
        }
        for known in &all {
            outcomes.insert(self.use_translation(known, (place, address, is_write)));
        }
        // Section 6.2.4.1.
        let remembers_missing = self.unit.remembers_missing;
        all.retain(|known| remembers_missing || matches!(known.value.found, Found::Page(_)));
        if !all.is_empty() {
            self.translations.insert((place, page), all);
        }
        outcomes
    }

    /// Follows the tables of a domain. Returns all that can be found.
    fn walk(
        &mut self,
        copies: &Copies,
        top: u64,
        domain: u16,
        address: u64,
        context: &Doom,
    ) -> Vec<(Found, Doom)> {
        let is_coherent = self.unit.is_coherent;
        let page = address >> 12;
        let all = Entry {
            word: 0,
            can_read: true,
            can_write: true,
        };
        let mut found = Vec::new();
        // Where the search can be, what the entries above allow, and which commands have not
        // ended if it is there.
        let mut ways = vec![(top, all, context.clone())];
        for level in [4, 3, 2, 1] {
            let shift = 12 + 9 * (level - 1);
            let key = Key {
                domain,
                level,
                prefix: address >> shift,
            };
            let mut entries = self.tables.get(&key).cloned().unwrap_or_default();
            for (table, above, pending) in std::mem::take(&mut ways) {
                let at = table + 8 * (address >> shift & 511);
                let Some(words) = copies.read::<1>(at, is_coherent) else {
                    let doom = self.doom_of(&pending, |command| command.names_page(domain, page));
                    found.push((Found::Broken("a table does not lie in RAM"), doom));
                    continue;
                };
                for [word] in words {
                    let value = Entry {
                        word,
                        can_read: above.can_read && bit(word, 0),
                        can_write: above.can_write && bit(word, 1),
                    };
                    let names = |command: Command| match level {
                        1 => command.names_page(domain, page),
                        _ => command.names_table(key),
                    };
                    remember(&mut entries, value, self.doom_of(&pending, names));
                }
            }
            for known in &entries {
                let word = known.value.word;
                let pending: Doom = context.union(&known.doom).copied().collect();
                let end = match check_entry(word, level, &self.unit) {
                    Err(problem) => Found::Broken(problem),
                    Ok(false) => Found::Missing,
                    Ok(true) if level == 1 => Found::Page(known.value),
                    Ok(true) => {
                        ways.push((word & ADDRESS, known.value, pending));
                        continue;
                    }
                };
                let doom = self.doom_of(&pending, |command| command.names_page(domain, page));
                found.push((end, doom));
            }
            // Section 6.2.5.5.
            let remembers_missing = self.unit.remembers_missing;
            entries.retain(|known| remembers_missing || known.value.word & 0b11 != 0);
            if level != 1 && !entries.is_empty() {
                self.tables.insert(key, entries);
            }
        }
        found
    }

    /// A device uses something that the IOMMU remembers or has found now.
    fn use_translation(
        &mut self,
        known: &Known<Translation>,
        (place, address, is_write): (u16, u64, bool),
    ) -> Outcome {
        let Translation {
            domain,
            is_silent,
            found,
        } = known.value;
        let entry = match found {
            Found::Missing => return blocked(is_silent),
            Found::Broken(problem) => return Outcome::Broken(problem),
            Found::Page(entry) => entry,
        };
        let is_allowed = if is_write {
            entry.can_write
        } else {
            entry.can_read
        };
        if !is_allowed {
            return blocked(is_silent);
        }
        let reaches = entry.word & ADDRESS | address & 0xfff;
        let access = Access {
            domain,
            place,
            address,
            is_write,
            reaches,
        };
        let doom = self.doom_of(&known.doom, |command| command.waits_for(access));
        let ways = self.begun.entry(access).or_default();
        if !ways.iter().any(|way| way.is_subset(&doom)) {
            ways.push(doom);
        }
        // Table 6.
        if bit(entry.word, 11) {
            Outcome::Reaches(reaches)
        } else {
            Outcome::ReachesPastCaches(reaches)
        }
    }

    // Interrupts.

    /// Looks up an entry in the table for interrupts (section 5.1.4). Returns all that it can
    /// say to this place.
    fn interrupt(&mut self, copies: &Copies, place: u16, index: u64) -> Vec<Interrupt> {
        if index >= self.registers.entries {
            return vec![Interrupt::Blocked];
        }
        let at = self.registers.interrupts + 16 * index;
        let mut all = self.interrupts.remove(&index).unwrap_or_default();
        let Some(read) = copies.read::<2>(at, self.unit.is_coherent) else {
            return vec![Interrupt::Broken(
                "the entry for an interrupt is not in RAM",
            )];
        };
        for value in read {
            remember(&mut all, value, Doom::new());
        }
        let is_wide = self.registers.is_wide;
        let results = { all.iter() }
            .map(|known| read_interrupt(known.value, place, is_wide))
            .collect();
        // Section 6.4.
        let remembers_missing = self.unit.remembers_missing;
        all.retain(|known| remembers_missing || bit(known.value[0], 0));
        if !all.is_empty() {
            self.interrupts.insert(index, all);
        }
        results
    }

    fn message(
        &mut self,
        copies: &Copies,
        (place, has_lines): (u16, bool),
        address: u64,
        value: u64,
    ) -> BTreeSet<Sent> {
        // Section 5.1.4: the old format is blocked, because `GSTS_REG.CFIS` is 0.
        let has_index = bit(address, 4);
        // Table 13 (SHV).
        let is_split = bit(address, 3);
        // Table 14.
        let has_reserved = is_split && value >> 16 != 0;
        if !has_index || has_reserved {
            return BTreeSet::from([Sent::Blocked]);
        }
        let handle = address >> 5 & 0x7fff | (address >> 2 & 1) << 15;
        let index = if is_split { handle + value } else { handle };
        let sent = |interrupt| match interrupt {
            Interrupt::Blocked => Sent::Blocked,
            Interrupt::BlockedInSilence => Sent::BlockedInSilence,
            Interrupt::Broken(problem) => Sent::Broken(problem),
            // An interrupt controller reports its lines in this way.
            Interrupt::Arrives {
                stays_active: true, ..
            } if !has_lines => Sent::Broken("a message waits for an answer to its device"),
            Interrupt::Arrives {
                vector, processor, ..
            } => Sent::Interrupt { vector, processor },
        };
        let all = self.interrupt(copies, place, index);
        all.into_iter().map(sent).collect()
    }

    /// Section 5.1.5.1. The register and the entry must agree.
    fn line(&mut self, copies: &Copies, place: u16, register: u64) -> BTreeSet<Sent> {
        let broken = |problem| BTreeSet::from([Sent::Broken(problem)]);
        if !bit(register, 48) {
            return broken("a register of an interrupt controller has the old format");
        }
        // Bits 47:17, and bits 10:8, which would set SHV.
        if register & 0xffff_fffe_0700 != 0 {
            return broken("a register of an interrupt controller has a reserved bit");
        }
        if bit(register, 16) {
            return broken("the line is masked");
        }
        let index = register >> 49 | (register >> 11 & 1) << 15;
        let (own_vector, is_level) = (register & 0xff, bit(register, 15));
        let sent = |interrupt| match interrupt {
            Interrupt::Blocked => Sent::Blocked,
            Interrupt::BlockedInSilence => Sent::BlockedInSilence,
            Interrupt::Broken(problem) => Sent::Broken(problem),
            Interrupt::Arrives { stays_active, .. } if stays_active != is_level => {
                Sent::Broken("the register and the entry disagree about the mode")
            }
            Interrupt::Arrives { vector, .. } if is_level && vector != own_vector => {
                Sent::Broken("the end of the interrupt does not reach the controller")
            }
            Interrupt::Arrives {
                vector, processor, ..
            } => Sent::Interrupt { vector, processor },
        };
        let all = self.interrupt(copies, place, index);
        all.into_iter().map(sent).collect()
    }
}

impl Command {
    /// Table 17: a context entry is remembered with the place and the domain. Section 6.2.2:
    /// one that is missing has the domain 0.
    fn names_context(self, place: u16, [low, high]: [u64; 2]) -> bool {
        let own = if bit(low, 0) { low_16(high >> 8) } else { 0 };
        match self {
            Self::ForgetContexts(Reach::All) => true,
            Self::ForgetContexts(Reach::Domain(domain)) => domain == own,
            Self::ForgetContexts(Reach::Device {
                domain,
                place: named,
                mask,
            }) => domain == own && place | mask == named | mask,
            _ => false,
        }
    }

    /// Section 6.5.2.3: an entry that leads to a table is forgotten with every Page that it
    /// controls, unless the hint says that none has changed.
    fn names_table(self, key: Key) -> bool {
        let shift = 9 * (key.level - 1);
        let first_page = key.prefix << shift;
        let last_page = first_page | ((1 << shift) - 1);
        match self {
            Self::ForgetPages { reach, .. } => match reach {
                Reach::All => true,
                Reach::Domain(domain) => domain == key.domain,
                Reach::Pages {
                    domain,
                    first,
                    last,
                    keeps_tables,
                } => {
                    domain == key.domain
                        && !keeps_tables
                        && first <= last_page
                        && first_page <= last
                }
                Reach::Device { .. } => false,
            },
            _ => false,
        }
    }

    fn names_page(self, own: u16, page: u64) -> bool {
        match self {
            Self::ForgetPages { reach, .. } => match reach {
                Reach::All => true,
                Reach::Domain(domain) => domain == own,
                Reach::Pages {
                    domain,
                    first,
                    last,
                    ..
                } => domain == own && (first..=last).contains(&page),
                Reach::Device { .. } => false,
            },
            _ => false,
        }
    }

    fn names_interrupt(self, index: u64) -> bool {
        matches!(self, Self::ForgetInterrupts { first, last } if (first..=last).contains(&index))
    }

    /// Section 6.5.4. An IOMMU with a version above 1 always waits, but not every one has that.
    fn waits_for(self, access: Access) -> bool {
        let waits = match self {
            Self::ForgetPages {
                waits_for_reads,
                waits_for_writes,
                ..
            } => {
                if access.is_write {
                    waits_for_writes
                } else {
                    waits_for_reads
                }
            }
            _ => false,
        };
        waits && self.names_page(access.domain, access.address >> 12)
    }
}

/// Reads a command of 128 bits (section 6.5.2). "Software must program the reserved fields in
/// the descriptors as zero."
fn decode([low, high]: [u64; 2]) -> Result<Command, &'static str> {
    let is_clear = |word: u64, last: u32, first: u32| {
        if field(word, last, first) == 0 {
            Ok(())
        } else {
            Err(RESERVED)
        }
    };
    let domain = low_16(low >> 16);
    match low & 0xf | field(low, 11, 9) << 4 {
        1 => {
            is_clear(low, 8, 6)?;
            is_clear(low, 15, 12)?;
            is_clear(low, 63, 50)?;
            is_clear(high, 63, 0)?;
            // Table 21.
            let mask = [0, 0b100, 0b110, 0b111][usize::from(low_16(field(low, 49, 48)))];
            Ok(Command::ForgetContexts(match field(low, 5, 4) {
                1 => Reach::All,
                2 => Reach::Domain(domain),
                3 => Reach::Device {
                    domain,
                    place: low_16(low >> 32),
                    mask,
                },
                _ => return Err("a command names nothing"),
            }))
        }
        2 => {
            is_clear(low, 8, 8)?;
            is_clear(low, 15, 12)?;
            is_clear(low, 63, 32)?;
            is_clear(high, 11, 7)?;
            let mask = field(high, 5, 0);
            let reach = match field(low, 5, 4) {
                1 => Reach::All,
                2 => Reach::Domain(domain),
                3 if mask > 9 => return Err("not every IOMMU has so large a mask (MAMV)"),
                3 => {
                    let inside = (1 << mask) - 1;
                    Reach::Pages {
                        domain,
                        first: high >> 12 & !inside,
                        last: high >> 12 | inside,
                        keeps_tables: bit(high, 6),
                    }
                }
                _ => return Err("a command names nothing"),
            };
            Ok(Command::ForgetPages {
                reach,
                waits_for_writes: bit(low, 6),
                waits_for_reads: bit(low, 7),
            })
        }
        4 => {
            is_clear(low, 8, 5)?;
            is_clear(low, 26, 12)?;
            is_clear(low, 63, 48)?;
            is_clear(high, 63, 0)?;
            let inside = (1 << field(low, 31, 27)) - 1;
            let index = field(low, 47, 32);
            Ok(if bit(low, 4) {
                Command::ForgetInterrupts {
                    first: index & !inside,
                    last: index | inside,
                }
            } else {
                Command::ForgetInterrupts {
                    first: 0,
                    last: u64::MAX,
                }
            })
        }
        5 => {
            // Bit 7 (PD) is reserved without page requests.
            is_clear(low, 8, 7)?;
            is_clear(low, 31, 12)?;
            is_clear(high, 1, 0)?;
            if !bit(low, 5) {
                return Err("nobody would notice that this wait is over");
            }
            Ok(Command::Wait)
        }
        3 => Err("no device has a cache that this command could clear"),
        _ => Err("there is no such command"),
    }
}

/// Reads a context entry (section 9.3).
fn read_context([low, high]: [u64; 2], unit: &Unit) -> Result<Context, &'static str> {
    let is_silent = bit(low, 1);
    if !bit(low, 0) {
        return Ok(Context::Missing { is_silent });
    }
    if field(low, 11, 4) != 0 || low >> PHYSICAL_BITS != 0 {
        return Err("a context entry has a reserved bit");
    }
    if bit(high, 7) || high >> 24 != 0 {
        return Err("a context entry has a reserved bit");
    }
    match field(low, 3, 2) {
        0b00 => {}
        0b01 => return Err("a device may translate addresses by itself (TT)"),
        0b10 => return Err("a device may pass (TT)"),
        _ => return Err("TT is reserved"),
    }
    if high & 0b111 != 0b010 {
        return Err("not every IOMMU has this number of levels (AW)");
    }
    let domain = field(high, 23, 8);
    if domain >= DOMAINS {
        return Err("not every IOMMU has so many domains (ND)");
    }
    if domain == 0 && unit.remembers_missing {
        return Err("the domain 0 stands for entries that are missing (CM)");
    }
    Ok(Context::Tables {
        top: low & ADDRESS,
        domain: low_16(domain),
        is_silent,
    })
}

/// Checks an entry of a table (sections 3.7 and 9.8). Returns whether it leads anywhere.
fn check_entry(word: u64, level: u64, unit: &Unit) -> Result<bool, &'static str> {
    // Without R and W, nothing else counts.
    if word & 0b11 == 0 {
        return Ok(false);
    }
    // Bits 51:HAW. Bits 62 and 61 are "reserved" in one sentence of the manual and "ignored" in
    // another one.
    if field(word, 51, PHYSICAL_BITS) != 0 || field(word, 62, 61) != 0 {
        return Err("an entry of a table has a reserved bit");
    }
    if level != 1 {
        if bit(word, 11) {
            return Err("the entry of a table has a reserved bit (SNP)");
        }
        if bit(word, 7) {
            return Err("not every IOMMU has large Pages (PS)");
        }
        return Ok(true);
    }
    if bit(word, 11) && !unit.controls_snoop {
        return Err("SNP is reserved, because this IOMMU cannot protect the caches");
    }
    // Section 3.15.
    if (MESSAGE_START..=MESSAGE_LAST).contains(&(word & ADDRESS)) {
        return Err("a Page lies where a write is an interrupt");
    }
    Ok(true)
}

/// Reads the entry for an interrupt that this place sends (section 9.9).
fn read_interrupt([low, high]: [u64; 2], place: u16, is_wide: bool) -> Interrupt {
    let blocked = if bit(low, 1) {
        Interrupt::BlockedInSilence
    } else {
        Interrupt::Blocked
    };
    if !bit(low, 0) {
        return blocked;
    }
    if field(high, 63, 20) != 0 || field(low, 31, 24) != 0 || field(low, 14, 12) != 0 {
        return Interrupt::Broken("the entry for an interrupt has a reserved bit");
    }
    if bit(low, 15) {
        return Interrupt::Broken("an interrupt is written to RAM (IM)");
    }
    let number = low >> 32;
    if !is_wide && number & 0xffff_00ff != 0 {
        return Interrupt::Broken("the number of a processor has a reserved bit");
    }
    // `device-spaces.md`: "a device can send only the interrupts that were given to it".
    match (field(high, 19, 18), field(high, 17, 16)) {
        (0b01, 0b00) => {}
        (0b01, _) => return Interrupt::Broken("other functions may send this too (SQ)"),
        (0b00, _) => return Interrupt::Broken("everybody may send this (SVT)"),
        (0b10, _) => return Interrupt::Broken("a whole bus may send this (SVT)"),
        _ => return Interrupt::Broken("SVT is reserved"),
    }
    if low_16(high) != place {
        return blocked;
    }
    // Fixed, or for one of several processors, of which there is one.
    if field(low, 7, 5) > 1 {
        return Interrupt::Broken("this is no normal interrupt (DLM)");
    }
    if bit(low, 2) {
        return Interrupt::Broken("an interrupt goes to a group of processors (DM)");
    }
    Interrupt::Arrives {
        vector: field(low, 23, 16),
        processor: if is_wide { number } else { number >> 8 & 0xff },
        stays_active: bit(low, 4),
    }
}

const fn blocked(is_silent: bool) -> Outcome {
    if is_silent {
        Outcome::BlockedInSilence
    } else {
        Outcome::Blocked
    }
}

const fn bit(word: u64, number: u32) -> bool {
    word >> number & 1 == 1
}

/// Returns the bits `last` to `first`.
const fn field(word: u64, last: u32, first: u32) -> u64 {
    word << (63 - last) >> (63 - last + first)
}

fn low_16(word: u64) -> u16 {
    u16::try_from(word & 0xffff).unwrap()
}

/// Adds something that was read now, unless it is there already with fewer conditions.
fn remember<T: PartialEq>(all: &mut Vec<Known<T>>, value: T, doom: Doom) {
    let is_same = |known: &Known<T>| known.value == value;
    if !all
        .iter()
        .any(|known| is_same(known) && known.doom.is_subset(&doom))
    {
        all.retain(|known| !is_same(known) || !doom.is_subset(&known.doom));
        all.push(Known { value, doom });
    }
}

/// A new command will make the IOMMU forget these.
fn doom<T>(all: &mut [Known<T>], number: usize, names: impl Fn(&T) -> bool) {
    for known in all {
        if names(&known.value) {
            known.doom.insert(number);
        }
    }
}

/// Forgets what is doomed. Reports whether anything is left.
fn retain<T>(all: &mut Vec<Known<T>>) -> bool {
    all.retain(|known| known.doom.is_empty());
    !all.is_empty()
}

/// The addresses that a DeviceSpace accepts have as many bits as the narrowest IOMMU.
#[test]
fn addresses_fit() {
    assert_eq!(DEVICE_END, 1 << 39);
}
