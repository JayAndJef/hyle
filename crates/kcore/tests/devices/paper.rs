//! An IOMMU of AMD on paper, written from the manual 48882, revision 3.10. The numbers of
//! sections and tables below are those of the manual.
//!
//! A real one may forget what it has read at any time, and may carry out commands late. So this
//! one does not answer with one result, but with **every result that the manual allows:**
//!
//! - It remembers all that it has ever read, also entries that are not present, until a command
//!   names them. Next to that, it always reads the RAM again.
//! - A command ends at some time before the next COMPLETION_WAIT ends. Until then, it answers
//!   with what the command names, and also without it. See [`Known::doomed`].
//! - It remembers the accesses that a device has begun, until a command makes the IOMMU wait
//!   for them (section 2.4.11.2).
//!
//! **An IOMMU that remembers missing entries** sets the bit `NpCache`. The manual says that
//! hardware never does, but rule 22 of the invariants promises that the kernel does not rely on
//! it.
//!
//! It has none of the optional features. So bits of an entry that belong to one must be 0.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::numbers::{MESSAGE_LAST, MESSAGE_START, Step};

/// The bits of an entry that hold an address: 12 to 51.
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// What comes of an access to memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    /// Nothing happens in RAM, and the IOMMU writes a report.
    Blocked,
    /// The same, but without a report.
    BlockedInSilence,
    /// It reaches this physical address, through the caches of the processor.
    Reaches(u64),
    /// The same, but the device can ask to go past the caches.
    ReachesPastCaches(u64),
    /// The tables are wrong.
    Broken(&'static str),
}

/// What comes of an interrupt message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sent {
    /// Nothing, and the IOMMU writes a report.
    Blocked,
    /// Nothing, without a report.
    BlockedInSilence,
    /// An interrupt with this vector, for the processor with this number.
    Interrupt { vector: u64, processor: u64 },
    /// The interrupt that calls the firmware (SMI). No entry can stop it.
    Firmware,
    /// The message passes as the device has written it.
    Unchecked,
    /// The tables are wrong.
    Broken(&'static str),
}

/// RAM, as an IOMMU reads it.
pub trait Memory {
    /// Reads 8 bytes. `None` if there is no RAM.
    fn word(&self, at: u64) -> Option<u64>;
}

impl<F: Fn(u64) -> Option<u64>> Memory for F {
    fn word(&self, at: u64) -> Option<u64> {
        self(at)
    }
}

/// Something that the IOMMU remembers.
#[derive(Clone, Debug)]
struct Known<T> {
    value: T,
    /// The last command that makes the IOMMU forget this, by its number since the last wait. It
    /// may not have ended yet. `None` if there is none.
    doomed: Option<usize>,
}

/// Which entry of a table this is: that of a domain, in a table of this level, for the
/// addresses that start with these bits. Where the table lies does not matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Key {
    domain: u16,
    level: u64,
    prefix: u64,
}

impl Key {
    const fn new(domain: u16, level: u64, address: u64) -> Self {
        Self {
            domain,
            level,
            prefix: address >> shift(level),
        }
    }
}

/// An entry of a table, with what the entries above allow together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    word: u64,
    can_read: bool,
    can_write: bool,
}

/// An access that a device has begun.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Access {
    pub place: u16,
    domain: u16,
    /// The address that the device uses.
    pub address: u64,
    pub is_write: bool,
    /// The physical address.
    pub reaches: u64,
}

/// A command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Wait,
    ForgetDevice(u16),
    ForgetPages {
        domain: u16,
        first: u64,
        last: u64,
        /// Also entries that lead to tables.
        with_tables: bool,
    },
    ForgetMessages(u16),
}

/// What an entry of a table says.
enum Meaning {
    Missing,
    Page(u64),
    Table { at: u64, level: u64 },
    Broken(&'static str),
}

/// The IOMMU, with the tables that only it reads.
#[derive(Clone, Debug)]
pub struct Paper {
    /// The entries of devices that are not as the others.
    devices: BTreeMap<u16, [u64; 4]>,
    /// The entry of all others.
    blocked: [u64; 4],
    /// Where the messages of each connection are.
    message_tables: Vec<u64>,
    /// The entries for messages, by their addresses.
    messages: HashMap<u64, u32>,
    /// Tables of memory that do not lie in the RAM of the core.
    own_ram: HashMap<u64, u64>,

    known_devices: BTreeMap<u16, Vec<Known<[u64; 4]>>>,
    known_entries: HashMap<Key, Vec<Known<Entry>>>,
    known_messages: HashMap<(u16, u64), Vec<Known<u32>>>,
    begun: HashMap<Access, Option<usize>>,
    /// The domains that a device has left, or whose tables it has changed, until the IOMMU is
    /// told to forget their translations.
    left: BTreeSet<u16>,
    /// The commands since the last wait.
    commands: Vec<Command>,
    /// What is wrong, apart from an entry.
    problem: Option<&'static str>,
}

impl Paper {
    /// Makes an IOMMU that knows nothing yet. All devices have this entry, and no connection
    /// has a message.
    pub fn new(blocked: [u64; 4], message_tables: Vec<u64>) -> Self {
        let entries = |table: u64| (0..64).map(move |index| (table + 4 * index, 0));
        let messages = message_tables.iter().copied().flat_map(entries).collect();
        Self {
            devices: BTreeMap::new(),
            blocked,
            message_tables,
            messages,
            own_ram: HashMap::new(),
            known_devices: BTreeMap::new(),
            known_entries: HashMap::new(),
            known_messages: HashMap::new(),
            begun: HashMap::new(),
            left: BTreeSet::new(),
            commands: Vec::new(),
            problem: None,
        }
    }

    /// Boot gives a device another entry, before the IOMMU is switched on.
    pub fn boot_device(&mut self, place: u16, entry: [u64; 4]) {
        self.devices.insert(place, entry);
    }

    /// Boot writes to a table outside of the RAM of the core.
    pub fn boot_ram(&mut self, at: u64, word: u64) {
        self.own_ram.insert(at, word);
    }

    /// The same for an empty entry, unless something is there.
    pub fn boot_ram_if_new(&mut self, at: u64) {
        self.own_ram.entry(at).or_insert(0);
    }

    /// Returns what is wrong with the commands or with the tables as a whole.
    pub fn problem(&self) -> Option<&'static str> {
        self.problem
    }

    /// Returns the accesses that can still be on their way.
    pub fn begun(&self) -> impl Iterator<Item = Access> {
        self.begun.keys().copied()
    }

    /// Carries out a step of the kernel.
    pub fn step(&mut self, step: &Step) {
        match *step {
            Step::Message {
                connection,
                index,
                value,
            } => {
                let table = self.message_tables[usize::from(connection)];
                let at = table + 4 * u64::from(index);
                if self.messages.insert(at, value).is_none() {
                    self.problem = Some("a message was written past the end of its table");
                }
            }
            Step::Memory { place, words } => {
                let entry = self.devices.entry(place).or_insert(self.blocked);
                let old = [entry[0], entry[1]];
                entry[..2].copy_from_slice(&words);
                // With V and TV, and a right. In a domain of devices that may do nothing, no
                // translation can be wrong.
                let was_used = old[0] & 0b11 == 0b11 && old[0] >> 61 & 0b11 != 0;
                let key = |[first, second]: [u64; 2]| (first & (ADDRESS | 7 << 9), second & 0xffff);
                if was_used && key(old) != key(words) {
                    self.left.insert(low_16(old[1]));
                }
            }
            Step::Interrupts { place, word } => {
                self.devices.entry(place).or_insert(self.blocked)[2] = word;
            }
            Step::Command(words) => match decode(words) {
                // "Halt command processing" (table 48).
                _ if self.problem.is_some() => {}
                Ok(command) => self.command(command),
                Err(problem) => self.problem = Some(problem),
            },
        }
        if self.has_conflict() {
            self.problem = Some("two devices have the same domain, but different tables");
        }
    }

    fn command(&mut self, command: Command) {
        if command == Command::Wait {
            // Section 2.4.2: "When removing a device from a domain, software must issue
            // INVALIDATE_IOMMU_PAGES for the associated DomainID."
            if !self.left.is_empty() {
                self.problem = Some("a device has left a domain that is not forgotten");
            }
            self.finish_commands();
            return;
        }
        if let Command::ForgetPages {
            domain,
            first: 0,
            last,
            with_tables: true,
        } = command
            && last >> 48 != 0
        {
            self.left.remove(&domain);
        }
        let number = self.commands.len();
        self.commands.push(command);
        for (place, all) in &mut self.known_devices {
            for known in all {
                if command.forgets_device(*place) {
                    known.doomed = Some(number);
                }
            }
        }
        for (key, all) in &mut self.known_entries {
            for known in all {
                if command.forgets_entry(*key, known.value) {
                    known.doomed = Some(number);
                }
            }
        }
        for ((place, _), all) in &mut self.known_messages {
            for known in all {
                if command.forgets_messages(*place) {
                    known.doomed = Some(number);
                }
            }
        }
        for (access, doomed) in &mut self.begun {
            if command.waits_for(*access) {
                *doomed = Some(number);
            }
        }
    }

    /// All commands so far have ended.
    fn finish_commands(&mut self) {
        self.commands.clear();
        self.known_devices.retain(|_, all| retain_known(all));
        self.known_entries.retain(|_, all| retain_known(all));
        self.known_messages.retain(|_, all| retain_known(all));
        self.begun.retain(|_, doomed| doomed.is_none());
    }

    /// Something has been read with the help of things that are doomed by these commands. So
    /// these have not ended yet, and will still make the IOMMU forget what is new, if they name
    /// it. The same goes for later commands that wait for one of them. Returns the last such
    /// command.
    ///
    /// Section 2.4.11.1: before INVALIDATE_IOMMU_PAGES and INVALIDATE_INTERRUPT_TABLE, the
    /// IOMMU ends all INVALIDATE_DEVTAB_ENTRY that came earlier. No other order is promised.
    fn doom(&self, pending: &[usize], names: impl Fn(Command) -> bool) -> Option<usize> {
        let first_device = { pending.iter().copied() }
            .filter(|number| matches!(self.commands[*number], Command::ForgetDevice(_)))
            .min();
        (0..self.commands.len()).rev().find(|number| {
            let command = self.commands[*number];
            let waits = matches!(
                command,
                Command::ForgetPages { .. } | Command::ForgetMessages(_)
            );
            let comes_later = first_device.is_some_and(|first| first < *number);
            (pending.contains(number) || waits && comes_later) && names(command)
        })
    }

    /// Returns every entry that the IOMMU can use for this device now.
    fn device(&mut self, place: u16) -> Vec<Known<[u64; 4]>> {
        let value = *self.devices.get(&place).unwrap_or(&self.blocked);
        let all = self.known_devices.entry(place).or_default();
        remember(all, value, None);
        all.clone()
    }

    /// Table 7: devices with the same domain must have the same tables. Otherwise "the
    /// behavior of the IOMMU is undefined". A device can have an entry that is remembered or
    /// one from RAM.
    fn has_conflict(&self) -> bool {
        let known = { self.known_devices.iter() }
            .flat_map(|(place, all)| all.iter().map(|known| (*place, known.value)));
        let current = self.devices.iter().map(|(place, entry)| (*place, *entry));
        let mut domains: BTreeMap<u64, Vec<(u16, u64)>> = BTreeMap::new();
        for (place, [first, second, ..]) in known.chain(current) {
            // V and TV.
            if first & 0b11 != 0b11 {
                continue;
            }
            let tables = first & (ADDRESS | 7 << 9);
            let users = domains.entry(second & 0xffff).or_default();
            if { users.iter() }.any(|(other, others)| *other != place && *others != tables) {
                return true;
            }
            users.push((place, tables));
        }
        false
    }

    /// A device accesses memory. Returns all that can come of it.
    pub fn access(
        &mut self,
        ram: &dyn Memory,
        place: u16,
        address: u64,
        is_write: bool,
    ) -> BTreeSet<Outcome> {
        let mut outcomes = BTreeSet::new();
        if (MESSAGE_START..=MESSAGE_LAST).contains(&address) {
            // Section 2.1.4.2: such an access never goes to memory. A write is a message, and
            // a read is refused (table 50).
            outcomes.insert(Outcome::Blocked);
            return outcomes;
        }
        for known in self.device(place) {
            self.access_with(ram, &known, (place, address, is_write), &mut outcomes);
        }
        outcomes
    }

    /// The same, with one of the possible entries of the device.
    fn access_with(
        &mut self,
        ram: &dyn Memory,
        device: &Known<[u64; 4]>,
        (place, address, is_write): (u16, u64, bool),
        outcomes: &mut BTreeSet<Outcome>,
    ) {
        let [first, second, ..] = device.value;
        if let Err(problem) = check_device(device.value) {
            outcomes.insert(Outcome::Broken(problem));
            return;
        }
        // Table 8. Without V, all addresses pass. Without TV, "the table walk is terminated".
        if !bit(first, 0) {
            outcomes.insert(Outcome::ReachesPastCaches(address));
            return;
        }
        // Table 7, bit 98 (SA): no reports.
        let blocked = if bit(second, 34) {
            Outcome::BlockedInSilence
        } else {
            Outcome::Blocked
        };
        let is_allowed = bit(first, if is_write { 62 } else { 61 });
        let mode = first >> 9 & 7;
        if !bit(first, 1) || !is_allowed {
            outcomes.insert(blocked);
            return;
        }
        match mode {
            // "Translation disabled."
            0 => {
                outcomes.insert(Outcome::ReachesPastCaches(address));
                return;
            }
            // `HATS` says how many levels an IOMMU reads. Each one reads four.
            5.. => {
                outcomes.insert(Outcome::Broken("not every IOMMU has so many levels"));
                return;
            }
            _ => {}
        }
        if address >> shift(mode + 1) != 0 {
            outcomes.insert(blocked);
            return;
        }
        let domain = low_16(second);
        let mut pending: Vec<usize> = device.doomed.into_iter().collect();
        // For each level: the tables where the search can be, what the entries above allow,
        // and which commands have not ended if it is there.
        let mut ways: [Vec<(u64, Entry, Vec<usize>)>; 5] = Default::default();
        let all = Entry {
            word: 0,
            can_read: true,
            can_write: true,
        };
        let top = usize::try_from(mode).unwrap();
        ways[top].push((first & ADDRESS, all, pending.clone()));
        for level in (1..=mode).rev() {
            let key = Key::new(domain, level, address);
            for (table, above, pending) in
                std::mem::take(&mut ways[usize::try_from(level).unwrap()])
            {
                let at = table + 8 * (address >> shift(level) & 511);
                let Some(word) = self.own_ram.get(&at).copied().or_else(|| ram.word(at)) else {
                    outcomes.insert(Outcome::Broken("a table does not lie in RAM"));
                    continue;
                };
                let value = Entry { word, ..above };
                let doomed = self.doom(&pending, |command| command.forgets_entry(key, value));
                remember(self.known_entries.entry(key).or_default(), value, doomed);
            }
            for known in self.known_entries.get(&key).cloned().unwrap_or_default() {
                let Entry { word, .. } = known.value;
                let below = Entry {
                    word,
                    can_read: known.value.can_read && bit(word, 61),
                    can_write: known.value.can_write && bit(word, 62),
                };
                pending.truncate(usize::from(device.doomed.is_some()));
                pending.extend(known.doomed);
                match read_entry(word, level, address) {
                    Meaning::Missing => {
                        outcomes.insert(blocked);
                    }
                    Meaning::Broken(problem) => {
                        outcomes.insert(Outcome::Broken(problem));
                    }
                    Meaning::Table { at, level } => {
                        let level = usize::try_from(level).unwrap();
                        ways[level].push((at, below, pending.clone()));
                    }
                    Meaning::Page(at) => {
                        let is_allowed = if is_write {
                            below.can_write
                        } else {
                            below.can_read
                        };
                        if !is_allowed {
                            outcomes.insert(blocked);
                            continue;
                        }
                        let access = Access {
                            place,
                            domain,
                            address,
                            is_write,
                            reaches: at,
                        };
                        let doomed = self.doom(&pending, |command| command.waits_for(access));
                        let known = self.begun.entry(access).or_insert(doomed);
                        *known = later(*known, doomed);
                        // Table 17, bit 60 (FC).
                        outcomes.insert(if bit(word, 60) {
                            Outcome::Reaches(at)
                        } else {
                            Outcome::ReachesPastCaches(at)
                        });
                    }
                }
            }
        }
    }

    /// A device writes this value to an address where a write is an interrupt. Returns all
    /// that can come of it.
    pub fn message(
        &mut self,
        ram: &dyn Memory,
        place: u16,
        address: u64,
        value: u64,
    ) -> BTreeSet<Sent> {
        assert!((MESSAGE_START..=MESSAGE_LAST).contains(&address));
        let devices = self.device(place);
        let mut sent = BTreeSet::new();
        for device in devices {
            if let Err(problem) = check_device(device.value) {
                sent.insert(Sent::Broken(problem));
                continue;
            }
            let word = device.value[2];
            // Table 9: without IV, "all interrupts are forwarded without remapping".
            if !bit(word, 0) {
                sent.insert(Sent::Unchecked);
                continue;
            }
            // Bit 133 (IG): no reports.
            let is_silent = bit(word, 5);
            let blocked = if is_silent {
                Sent::BlockedInSilence
            } else {
                Sent::Blocked
            };
            let is_logical = bit(address, 2);
            // Table 19. `check_device` has refused entries that let the other kinds pass.
            match (value >> 8 & 7, word >> 60 & 3) {
                (0 | 1, 0b00) => {
                    sent.insert(blocked);
                }
                (0 | 1, 0b01) => {
                    sent.insert(Sent::Unchecked);
                }
                (0 | 1, _) => self.look_up_message(ram, place, &device, value, &mut sent),
                (2, _) if !is_logical => {
                    sent.insert(Sent::Firmware);
                }
                _ => {
                    sent.insert(blocked);
                }
            }
        }
        sent
    }

    /// Follows figure 14: the lower 11 bits of the value choose the entry.
    fn look_up_message(
        &mut self,
        ram: &dyn Memory,
        place: u16,
        device: &Known<[u64; 4]>,
        value: u64,
        sent: &mut BTreeSet<Sent>,
    ) {
        let word = device.value[2];
        let index = value & 0x7ff;
        let blocked = if bit(word, 5) {
            Sent::BlockedInSilence
        } else {
            Sent::Blocked
        };
        if index >> (word >> 1 & 15) != 0 {
            sent.insert(blocked);
            return;
        }
        let at = (word & 0x000f_ffff_ffff_ffc0) + 4 * index;
        let half = |word: u64| {
            let half = if bit(at, 2) { word >> 32 } else { word };
            u32::try_from(half & 0xffff_ffff).unwrap()
        };
        let read = { self.messages.get(&at).copied() }.or_else(|| ram.word(at & !7).map(half));
        let Some(entry) = read else {
            sent.insert(Sent::Broken("an entry for a message does not lie in RAM"));
            return;
        };
        let pending: Vec<usize> = device.doomed.into_iter().collect();
        let doomed = self.doom(&pending, |command| command.forgets_messages(place));
        let all = self.known_messages.entry((place, index)).or_default();
        remember(all, entry, doomed);
        for known in all {
            sent.insert(read_message(known.value, blocked));
        }
    }
}

impl Command {
    fn forgets_device(self, place: u16) -> bool {
        self == Self::ForgetDevice(place)
    }

    fn forgets_messages(self, place: u16) -> bool {
        self == Self::ForgetMessages(place)
    }

    /// Reports whether the command makes the IOMMU forget this entry. The range must cover all
    /// that the entry stands for.
    ///
    /// Table 36, bit 1: without PDE, "only the cached page translation entries are flushed". A
    /// missing entry above level 1 counts as one that leads to a table here, because the
    /// manual does not say that it is forgotten.
    fn forgets_entry(self, key: Key, entry: Entry) -> bool {
        let Self::ForgetPages {
            domain,
            first,
            last,
            with_tables,
        } = self
        else {
            return false;
        };
        let start = key.prefix << shift(key.level);
        let end = start + ((1 << shift(key.level)) - 1);
        let maps_page = bit(entry.word, 0) && matches!(entry.word >> 9 & 7, 0 | 7);
        domain == key.domain
            && first <= start
            && end <= last
            && (with_tables || maps_page || key.level == 1)
    }

    /// Section 2.4.11.2: which accesses must have arrived before the command counts as done.
    fn waits_for(self, access: Access) -> bool {
        match self {
            Self::ForgetDevice(place) => place == access.place,
            Self::ForgetPages {
                domain,
                first,
                last,
                ..
            } => domain == access.domain && (first..=last).contains(&access.address),
            Self::ForgetMessages(_) | Self::Wait => false,
        }
    }
}

/// Reads a command (section 2.4). "Non-zero reserved bit in a command buffer entry" is an error
/// (table 48).
fn decode([first, second]: [u64; 2]) -> Result<Command, &'static str> {
    const RESERVED: &str = "a command has a reserved bit";
    let is_clear = |word: u64, bits: u64| {
        if word & bits == 0 {
            Ok(())
        } else {
            Err(RESERVED)
        }
    };
    let after_place = 0x0fff_ffff_ffff_0000;
    match first >> 60 {
        1 => {
            is_clear(first, 0x0ff0_0000_0000_0000)?;
            if first & 0b11 == 0 {
                return Err("nobody would notice that this wait is over");
            }
            Ok(Command::Wait)
        }
        2 => {
            is_clear(first, after_place)?;
            is_clear(second, u64::MAX)?;
            Ok(Command::ForgetDevice(low_16(first)))
        }
        3 => {
            // The bits for a process (PASID) must be 0 too, because no entry has GV.
            is_clear(first, 0x0fff_0000_ffff_ffff)?;
            is_clear(second, 0xffc)?;
            let address = second & !0xfff;
            let (first_address, last) = if bit(second, 0) {
                // Table 14: the first bit that is 0, from bit 12 on, gives the size.
                let ones = (address >> 12).trailing_ones();
                if ones >= 52 {
                    return Err("the size of a range is undefined");
                }
                let size_mask = (1_u64 << (12 + ones) << 1).wrapping_sub(1);
                (address & !size_mask, address | size_mask)
            } else {
                (address, address | 0xfff)
            };
            Ok(Command::ForgetPages {
                domain: low_16(first >> 32),
                first: first_address,
                last,
                with_tables: bit(second, 1),
            })
        }
        5 => {
            is_clear(first, after_place)?;
            is_clear(second, u64::MAX)?;
            Ok(Command::ForgetMessages(low_16(first)))
        }
        4 | 6 | 7 | 8 => Err("a command that not every IOMMU has"),
        _ => Err("there is no such command"),
    }
}

/// Checks the entry of a device (table 7): reserved bits, bits of features that this IOMMU does
/// not have, and those that let a device past the tables.
fn check_device([first, second, third, fourth]: [u64; 4]) -> Result<(), &'static str> {
    let has = |word: u64, last: u32, first: u32| word << (63 - last) >> (63 - last + first) != 0;
    if bit(first, 0) {
        // Bits 6:2 and 63 are reserved, 8:7 is HAD, and 60:52 belong to PPR and guests.
        if has(first, 8, 2) || has(first, 60, 52) || bit(first, 63) {
            return Err("the entry of a device has a reserved bit");
        }
        // 95:80 and 127:107 belong to guests, and 106 is SATS.
        if has(second, 31, 16) || has(second, 63, 42) {
            return Err("the entry of a device has a reserved bit");
        }
        if bit(second, 32) {
            return Err("a device may translate addresses by itself (I)");
        }
        // Bits 100:99 (IoCtl). 00 blocks, and 10 translates.
        if bit(second, 35) {
            return Err("a device may reach ports (IoCtl)");
        }
        if bit(second, 38) {
            return Err("the tables are read past the caches (SD)");
        }
        if bit(second, 39) {
            return Err("a device may pass at some addresses (EX)");
        }
        // Bits 105:104 (SysMgt). `device-spaces.md` says of interrupts on lines that they "work
        // as before", and that "a device can still raise a line". Only 10 lets INTx messages
        // pass, and no other messages of the system.
        match second >> 40 & 3 {
            0b10 => {}
            0b01 => return Err("a device may send messages of the system (SysMgt)"),
            _ => return Err("a device cannot raise its line any more (SysMgt)"),
        }
    }
    if bit(third, 0) {
        // Bits 181:180 are reserved, 183:182 belong to guests, and 187 is HPTMode.
        if has(third, 55, 52) || bit(third, 59) || fourth != 0 {
            return Err("the entry of a device has a reserved bit");
        }
        // Table 10: INIT, ExtInt, NMI, LINT0 and LINT1.
        if has(third, 58, 56) || has(third, 63, 62) {
            return Err("a device may send interrupts that nobody has given to it");
        }
        match third >> 60 & 3 {
            0b11 => return Err("`IntCtl` is reserved"),
            0b10 if third >> 1 & 15 > 11 => return Err("`IntTabLen` is reserved"),
            0b10 if bit(third, 6) => {
                return Err("a table for messages is not at a multiple of 128");
            }
            _ => {}
        }
    }
    Ok(())
}

/// Reads an entry of a table (section 2.2.3, tables 16 to 18).
fn read_entry(word: u64, level: u64, address: u64) -> Meaning {
    if !bit(word, 0) {
        return Meaning::Missing;
    }
    let next = word >> 9 & 7;
    let at = word & ADDRESS;
    if matches!(next, 0 | 7) {
        // Bits 58:57 are for a feature that this IOMMU does not have.
        if word >> 52 & 0x7f != 0 {
            return Meaning::Broken("the entry of a Page has a reserved bit");
        }
        let normal = shift(level);
        let size = if next == 0 {
            normal
        } else {
            u64::from((at >> 12).trailing_ones()) + 13
        };
        let is_size_right = next == 0 || (normal < size && size < shift(level + 1));
        let inside = (1 << size) - 1;
        // With `next` = 7, the lower bits of the address give the size.
        let start = if next == 0 { at } else { at & !inside };
        if !is_size_right || start & inside != 0 {
            return Meaning::Broken("the size of a Page does not fit");
        }
        return Meaning::Page(start | address & inside);
    }
    if word >> 52 & 0x1ff != 0 {
        return Meaning::Broken("the entry of a table has a reserved bit");
    }
    if next >= level {
        return Meaning::Broken("an entry names a level that is not below its own");
    }
    // The bits of the levels between them must be 0.
    let skipped = address & ((1 << shift(level)) - 1) & !((1 << shift(next + 1)) - 1);
    if skipped != 0 {
        return Meaning::Missing;
    }
    Meaning::Table { at, level: next }
}

/// Reads the entry of a message (table 20).
fn read_message(entry: u32, blocked: Sent) -> Sent {
    let entry = u64::from(entry);
    if !bit(entry, 0) {
        // Bit 1 (SupIOPF): no reports.
        return if bit(entry, 1) {
            Sent::BlockedInSilence
        } else {
            blocked
        };
    }
    if entry >> 24 != 0 || bit(entry, 7) || entry >> 2 & 7 > 1 {
        return Sent::Broken("the entry of a message has a reserved bit");
    }
    if bit(entry, 6) {
        return Sent::Broken("a message goes to a group of processors");
    }
    if bit(entry, 5) {
        return Sent::Broken("a message waits for an answer to its device");
    }
    Sent::Interrupt {
        vector: entry >> 16,
        processor: entry >> 8 & 0xff,
    }
}

/// The first bit of an address that chooses an entry in a table of this level (table 15).
const fn shift(level: u64) -> u64 {
    12 + 9 * (level - 1)
}

const fn bit(word: u64, number: u32) -> bool {
    word >> number & 1 == 1
}

fn low_16(word: u64) -> u16 {
    u16::try_from(word & 0xffff).unwrap()
}

/// `None` stands for never.
fn later(one: Option<usize>, other: Option<usize>) -> Option<usize> {
    Some(one?.max(other?))
}

/// Adds something that was read at this moment.
fn remember<T: PartialEq>(all: &mut Vec<Known<T>>, value: T, doomed: Option<usize>) {
    match all.iter_mut().find(|known| known.value == value) {
        Some(known) => known.doomed = later(known.doomed, doomed),
        None => all.push(Known { value, doomed }),
    }
}

/// Forgets what is doomed. Reports whether anything is left.
fn retain_known<T>(all: &mut Vec<Known<T>>) -> bool {
    all.retain(|known| known.doomed.is_none());
    !all.is_empty()
}
