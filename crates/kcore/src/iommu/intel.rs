//! The numbers that an IOMMU of Intel reads and writes, and the order in which it must get
//! them.
//!
//! Nothing here reads or writes RAM or a register. The `kernel` crate carries out each
//! [`Step`] of a [`Round`], and so can a test. The numbers come from Intel's manual about
//! these IOMMUs (D51397, revision 5.20), and the comments name its sections.
//!
//! All IOMMUs of a computer share these tables:
//!
//! | Table | Size | Entries |
//! |---|---|---|
//! | Root table | 4 KiB | 256 of 16 bytes, one for each bus. Each leads to a table of devices |
//! | Tables of devices ("context tables"), one after the other | 256 times 4 KiB | 256 of 16 bytes, one for each device of the bus |
//! | Table of interrupts | 4 KiB | 256 of 16 bytes |
//!
//! Each IOMMU has its own list of commands, and reports in registers.
//!
//! **Entries of the table of interrupts:** 0 to 47 are for the messages 128 to 175, and 48 to
//! 175 for the lines 0 to 127. Each names the only place that can use it.
//!
//! An entry of a device names a **domain:** a number under which the IOMMU remembers
//! translations. Two devices with the same domain must have the same page tables.
//!
//! | Domain | Devices |
//! |---|---|
//! | 1 to 64 | The one of connection 0 to 63 |
//! | 65 to 80 | Those that reach only the areas of the firmware. Devices with the same areas share one |
//!
//! **Many of these IOMMUs read their tables past the processor's caches.** Then a change
//! counts only after the kernel has written that part of the cache back to RAM. Each
//! [`Step::Flush`] names such a part. In a virtual machine nobody notices if one is missing.

use super::areas::{AreaFormat, AreaSets, MAX_SETS};
use super::reports::{Report, Request};
use super::{CONNECTIONS, DeviceEntry, IommuWork, Unusable};
use crate::acpi::{Controllers, Line};
use crate::addr::PhysAddr;
use crate::device::Interrupt;
use crate::machine::DeviceFormat;

/// The first domain of devices that reach only areas of the firmware.
const FIRST_AREAS: u64 = 65;

/// How many domains the kernel uses, with number 0. That one means "not present" for some
/// IOMMUs (section 9.3), so the kernel leaves it out.
const DOMAINS: u64 = 81;

/// How the entries of page tables look that an IOMMU of Intel reads (section 9.8).
///
/// Bit 11 (`SNP`) makes all accesses to a Page go through the processor's caches. It exists
/// only in an IOMMU with "Snoop Control". Nobody can connect a device behind another one.
///
/// The bits 52 and 53 of an entry that leads to a table hold the level of that table. The
/// IOMMU ignores them (tables 42, 44 and 46), but the core checks them (rule 19).
pub const TABLES: DeviceFormat = DeviceFormat {
    tables: [0b11 | 1 << 52, 0b11 | 2 << 52, 0b11 | 3 << 52],
    page: 1 << 11,
    read: 1,
    write: 1 << 1,
};

/// The same for areas of the firmware, but without the bit `SNP`, because the devices can be
/// behind any IOMMU. The kernel never touches these areas, so nothing old can be in a cache.
///
/// Bit 7 stands for an entry of level 2 that maps 2 MiB directly.
pub const AREAS: AreaFormat = AreaFormat {
    entries: DeviceFormat { page: 0, ..TABLES },
    large: 1 << 7,
    largest: 21,
};

/// The address to which a device writes to send an interrupt (section 5.1.2.2). Bit 4 says
/// that the interrupt goes through the table. With bit 3, the value that the device writes is
/// added to the number of the entry in the address, which is 0 here.
pub const MESSAGE_ADDRESS: u64 = 0xfee0_0018;

/// How many bytes the tables of devices have together.
pub const DEVICE_TABLES_SIZE: u64 = 1 << 20;

/// How many entries the table of interrupts has.
pub const INTERRUPTS: u16 = 256;

/// The entry for line 0. Those of the other lines follow.
const FIRST_LINE: u16 = 48;

/// How many entries of 16 bytes the list of commands has.
pub const LIST_LENGTH: usize = 256;

/// The most registers that the kernel needs, in bytes: up to the end of the last register for
/// a report (`FRO` and `NFR` in section 11.4.2).
pub const MOST_REGISTERS: u64 = 5 * 4096;

/// What an IOMMU can do, by its two registers for that.
///
/// # Examples
/// The one of a laptop, which lies behind 4 KiB of registers and has no Snoop Control:
///
/// ```
/// use kcore::iommu::intel::{Abilities, Needs};
///
/// let graphics = Abilities::new(0x01c0_000c_4066_0462, 0x019e_2ff0_505e);
/// let needs = Needs { registers: 4096, has_large_entries: true, end_of_areas: 1 << 31 };
/// assert!(graphics.check(&needs).is_ok());
/// assert!(!graphics.can_force_caches() && !graphics.reads_caches());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Abilities {
    /// The first register (`CAP_REG`, section 11.4.2).
    basic: u64,
    /// The second one (`ECAP_REG`, section 11.4.3).
    extended: u64,
}

/// What the kernel needs from an IOMMU besides what it always needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Needs {
    /// How many bytes of registers the kernel can reach.
    pub registers: u64,
    /// Whether the tables for areas have [large entries](AreaSets::has_large_entries).
    pub has_large_entries: bool,
    /// The end of the last area that the firmware needs, or 0.
    pub end_of_areas: u64,
}

impl Abilities {
    /// Takes the values of both registers.
    #[must_use]
    pub const fn new(basic: u64, extended: u64) -> Self {
        Self { basic, extended }
    }

    /// Returns the bits `first` to `last` of the first register.
    const fn basic(&self, first: u32, last: u32) -> u64 {
        bits(self.basic, first, last)
    }

    /// Returns the bits `first` to `last` of the second register.
    const fn extended(&self, first: u32, last: u32) -> u64 {
        bits(self.extended, first, last)
    }

    /// Checks whether the kernel can use this IOMMU.
    ///
    /// # Errors
    /// - `NoTranslation` if it does not read tables with four levels (`SAGAW`).
    /// - `ShortAddresses` if it does not accept all addresses below 2^39, or not those of an
    ///   area (`MGAW`).
    /// - `NoInterrupts` if it cannot limit interrupts (`IR`), and `OldInterrupts` if it
    ///   cannot send them to an x2APIC (`EIM`).
    /// - `NoCommands` if it reads no commands from RAM (`QI`).
    /// - `CannotWait` if it cannot wait for the reads and writes of devices (`DRD`, `DWD`).
    /// - `FewDomains` if it has not enough numbers for domains (`ND`).
    /// - `LargeAreas` if it needs large entries, but cannot read them (`SSLPS`).
    /// - `WrongUnit` if there are registers that the kernel cannot reach.
    pub fn check(&self, needs: &Needs) -> Result<(), Unusable> {
        let end_of_addresses = 1_u64.wrapping_shl(self.address_bits());
        let domains = 16_u64.wrapping_shl(u32::from(low_byte(self.basic(0, 2))).wrapping_mul(2));
        let reports = u64::try_from(self.reports()).unwrap_or(u64::MAX);
        let end_of_reports = self
            .first_report()
            .saturating_add(reports.saturating_mul(16));
        let end_of_commands = self.last_command_register().saturating_add(8);
        let end_of_registers = end_of_reports.max(end_of_commands);
        let checks = [
            (self.basic(10, 10) == 1, Unusable::NoTranslation),
            (
                end_of_addresses >= super::DEVICE_END.max(needs.end_of_areas),
                Unusable::ShortAddresses,
            ),
            (self.extended(3, 3) == 1, Unusable::NoInterrupts),
            (self.extended(4, 4) == 1, Unusable::OldInterrupts),
            (self.extended(1, 1) == 1, Unusable::NoCommands),
            (self.basic(54, 55) == 0b11, Unusable::CannotWait),
            (domains >= DOMAINS, Unusable::FewDomains),
            (
                !needs.has_large_entries || self.basic(34, 34) == 1,
                Unusable::LargeAreas,
            ),
            (end_of_registers <= needs.registers, Unusable::WrongUnit),
        ];
        for (is_right, reason) in checks {
            if !is_right {
                return Err(reason);
            }
        }
        Ok(())
    }

    /// Returns how many bits an address of a device can have (`MGAW` plus 1), at most 57.
    fn address_bits(&self) -> u32 {
        u32::from(low_byte(self.basic(16, 21)))
            .saturating_add(1)
            .min(57)
    }

    /// Reports whether it can force the accesses of devices through the processor's caches
    /// ("Snoop Control", `SC`).
    #[must_use]
    pub const fn can_force_caches(&self) -> bool {
        self.extended(7, 7) == 1
    }

    /// Reports whether it looks into these caches when it reads its tables (`C`). It always
    /// does for commands, and for the counter that it writes (section 6.5.2).
    #[must_use]
    pub const fn reads_caches(&self) -> bool {
        self.extended(0, 0) == 1
    }

    /// Reports whether it has regions of RAM that the firmware can protect (`PLMR`, `PHMR`).
    #[must_use]
    pub const fn has_protected_regions(&self) -> bool {
        self.basic(5, 6) != 0
    }

    /// Returns where the registers for reports are, by the distance from the first register
    /// (`FRO`). Each has 16 bytes.
    #[must_use]
    pub const fn first_report(&self) -> u64 {
        self.basic(24, 33).wrapping_mul(16)
    }

    /// Returns how many of them there are, from 1 to 256 (`NFR` plus 1).
    #[must_use]
    pub fn reports(&self) -> usize {
        usize::from(low_byte(self.basic(40, 47))).saturating_add(1)
    }

    /// Returns where the register is with which the firmware can have started to forget
    /// translations (`IOTLB_REG`, section 11.4.6.3). The kernel only waits until that is over.
    #[must_use]
    pub const fn last_command_register(&self) -> u64 {
        self.extended(8, 17).wrapping_mul(16).wrapping_add(8)
    }
}

/// Returns the bits `first` to `last` of a register.
const fn bits(register: u64, first: u32, last: u32) -> u64 {
    let count = last.wrapping_sub(first).wrapping_add(1);
    register.wrapping_shr(first) & 1_u64.wrapping_shl(count).wrapping_sub(1)
}

/// Returns the lowest 8 bits.
const fn low_byte(value: u64) -> u8 {
    let [low, ..] = value.to_le_bytes();
    low
}

/// Returns the register with the address of the root table (`RTADDR_REG`, section 11.4.5).
/// The bits 10 and 11 choose the kind of tables that this module describes.
#[must_use]
pub const fn root_register(root: PhysAddr) -> u64 {
    root.raw()
}

/// Returns the register with the address of the table of interrupts (`IRTA_REG`, section
/// 11.4.10). Bit 11 says that the processor has an x2APIC, and the lowest bits that there
/// are 2^8 entries.
#[must_use]
pub const fn interrupts_register(table: PhysAddr) -> u64 {
    table.raw() | 1 << 11 | 7
}

/// Returns the register with the address of the list of commands (`IQA_REG`, section
/// 11.4.9.3). The other bits are 0 for 256 commands of 16 bytes.
#[must_use]
pub const fn list_register(list: PhysAddr) -> u64 {
    list.raw()
}

/// Returns entry `bus` of the root table (section 9.1). `devices` is where the tables of
/// devices start.
#[must_use]
pub fn root_entry(devices: PhysAddr, bus: u8) -> [u64; 2] {
    let table = devices.plus(u64::from(bus).wrapping_mul(4096));
    [table.raw() | 1, 0]
}

/// Returns the entry of a device that reaches the tables under `top` (section 9.3).
///
/// The bits 2 and 3 of the first word are 0: the IOMMU translates ordinary accesses, and
/// refuses those of devices that translate addresses themselves. The value 2 in the second
/// word stands for four levels of tables.
const fn entry(top: PhysAddr, domain: u64) -> [u64; 2] {
    [top.raw() | 1, domain.wrapping_shl(8) | 2]
}

/// The entry of a device that is blocked. Whoever gives this place reaches nothing.
const BLOCKED: [u64; 2] = [0, 0];

/// Returns the entry for a device in one of the two states that can change.
#[must_use]
pub fn device(state: DeviceEntry) -> [u64; 2] {
    match state {
        DeviceEntry::Blocked => BLOCKED,
        DeviceEntry::Connected { top, connection } => entry(top, domain(connection)),
    }
}

/// Returns the entry for the device at a place, before any device is connected. `tops` has
/// the top table for each set of areas.
#[must_use]
pub fn first_device(sets: &AreaSets, tops: &[PhysAddr; MAX_SETS], place: u16) -> [u64; 2] {
    let Some(set) = sets.of(place) else {
        return BLOCKED;
    };
    let domain = FIRST_AREAS.saturating_add(u64::from(set));
    match tops.get(usize::from(set)) {
        Some(top) => entry(*top, domain),
        None => BLOCKED,
    }
}

/// Returns the domain of a connection.
fn domain(connection: u8) -> u64 {
    u64::from(connection).saturating_add(1)
}

/// Returns an entry of the table of interrupts (section 9.9): the processor with the number
/// `processor` gets the interrupt `vector`, but only if the device at `place` sends it.
fn interrupt(processor: u8, vector: u8, stays_active: bool, place: u16) -> [u64; 2] {
    let mode = u64::from(stays_active) << 4;
    [
        1 | mode | u64::from(vector) << 16 | u64::from(processor) << 32,
        // The IOMMU compares all 16 bits of the place (`SVT` is 1, `SQ` is 0).
        u64::from(place) | 1 << 18,
    ]
}

/// The first entries of the table of interrupts. All messages are blocked, and each line
/// works. The interrupt controllers keep the lines off that nobody uses.
#[derive(Clone, Copy, Debug)]
pub struct FirstInterrupts<'a> {
    /// Which interrupt has which line.
    pub wiring: &'a Controllers,
    /// The places of the interrupt controllers, as in
    /// [`Description`](super::dmar::Description).
    pub places: &'a [Option<(u8, u16)>; Controllers::MAX],
    /// The number of the processor that gets all interrupts.
    pub processor: u8,
    /// The vector of interrupt 0. Those of the others follow.
    pub first_vector: u8,
}

impl FirstInterrupts<'_> {
    /// Returns the entry with this index.
    #[must_use]
    pub fn of(&self, index: u16) -> [u64; 2] {
        self.line(index).unwrap_or(BLOCKED)
    }

    /// Returns the entry for a line, or `None` if there is no such line.
    fn line(&self, index: u16) -> Option<[u64; 2]> {
        let number = u8::try_from(index.checked_sub(FIRST_LINE)?).ok()?;
        let line = self.wiring.line(Interrupt::new(u64::from(number)).ok()?)?;
        let controller = self.wiring.number(line.controller)?;
        let vector = self.first_vector.checked_add(number)?;
        for (other, place) in self.places.iter().flatten() {
            if *other == controller {
                let stays_active = line.stays_active;
                return Some(interrupt(self.processor, vector, stays_active, *place));
            }
        }
        None
    }
}

/// Returns the lower and the upper half of what an interrupt controller must hold for a line,
/// so that its interrupt goes through the table (section 5.1.5.1). The line is switched on.
///
/// The vector and the mode must be the same as in the entry of the table. The controller uses
/// them to notice that the processor has finished an interrupt. `vector` is that of the
/// interrupt with this number, which must be below 128.
#[must_use]
pub fn line_register(line: &Line, number: u8, vector: u8) -> [u32; 2] {
    let index = u32::from(FIRST_LINE).saturating_add(u32::from(number));
    let low =
        u32::from(vector) | u32::from(line.active_low) << 13 | u32::from(line.stays_active) << 15;
    [low, index.wrapping_shl(17) | 1 << 16]
}

/// The command to forget all entries of devices (section 6.5.2.1).
const FORGET_DEVICES: [u64; 2] = [1 | 1 << 4, 0];

/// The command to forget all translations, and to wait for the reads and writes of all
/// devices (section 6.5.2.3).
const FORGET_TRANSLATIONS: [u64; 2] = [2 | 1 << 4 | DRAIN, 0];

/// The command to forget all entries of the table of interrupts, and to wait for interrupts
/// that are on their way (section 6.5.2.8).
const FORGET_INTERRUPTS: [u64; 2] = [4, 0];

/// The bits of a command for reads and writes that devices have begun (section 6.5.4).
const DRAIN: u64 = 1 << 6 | 1 << 7;

/// The commands to forget everything, in this order. The kernel gives them before it switches
/// an IOMMU on.
pub const FORGET_ALL: [[u64; 2]; 3] = [FORGET_DEVICES, FORGET_TRANSLATIONS, FORGET_INTERRUPTS];

/// The command to forget all translations of a domain, and to wait for its reads and writes.
const fn forget_domain(domain: u64) -> [u64; 2] {
    [2 | 2 << 4 | DRAIN | domain.wrapping_shl(16), 0]
}

/// The command after which the IOMMU writes the 4 bytes `count` to the address `counter`, as
/// soon as it has carried out all commands before it, and nothing is on its way any more that
/// used something old (section 6.5.2.9).
#[must_use]
pub fn wait(counter: PhysAddr, count: u32) -> [u64; 2] {
    [5 | 1 << 5 | u64::from(count) << 32, counter.raw()]
}

/// Reads a register for reports (section 11.4.7.6). Returns `None` if there is no report in
/// it.
#[must_use]
pub fn read_report(words: [u64; 2]) -> Option<Report> {
    let [address, details] = words;
    if details & 1 << 63 == 0 {
        return None;
    }
    let [low, high, ..] = details.to_le_bytes();
    let place = u16::from_le_bytes([low, high]);
    let page = address & !0xfff;
    let code = low_byte(bits(details, 32, 39));
    let is_read = details & 1 << 62 != 0;
    let access = if is_read {
        Request::Read(page)
    } else {
        Request::Write(page)
    };
    let blocked = |what| Report::Blocked { place, what };
    Some(match code {
        // Nothing is there for this place, the address is too high, or the device may not do
        // this (section 7.1.3). The last one is a device that translates addresses itself.
        1 | 2 | 4..=6 | 0xd => blocked(access),
        // An entry makes no sense.
        3 | 0xa..=0xc | 0xe | 0x24 => Report::WrongEntry { place },
        7..=9 | 0x23 => Report::UnreadableTable { place },
        // An interrupt in the old format, with a number that does not exist, or with one that
        // belongs to another place (section 5.1.4.1).
        0x20..=0x22 | 0x25 | 0x26 | 0x29 => blocked(Request::Interrupt),
        _ => Report::Unknown { code },
    })
}

/// Where the IOMMUs find what the kernel has made for them, and what the processor expects.
#[derive(Clone, Copy, Debug)]
pub struct Addresses {
    /// The tables of devices, one after the other, for each bus.
    pub devices: PhysAddr,
    /// The table of interrupts.
    pub interrupts: PhysAddr,
    /// The 4 bytes into which this IOMMU writes that it is ready, at a multiple of 4.
    pub counter: PhysAddr,
    /// What it writes there at the end of the round. It must differ from what is there.
    pub count: u32,
    /// Whether one of the IOMMUs reads its tables past the processor's caches.
    pub reads_past_caches: bool,
    /// The number of the processor that gets the interrupts, at most 254.
    pub processor: u8,
    /// The vector for the first number for messages. Those of the others follow. It is at
    /// most 208.
    pub first_vector: u8,
}

/// One thing to do for the IOMMUs, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Write an entry of a table: 16 bytes, which the IOMMU must see all at once (sections
    /// 6.2.2.1 and 9.9).
    Write {
        /// Where the entry is: at a multiple of 16.
        at: PhysAddr,
        /// What it gets.
        words: [u64; 2],
    },
    /// Write the part of the processor's cache with this address back to RAM.
    Flush {
        /// The address.
        at: PhysAddr,
    },
    /// Give this command to the IOMMU. All steps before it must be done when it starts.
    Command([u64; 2]),
}

/// A part of a round. The parts come one after the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// Interrupts whose owner has changed.
    Messages,
    /// Entries of devices, first of those that become blocked.
    Devices,
    /// The command to forget the entries of devices, if any has changed.
    ForgetDevices,
    /// The commands to forget translations.
    ForgetTranslations,
    /// The command to forget interrupts, if any has changed.
    ForgetInterrupts,
    /// The command after which the round is over.
    Wait,
    /// Nothing is left.
    Over,
}

/// All steps that tell one IOMMU what has changed, in the right order.
///
/// 1. The new state is written into the tables. An entry changes with one write, so there is
///    no moment at which it is wrong.
/// 2. If an IOMMU reads past the caches, each entry is written back to RAM at once.
/// 3. The IOMMU forgets the old state: first the entries of devices, and then translations,
///    as section 6.5.2.1 asks.
/// 4. The kernel waits until the IOMMU has written the new count.
///
/// If the entry of a device has changed, the IOMMU forgets all entries and translations. That
/// is rare, and otherwise the kernel would have to know the old domain. If only page tables
/// have changed, it forgets the translations of the connections alone.
///
/// **With several IOMMUs,** the kernel makes a round for each, with its own counter. The
/// tables belong to all of them, so from the second one on, only the commands count. The
/// kernel must wait for all of them.
///
/// A round has at most 66 commands: 64 for domains, one for interrupts, and one to wait. The
/// list has room for 255.
#[derive(Clone, Copy, Debug)]
pub struct Round<'a> {
    /// What has changed.
    work: &'a IommuWork,
    /// Where everything is.
    addresses: &'a Addresses,
    /// The part of the next step.
    part: Part,
    /// How far this part is.
    at: usize,
    /// The entry that was written last and is not in RAM yet.
    unflushed: Option<PhysAddr>,
}

impl<'a> Round<'a> {
    /// The most commands in one round.
    pub const MAX_COMMANDS: usize = 66;

    /// Starts with the first step.
    #[must_use]
    pub const fn new(work: &'a IommuWork, addresses: &'a Addresses) -> Self {
        Self {
            work,
            addresses,
            part: Part::Messages,
            at: 0,
            unflushed: None,
        }
    }

    /// Returns the change of the message with this index: `None` after the last one.
    fn message(&self) -> Option<Option<Step>> {
        let item = *self.work.messages.get(self.at)?;
        let index = u8::try_from(self.at).ok()?;
        let Some((_, new)) = item else {
            return Some(None);
        };
        let place = match new {
            Some(new) => self.work.places.get(usize::from(new)).copied().flatten(),
            None => None,
        };
        let vector = self.addresses.first_vector.saturating_add(index);
        let words = match place {
            Some(place) => interrupt(self.addresses.processor, vector, false, place),
            None => BLOCKED,
        };
        let distance = u64::from(index).saturating_mul(16);
        Some(Some(Step::Write {
            at: self.addresses.interrupts.plus(distance),
            words,
        }))
    }

    /// Returns the change of the entry with this index in the list: `None` after the last
    /// one.
    fn device(&self) -> Option<Option<Step>> {
        let item = *self.work.entries.get(self.at)?;
        let Some((place, state)) = item else {
            return Some(None);
        };
        let distance = u64::from(place).saturating_mul(16);
        Some(Some(Step::Write {
            at: self.addresses.devices.plus(distance),
            words: device(state),
        }))
    }

    /// Reports whether the entry of a device has changed.
    fn has_new_devices(&self) -> bool {
        let mut has_new = false;
        for entry in &self.work.entries {
            has_new |= entry.is_some();
        }
        has_new
    }

    /// Reports whether an interrupt has a new owner.
    fn has_new_messages(&self) -> bool {
        let mut has_new = false;
        for message in &self.work.messages {
            has_new |= message.is_some();
        }
        has_new
    }

    /// Returns this command once, and only if it is needed.
    fn once(&self, command: [u64; 2], is_needed: bool) -> Option<Option<Step>> {
        (self.at == 0).then_some(is_needed.then_some(Step::Command(command)))
    }

    /// Returns the command to forget the translations of the connection with this index:
    /// `None` after the last one.
    fn translations(&self) -> Option<Option<Step>> {
        if self.has_new_devices() {
            return self.once(FORGET_TRANSLATIONS, true);
        }
        if self.at >= CONNECTIONS {
            return None;
        }
        let connection = u8::try_from(self.at).ok()?;
        let bit = 1_u64.checked_shl(u32::from(connection))?;
        let is_named = self.work.domains & bit != 0;
        let step = Step::Command(forget_domain(domain(connection)));
        Some(is_named.then_some(step))
    }
}

impl Iterator for Round<'_> {
    type Item = Step;

    fn next(&mut self) -> Option<Step> {
        if let Some(at) = self.unflushed.take() {
            return Some(Step::Flush { at });
        }
        loop {
            let (step, after) = match self.part {
                Part::Messages => (self.message(), Part::Devices),
                Part::Devices => (self.device(), Part::ForgetDevices),
                Part::ForgetDevices => (
                    self.once(FORGET_DEVICES, self.has_new_devices()),
                    Part::ForgetTranslations,
                ),
                Part::ForgetTranslations => (self.translations(), Part::ForgetInterrupts),
                Part::ForgetInterrupts => (
                    self.once(FORGET_INTERRUPTS, self.has_new_messages()),
                    Part::Wait,
                ),
                Part::Wait => {
                    let command = wait(self.addresses.counter, self.addresses.count);
                    (self.once(command, true), Part::Over)
                }
                Part::Over => return None,
            };
            let Some(step) = step else {
                self.part = after;
                self.at = 0;
                continue;
            };
            self.at = self.at.saturating_add(1);
            if let Some(Step::Write { at, .. }) = step
                && self.addresses.reads_past_caches
            {
                self.unflushed = Some(at);
            }
            if step.is_some() {
                return step;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::{BTreeMap, BTreeSet};
    use std::vec::Vec;

    use super::*;
    use crate::iommu::MESSAGES;
    use crate::testing::Numbers;

    const ADDRESSES: Addresses = Addresses {
        devices: PhysAddr::new(0x10_0000),
        interrupts: PhysAddr::new(0x30_0000),
        counter: PhysAddr::new(0x40_0004),
        count: 77,
        reads_past_caches: false,
        processor: 3,
        first_vector: 192,
    };

    const NEEDS: Needs = Needs {
        registers: 4096,
        has_large_entries: true,
        end_of_areas: 0,
    };

    /// The two registers of the IOMMUs of a laptop: for the graphics chip, and for the rest.
    const LAPTOP: [Abilities; 2] = [
        Abilities::new(0x01c0_000c_4066_0462, 0x029a_00f0_505e),
        Abilities::new(0x00d2_008c_4066_0462, 0xf0_50da),
    ];

    /// Those of QEMU, with interrupts, an x2APIC and Snoop Control.
    const QEMU: Abilities = Abilities::new(
        2 | 1 << 6 | 1 << 9 | 1 << 10 | 47 << 16 | 0x22 << 24 | 0b1011 << 34 | 0b11 << 54 | 1 << 63,
        1 << 1 | 1 << 3 | 1 << 4 | 1 << 6 | 1 << 7 | 0xf0 << 4 | 0xf << 20,
    );

    #[test]
    fn real_iommus_can_be_used() {
        for (abilities, reports, first, last) in [
            (LAPTOP[0], 1, 0x400, 0x508),
            (LAPTOP[1], 1, 0x400, 0x508),
            (QEMU, 1, 0x220, 0xf8),
        ] {
            assert_eq!(abilities.check(&NEEDS), Ok(()), "{abilities:x?}");
            assert_eq!(abilities.reports(), reports);
            assert_eq!(abilities.first_report(), first, "{abilities:x?}");
            assert_eq!(abilities.last_command_register(), last);
            assert!(!abilities.reads_caches());
        }
        assert!(!LAPTOP[0].can_force_caches() && LAPTOP[1].can_force_caches());
        assert!(LAPTOP[0].has_protected_regions());
        assert!(!Abilities::new(!(0b11 << 5), 0).has_protected_regions());
        assert!(Abilities::new(0, 1).reads_caches());
    }

    #[test]
    fn each_missing_ability_has_its_own_reason() {
        let check = |basic: u64, extended: u64| {
            let [_, all] = LAPTOP;
            Abilities::new(all.basic & !basic, all.extended & !extended).check(&NEEDS)
        };
        for (basic, extended, reason) in [
            (1 << 10, 0, Unusable::NoTranslation),
            // 38 bits instead of 39.
            (1 << 16 | 1 << 17, 0, Unusable::ShortAddresses),
            (0, 1 << 3, Unusable::NoInterrupts),
            (0, 1 << 4, Unusable::OldInterrupts),
            (0, 1 << 1, Unusable::NoCommands),
            (1 << 54, 0, Unusable::CannotWait),
            (1 << 55, 0, Unusable::CannotWait),
            // 16 domains instead of 256.
            (2, 0, Unusable::FewDomains),
            (1 << 34, 0, Unusable::LargeAreas),
        ] {
            assert_eq!(check(basic, extended), Err(reason));
        }
        // 64 domains are too few.
        let [_, all] = LAPTOP;
        let few = Abilities::new(all.basic & !7 | 1, all.extended);
        assert_eq!(few.check(&NEEDS), Err(Unusable::FewDomains));
        // Without areas that need them, nobody misses large entries.
        let small = Abilities::new(all.basic & !(1 << 34), all.extended);
        let needs = Needs {
            has_large_entries: false,
            ..NEEDS
        };
        assert_eq!(small.check(&needs), Ok(()));
        // An area above 512 GiB, for one with 39 bits.
        let needs = Needs {
            end_of_areas: (1 << 39) + 4096,
            ..NEEDS
        };
        assert_eq!(all.check(&needs), Err(Unusable::ShortAddresses));
        assert_eq!(QEMU.check(&needs), Ok(()));
    }

    #[test]
    fn all_registers_must_be_within_reach() {
        let [_, all] = LAPTOP;
        let with = |first: u64, count: u64, commands: u64| {
            let basic = all.basic & !(0x3ff << 24 | 0xff << 40) | first << 24 | (count - 1) << 40;
            let extended = all.extended & !(0x3ff << 8) | commands << 8;
            Abilities::new(basic, extended)
        };
        for (abilities, end) in [
            (with(0x3ff, 256, 0), MOST_REGISTERS - 16),
            (with(0xff, 1, 0), 4096),
            (with(0xf0, 16, 0), 4096),
            (with(0xf0, 17, 0), 4096 + 16),
            (with(0x20, 1, 0xff), 4096),
            (with(0x20, 1, 0x100), 4096 + 16),
        ] {
            let needs = |registers| Needs { registers, ..NEEDS };
            assert_eq!(abilities.check(&needs(end)), Ok(()));
            let short = abilities.check(&needs(end - 1));
            assert_eq!(short, Err(Unusable::WrongUnit), "{end:#x}");
        }
        // Nothing answers there.
        let nothing = Abilities::new(u64::MAX, u64::MAX);
        assert!(nothing.check(&NEEDS).is_err());
        assert!(Abilities::new(0, 0).check(&NEEDS).is_err());
    }

    #[test]
    fn the_registers_name_the_size_of_what_they_lead_to() {
        let table = PhysAddr::new(0x1234_5678_9000);
        assert_eq!(root_register(table), 0x1234_5678_9000);
        assert_eq!(list_register(table), 0x1234_5678_9000);
        let interrupts = interrupts_register(table);
        assert_eq!(interrupts, 0x1234_5678_9807);
        assert_eq!(2 << (interrupts & 0xf), INTERRUPTS);
        const { assert!(Round::MAX_COMMANDS < LIST_LENGTH) };
    }

    #[test]
    fn entries_of_devices_follow_the_manual() {
        let devices = ADDRESSES.devices;
        assert_eq!(root_entry(devices, 0), [0x10_0001, 0]);
        assert_eq!(root_entry(devices, 255), [0x1f_f001, 0]);
        assert_eq!(device(DeviceEntry::Blocked), [0, 0]);
        for connection in [0, 1, 63] {
            let entry = device(connected(0x7_1234_6000, connection));
            // P, and nothing else besides the address.
            assert_eq!(entry[0], 0x7_1234_6001);
            // AW for four levels, and the domain from bit 72 on.
            assert_eq!(entry[1] & 0xff, 0b010);
            assert_eq!(entry[1] >> 8, u64::from(connection) + 1);
        }
    }

    #[test]
    fn devices_with_areas_have_domains_of_their_own() {
        use crate::iommu::MAX_AREAS;
        use crate::iommu::ivrs::Area;

        let mut areas = [None; MAX_AREAS];
        for (place, area) in (0..).zip(&mut areas) {
            *area = Some(Area {
                first: 2 * place,
                last: 2 * place,
                start: PhysAddr::new(0x1000),
                len: 0x1000,
                read: true,
                write: true,
            });
        }
        let sets = AreaSets::with_format(&areas, AREAS).unwrap();
        let mut tops = [PhysAddr::new(0); MAX_SETS];
        for (set, top) in (1..).zip(&mut tops) {
            *top = PhysAddr::new(set << 12);
        }
        let mut domains = BTreeSet::new();
        for place in 0..32 {
            let entry = first_device(&sets, &tops, place);
            if place % 2 == 1 {
                assert_eq!(entry, [0, 0]);
                continue;
            }
            let set = u64::from(place / 2);
            assert_eq!(entry, [(set + 1) << 12 | 1, (65 + set) << 8 | 2]);
            domains.insert(entry[1] >> 8);
        }
        assert_eq!(domains.len(), 16);
        assert_eq!(domains.last(), Some(&(DOMAINS - 1)));
        assert!(domain(63) < FIRST_AREAS);
    }

    #[test]
    fn entries_of_page_tables_follow_the_manual() {
        // Bits 52 to 60 are ignored, but not 61 and 62. The rest is reserved or an address.
        for (level, bits) in (1..).zip(TABLES.tables) {
            assert_eq!(bits, 3 | level << 52);
        }
        assert_eq!(TABLES.page | TABLES.read, 0x801);
        assert_eq!(TABLES.page | TABLES.read | TABLES.write, 0x803);
        // Without `SNP`, which is reserved in an IOMMU without Snoop Control.
        let format = AREAS.entries;
        assert_eq!(format.page | format.read | format.write, 3);
        assert_eq!(format.tables, TABLES.tables);
        assert_eq!(AREAS.large, 0x80);
    }

    #[test]
    fn commands_follow_the_manual() {
        assert_eq!(
            wait(PhysAddr::new(0x30_0004), 5),
            [0x0000_0005_0000_0025, 0x30_0004]
        );
        assert_eq!(FORGET_ALL, [[0x11, 0], [0xd2, 0], [0x04, 0]]);
        assert_eq!(forget_domain(64), [0x0040_00e2, 0]);
        // Present, a fixed interrupt that reports a change, the vector, and processor 3.
        assert_eq!(interrupt(3, 0xc0, false, 0x18), [0x3_00c0_0001, 0x4_0018]);
        let stays_active = interrupt(254, 0x50, true, 0xffff);
        assert_eq!(stays_active, [0xfe_0050_0011, 0x4_ffff]);
    }

    #[test]
    fn the_address_of_messages_chooses_the_table() {
        // Section 5.1.2.2: the upper bits are fixed, bit 4 means "in the table", and bit 3
        // that the value counts. The rest is the first entry.
        assert_eq!(MESSAGE_ADDRESS & 0xfff0_0000, 0xfee0_0000);
        assert_eq!(MESSAGE_ADDRESS & 0xf_ffff, 1 << 4 | 1 << 3);
    }

    /// A MADT with two interrupt controllers: number 2 has the lines from 0 on, and number 9
    /// those from 24 on. Line 5 stays active and is active when it is high.
    fn wiring() -> Controllers {
        let mut content = std::vec![0; 8];
        content.extend([1, 12, 2, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0]);
        content.extend([1, 12, 9, 0, 0, 0x10, 0xc0, 0xfe, 24, 0, 0, 0]);
        content.extend([2, 10, 0, 5, 5, 0, 0, 0, 0b1101, 0]);
        let table = crate::iommu::testing::table(b"APIC", &content);
        let mut wiring = Controllers::new(&table).unwrap();
        wiring.set_lines(0, 24);
        wiring.set_lines(1, 120);
        wiring
    }

    #[test]
    fn each_line_has_an_entry_that_agrees_with_its_controller() {
        let wiring = wiring();
        let mut places = [None; Controllers::MAX];
        places[0] = Some((9, 0xf0f8));
        places[1] = Some((2, 0x00f8));
        let entries = FirstInterrupts {
            wiring: &wiring,
            places: &places,
            processor: 7,
            first_vector: 64,
        };
        for index in 0..INTERRUPTS {
            let words = entries.of(index);
            let Some(number) = index.checked_sub(48).filter(|number| *number < 128) else {
                assert_eq!(words, [0, 0], "{index}");
                continue;
            };
            let number = u8::try_from(number).unwrap();
            let line = wiring
                .line(Interrupt::new(u64::from(number)).unwrap())
                .unwrap();
            let stays_active = number == 5 || number >= 16;
            assert_eq!(line.stays_active, stays_active);
            let place = if number < 24 { 0x00f8 } else { 0xf0f8 };
            let vector = 64 + number;
            assert_eq!(words, interrupt(7, vector, stays_active, place));

            let [low, high] = line_register(&line, number, vector);
            // Section 5.1.5.1: the number of the entry, bit 48 for the new format, and the
            // same vector and mode as in the table.
            assert_eq!(high, u32::from(index) << 17 | 1 << 16);
            assert_eq!(low & 0xff, u32::from(vector));
            assert_eq!(low >> 15 & 1, u32::from(stays_active));
            assert_eq!(low >> 13 & 1, u32::from(number >= 16));
            assert_eq!(low & !0xa0ff, 0);
        }
        // Without a place, a line does not work.
        let fewer = [places[0], None, None, None, None, None, None, None];
        let entries = FirstInterrupts {
            places: &fewer,
            ..entries
        };
        assert_eq!(entries.of(48 + 1), [0, 0]);
        assert_ne!(entries.of(48 + 30), [0, 0]);
    }

    #[test]
    fn reports_follow_the_manual() {
        let page = 0x1f3_7000;
        let blocked = |what| Report::Blocked { place: 0x18, what };
        let report = |code: u64, details: u64| {
            // The lower 12 bits of the address mean nothing.
            read_report([page | 0xabc, 1 << 63 | details | code << 32 | 0x18])
        };
        let read = 1 << 62;
        for code in [1, 2, 4, 5, 6, 0xd] {
            assert_eq!(report(code, 0), Some(blocked(Request::Write(page))));
            assert_eq!(report(code, read), Some(blocked(Request::Read(page))));
        }
        for code in [0x20, 0x21, 0x22, 0x25, 0x26, 0x29] {
            assert_eq!(report(code, read), Some(blocked(Request::Interrupt)));
        }
        let place = 0x18;
        for code in [3, 0xa, 0xb, 0xc, 0xe, 0x24] {
            assert_eq!(report(code, 0), Some(Report::WrongEntry { place }));
        }
        for code in [7, 8, 9, 0x23] {
            assert_eq!(report(code, 0), Some(Report::UnreadableTable { place }));
        }
        for code in [0_u8, 0xf, 0x10, 0x1f, 0x27, 0x28, 0x2a, 0x30, 0xff] {
            let expected = Some(Report::Unknown { code });
            assert_eq!(report(u64::from(code), 0), expected);
        }
        // Without bit 127, the rest is old.
        assert_eq!(read_report([page, u64::MAX >> 1]), None);
    }

    fn connected(top: u64, connection: u8) -> DeviceEntry {
        DeviceEntry::Connected {
            top: PhysAddr::new(top),
            connection,
        }
    }

    fn steps(work: &IommuWork, reads_past_caches: bool) -> Vec<Step> {
        let addresses = Addresses {
            reads_past_caches,
            ..ADDRESSES
        };
        Round::new(work, &addresses).collect()
    }

    #[test]
    fn a_round_writes_flushes_and_forgets() {
        let mut work = IommuWork::NOTHING;
        work.entries[0] = Some((0x18, DeviceEntry::Blocked));
        work.entries[1] = Some((0xff20, connected(0x4000, 2)));
        work.messages[0] = Some((Some(1), None));
        work.messages[1] = Some((Some(2), Some(5)));
        work.messages[47] = Some((None, Some(2)));
        work.domains = 1 << 1 | 1 << 2 | 1 << 5;
        work.places[1] = Some(0x18);
        work.places[2] = Some(0xff20);
        work.places[5] = Some(0x28);
        let writes = [
            (0x30_0000, [0, 0]),
            (0x30_0010, interrupt(3, 193, false, 0x28)),
            (0x30_02f0, interrupt(3, 239, false, 0xff20)),
            (0x10_0180, [0, 0]),
            (0x1f_f200, [0x4001, 0x302]),
        ]
        .map(|(at, words)| (PhysAddr::new(at), words));
        let commands = [
            FORGET_DEVICES,
            FORGET_TRANSLATIONS,
            FORGET_INTERRUPTS,
            wait(ADDRESSES.counter, 77),
        ]
        .map(Step::Command);

        let mut expected: Vec<Step> = Vec::new();
        for (at, words) in writes {
            expected.push(Step::Write { at, words });
        }
        expected.extend(commands);
        assert_eq!(steps(&work, false), expected);

        let mut expected: Vec<Step> = Vec::new();
        for (at, words) in writes {
            expected.extend([Step::Write { at, words }, Step::Flush { at }]);
        }
        expected.extend(commands);
        assert_eq!(steps(&work, true), expected);
    }

    #[test]
    fn a_round_without_changed_entries_forgets_only_translations() {
        let mut work = IommuWork::NOTHING;
        work.domains = 1 | 1 << 63;
        work.places[0] = Some(9);
        work.places[63] = Some(10);
        let expected = [
            forget_domain(1),
            forget_domain(64),
            wait(ADDRESSES.counter, 77),
        ];
        assert_eq!(steps(&work, true), expected.map(Step::Command));
    }

    #[test]
    fn the_longest_round_fits_into_the_list() {
        let mut work = IommuWork::NOTHING;
        for (place, item) in (0..).zip(&mut work.places) {
            *item = Some(place);
        }
        work.domains = u64::MAX;
        work.messages = [Some((Some(1), Some(2))); MESSAGES];
        let all = steps(&work, true);
        assert_eq!(all.len(), Round::MAX_COMMANDS + 2 * 48);
        let commands = all.iter().filter(|step| matches!(step, Step::Command(_)));
        assert_eq!(commands.count(), Round::MAX_COMMANDS);
    }

    /// An IOMMU that remembers everything as long as it may. It sees RAM, and the processor's
    /// writes get there late, or never without a flush.
    #[derive(Default)]
    struct Hostile {
        /// What is in the caches, by the address of the entry.
        cached: BTreeMap<u64, [u64; 2]>,
        /// What is in RAM.
        ram: BTreeMap<u64, [u64; 2]>,
        /// The entries that the IOMMU remembers.
        remembered: BTreeMap<u64, [u64; 2]>,
        /// The domains of which it remembers translations, and the top table from which they
        /// come.
        translations: BTreeSet<(u64, u64)>,
    }

    impl Hostile {
        /// Returns what the IOMMU uses as this entry, and lets it remember that.
        fn entry(&mut self, at: u64) -> [u64; 2] {
            let in_ram = self.ram.get(&at).copied().unwrap_or_default();
            if in_ram[0] & 1 == 0 && !self.remembered.contains_key(&at) {
                return in_ram;
            }
            *self.remembered.entry(at).or_insert(in_ram)
        }

        /// A device uses its entry. Returns the top table.
        fn access(&mut self, place: u16) -> Option<u64> {
            let [low, high] = self.entry(ADDRESSES.devices.raw() + u64::from(place) * 16);
            if low & 1 == 0 {
                return None;
            }
            self.translations.insert((high >> 8, low & !0xfff));
            Some(low & !0xfff)
        }

        /// Returns the place that can send the interrupt with this index.
        fn owner(&mut self, index: u64) -> Option<u16> {
            let [low, high] = self.entry(ADDRESSES.interrupts.raw() + index * 16);
            (low & 1 == 1).then(|| u16::try_from(high & 0xffff).unwrap())
        }

        fn carry_out(&mut self, step: Step) {
            match step {
                Step::Write { at, words } => {
                    self.cached.insert(at.raw(), words);
                }
                Step::Flush { at } => {
                    let line = at.raw() & !63;
                    for at in (line..line + 64).step_by(16) {
                        if let Some(words) = self.cached.get(&at) {
                            self.ram.insert(at, *words);
                        }
                    }
                }
                Step::Command([low, _]) => {
                    let is_device = |at: &u64| *at < ADDRESSES.interrupts.raw();
                    match low & 0xf {
                        1 => self.remembered.retain(|at, _| !is_device(at)),
                        2 if low >> 4 & 3 == 1 => self.translations.clear(),
                        2 => self.translations.retain(|(domain, _)| *domain != low >> 16),
                        4 => self.remembered.retain(|at, _| is_device(at)),
                        5 => {}
                        kind => panic!("no command has the kind {kind}"),
                    }
                }
            }
        }
    }

    #[test]
    fn a_hostile_iommu_knows_nothing_old_after_a_round() {
        let mut numbers = Numbers(11);
        let mut iommu = Hostile::default();
        // For each connection its place and top table, and for each message its owner.
        let mut now: [Option<(u16, u64)>; 4] = [None; 4];
        let mut owners: [Option<u8>; 6] = [None; 6];
        let places = |connection: usize| u16::try_from(connection * 3 + 7).unwrap();
        for round in 0..if cfg!(miri) { 40 } else { 3000 } {
            let mut work = IommuWork::NOTHING;
            let before = now;
            let connection = usize::try_from(numbers.below(4)).unwrap();
            let place = places(connection);
            // A new table, the same one, or none.
            match numbers.below(4) {
                0 => now[connection] = None,
                1 => now[connection] = Some((place, (round + 1) << 12)),
                _ => {}
            }
            if before[connection] != now[connection] {
                let number = u8::try_from(connection).unwrap();
                let entry =
                    now[connection].map_or(DeviceEntry::Blocked, |(_, top)| connected(top, number));
                work.entries[1] = Some((place, entry));
            }
            for (index, owner) in owners.iter_mut().enumerate() {
                let new = u8::try_from(numbers.below(4)).unwrap();
                let old = *owner;
                if owner.is_some_and(|owner| now[usize::from(owner)].is_none()) {
                    *owner = None;
                } else if numbers.below(5) == 0 && now[usize::from(new)].is_some() {
                    *owner = Some(new);
                }
                work.messages[index] = (old != *owner).then_some((old, *owner));
            }
            for (index, connected) in now.iter().enumerate() {
                if let Some((place, _)) = connected.or(before[index]) {
                    work.places[index] = Some(place);
                    work.domains |= 1 << index;
                }
            }
            for step in steps(&work, true) {
                for connection in 0..4 {
                    let reached = iommu.access(places(connection));
                    // Also in the middle of the round, a device reaches only its old or its
                    // new table.
                    let allowed = [before, now].map(|all| all[connection].map(|(_, top)| top));
                    assert!(allowed.contains(&reached), "round {round}");
                }
                for index in 0..6 {
                    iommu.owner(index);
                }
                iommu.carry_out(step);
            }
            let known: Vec<_> = (0..4)
                .filter_map(|connection| {
                    Some((u64::try_from(connection).unwrap() + 1, now[connection]?.1))
                })
                .collect();
            for item in &iommu.translations {
                assert!(known.contains(item), "round {round}: {item:x?}");
            }
            for (connection, state) in now.iter().enumerate() {
                assert_eq!(iommu.access(places(connection)), state.map(|(_, top)| top));
            }
            for (index, owner) in (0..).zip(owners) {
                let place = owner.map(|owner| places(usize::from(owner)));
                assert_eq!(iommu.owner(index), place, "round {round}, message {index}");
            }
        }
    }
}
