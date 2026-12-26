//! The numbers that an IOMMU of AMD reads and writes, and the order in which it must get
//! them.
//!
//! Nothing here reads or writes RAM or a register. The `kernel` crate carries out each
//! [`Step`] of a [`Round`], and so can a test. The numbers come from AMD's manual about
//! IOMMUs (48882, revision 3.10), and the comments name its tables and sections.
//!
//! All IOMMUs of a computer share one **table of devices** with an entry of 32 bytes for
//! each place, and one **table of messages** for each connection, with 64 entries of 4
//! bytes. Each IOMMU has its own list of commands and its own list of reports.
//!
//! An entry of a device names a **domain:** a number under which the IOMMU remembers
//! translations. Two devices with the same domain must have the same page tables.
//!
//! | Domain | Devices |
//! |---|---|
//! | 1 to 64 | The one of connection 0 to 63 |
//! | 65 | All that are blocked |
//! | 66 to 81 | Those that reach only the areas of the firmware. Devices with the same areas share one |

use super::areas::AreaFormat;
use super::reports::{Report, Request};
use super::{CONNECTIONS, DeviceEntry, INTERRUPTS, IommuWork, Unusable};
use crate::addr::PhysAddr;
use crate::machine::DeviceFormat;

/// The domain of all devices that are blocked.
const BLOCKED: u64 = 65;

/// The first domain of devices that reach only areas of the firmware.
const FIRST_AREAS: u64 = 66;

/// The bits of word 0 in every entry of a device (table 7): it is valid (V), its page
/// table is valid (TV), and that one has four levels (Mode). Without V, every access would
/// pass.
const VALID: u64 = 1 | 1 << 1 | 4 << 9;

/// The bits of word 0 with which a device can read (IR) and write (IW), as far as its page
/// tables allow it.
const READ_AND_WRITE: u64 = 1 << 61 | 1 << 62;

/// The bits of word 1 that let only those messages of the chipset pass that stand for the
/// old interrupt lines (`SysMgt`).
const ONLY_LINES: u64 = 0b10 << 40;

/// The bit of word 2 that makes the IOMMU check interrupts (IV). Alone, it blocks all.
const CHECKED: u64 = 1;

/// The bits of word 2 for interrupts that go through a table (`IntCtl`) with 2^6 entries
/// (`IntTabLen`).
const THROUGH_TABLE: u64 = CHECKED | 6 << 1 | 0b10 << 60;

/// How the entries of page tables look that an IOMMU of AMD reads (tables 17 and 18).
///
/// Each entry that leads to a table names the level of that table, and allows everything,
/// because the entry of the Page limits it. The IOMMU makes all accesses to a Page go
/// through the processor's caches (FC).
pub const TABLES: DeviceFormat = DeviceFormat {
    tables: [
        1 | 1 << 9 | READ_AND_WRITE,
        1 | 2 << 9 | READ_AND_WRITE,
        1 | 3 << 9 | READ_AND_WRITE,
    ],
    page: 1 | 1 << 60,
    read: 1 << 61,
    write: 1 << 62,
};

/// The same for areas of the firmware. An entry of every level can map something directly.
pub const AREAS: AreaFormat = AreaFormat {
    entries: TABLES,
    large: 0,
    largest: 39,
};

/// The size of the table of messages of one connection.
pub const MESSAGE_TABLE_SIZE: u64 = 256;

/// The address to which a device writes to send an interrupt. The value that it writes
/// chooses the entry in its table of messages (section 2.2.5).
pub const MESSAGE_ADDRESS: u64 = 0xfee0_0000;

/// How many bytes the table of devices has: 32 for each place.
pub const DEVICE_TABLE_SIZE: u64 = 1 << 21;

/// How many entries of 16 bytes a list of commands or of reports has.
pub const LIST_LENGTH: usize = 256;

/// The bits of the control register that switch on the IOMMU itself (`IommuEn`), its reports
/// (`EventLogEn`) and its commands (`CmdBufEn`). See offset 18h in section 3.4.1.
pub const RUNNING: u64 = 1 | REPORTING | 1 << 12;

/// The bit among them for the reports.
pub const REPORTING: u64 = 1 << 2;

/// Checks what an IOMMU can do, by its register for that (offset 30h in section 3.4.1).
/// The table of the firmware says the rest.
///
/// # Errors
/// `CannotForget` or `NoTranslation`.
pub const fn check_features(features: u64) -> Result<(), Unusable> {
    // `IASup`, for [`FORGET_ALL`].
    if features & 1 << 6 == 0 {
        return Err(Unusable::CannotForget);
    }
    // `HATS`: the values 0 to 2 stand for four to six levels of tables.
    if (features >> 10) & 0b11 == 0b11 {
        return Err(Unusable::NoTranslation);
    }
    Ok(())
}

/// Returns the control register of an IOMMU that runs. `flags` is what the firmware
/// recommends, as in [`Unit`](super::ivrs::Unit), and `found` what the register held before.
///
/// The IOMMU looks into the processor's caches when it reads the table of devices
/// (`Coherent`). The filter for interrupts of the firmware (`SmiFEn`, `SmiFLogEn`) stays as
/// it was. Everything else is off that the kernel does not use, such as interrupts of the
/// IOMMU itself.
#[must_use]
pub fn control(flags: u8, found: u64) -> u64 {
    let flags = u64::from(flags);
    // `HtTunEn` is bit 1. `PassPW`, `ResPassPW` and `Isoc` are the bits 8, 9 and 11.
    let recommended = (flags & 1) << 1 | (flags & 0b110) << 7 | (flags & 0b1000) << 8;
    RUNNING | 1 << 10 | recommended | found & (1 << 22 | 1 << 24)
}

/// Returns the register with the address of the table of devices, which has 512 times 4 KiB
/// (offset 0 in section 3.4.1).
#[must_use]
pub const fn device_table_register(table: PhysAddr) -> u64 {
    table.raw() | 511
}

/// Returns the register with the address of a list with [`LIST_LENGTH`] entries, for
/// commands or for reports (offsets 8 and 10h in section 3.4.1).
#[must_use]
pub const fn list_register(list: PhysAddr) -> u64 {
    list.raw() | 8 << 56
}

/// Where the IOMMUs find what the kernel has made for them, and what the processor expects.
#[derive(Clone, Copy, Debug)]
pub struct Addresses {
    /// A top page table without any entry, for devices that are blocked.
    pub empty: PhysAddr,
    /// The tables of messages, one after the other, for each connection. They start at a
    /// multiple of [`MESSAGE_TABLE_SIZE`].
    pub messages: PhysAddr,
    /// The 8 bytes into which this IOMMU writes that it is ready, at a multiple of 8.
    pub counter: PhysAddr,
    /// What it writes there at the end of the round. It must differ from what is there.
    pub count: u64,
    /// How many different sets of [areas](device_with_areas) there are, at most 16.
    pub areas: u8,
    /// The number of the processor that gets the interrupts, at most 255.
    pub processor: u8,
    /// The vector for the first number for messages. Those of the others follow. It is at
    /// most 208.
    pub first_vector: u8,
}

/// The four words of the entry for a device that reaches nothing. `empty` is a top page
/// table without any entry.
#[must_use]
pub const fn blocked_device(empty: PhysAddr) -> [u64; 4] {
    [empty.raw() | VALID, ONLY_LINES | BLOCKED, CHECKED, 0]
}

/// The four words of the entry for the place of an interrupt controller. It reaches no RAM,
/// but its interrupts pass as they are (table 9).
#[must_use]
pub const fn interrupt_controller(empty: PhysAddr) -> [u64; 4] {
    let [first, second, _, last] = blocked_device(empty);
    [first, second, 0, last]
}

/// The four words of the entry for a device that reaches only areas of the firmware. `top`
/// is the top page table for them, and `set` its number, from 0 to 15.
#[must_use]
pub fn device_with_areas(top: PhysAddr, set: u8) -> [u64; 4] {
    let domain = FIRST_AREAS.saturating_add(u64::from(set));
    [
        top.raw() | VALID | READ_AND_WRITE,
        ONLY_LINES | domain,
        CHECKED,
        0,
    ]
}

/// The four words of the entry for a device in one of the two states that can change.
#[must_use]
pub fn device(entry: DeviceEntry, addresses: &Addresses) -> [u64; 4] {
    match entry {
        DeviceEntry::Blocked => blocked_device(addresses.empty),
        DeviceEntry::Connected { top, connection } => {
            let table = u64::from(connection).saturating_mul(MESSAGE_TABLE_SIZE);
            [
                top.raw() | VALID | READ_AND_WRITE,
                ONLY_LINES | domain(connection),
                addresses.messages.plus(table).raw() | THROUGH_TABLE,
                0,
            ]
        }
    }
}

/// Returns the domain of a connection.
fn domain(connection: u8) -> u64 {
    u64::from(connection).saturating_add(1)
}

/// The value of an entry in a table of messages (table 20): it is valid, and names the
/// processor and the vector. `index` is the number of the interrupt minus 128.
fn message(addresses: &Addresses, index: u8) -> u32 {
    let vector = addresses.first_vector.saturating_add(index);
    1 | u32::from(addresses.processor) << 8 | u32::from(vector) << 16
}

/// The command after which the IOMMU writes `count` to the address `counter`, as soon as it
/// has carried out all commands before it, and nothing is on its way any more that used
/// something old (`COMPLETION_WAIT`, section 2.4.1).
#[must_use]
pub const fn wait(counter: PhysAddr, count: u64) -> [u64; 2] {
    [1 << 60 | counter.raw() | 1, count]
}

/// The command to forget the entry of the device at a place (section 2.4.2).
fn forget_device(place: u16) -> [u64; 2] {
    [2 << 60 | u64::from(place), 0]
}

/// The command to forget all translations of a domain (`INVALIDATE_IOMMU_PAGES`, section
/// 2.4.3). The address stands for all addresses, and the last two bits for all entries of
/// all tables.
const fn forget_domain(domain: u64) -> [u64; 2] {
    [3 << 60 | domain << 32, 0x7fff_ffff_ffff_f003]
}

/// The command to forget the messages of the device at a place (section 2.4.5).
fn forget_messages(place: u16) -> [u64; 2] {
    [5 << 60 | u64::from(place), 0]
}

/// The command to forget everything (`INVALIDATE_IOMMU_ALL`, section 2.4.8). It is only for
/// the start: the manual does not promise that nothing is on its way after it.
pub const FORGET_ALL: [u64; 2] = [8 << 60, 0];

/// Reads an entry of the list of reports (section 2.5). Returns `None` if the IOMMU has not
/// written it completely yet.
#[must_use]
pub fn read_report(words: [u64; 2]) -> Option<Report> {
    let [first, address] = words;
    let [low, high, _, _, _, _, _, last] = first.to_le_bytes();
    let place = u16::from_le_bytes([low, high]);
    let code = last >> 4;
    let is_present = first & 1 << 52 != 0;
    let is_other = first & (1 << 51 | 1 << 56) != 0;
    Some(match code {
        0 => return None,
        1 => Report::WrongEntry { place },
        // The bits about the kind of access mean something only for a Page that is mapped
        // (PR), and not for an interrupt (I) or a question of a device (TR). See table 57.
        2 | 8 => {
            let what = if INTERRUPTS.contains(&address) {
                Request::Interrupt
            } else if code == 8 || !is_present || is_other {
                Request::Access(address)
            } else if first & 1 << 53 != 0 {
                Request::Write(address)
            } else {
                Request::Read(address)
            };
            Report::Blocked { place, what }
        }
        3 | 4 => Report::UnreadableTable { place },
        5 | 6 => Report::WrongCommand,
        _ => Report::Unknown { code },
    })
}

/// One thing to do for the IOMMUs.
///
/// The writes must reach RAM in this order, and each one at once: a `Memory` as one write
/// of 16 bytes, an `Interrupts` as one of 8, and a `Message` as one of 4 (section 2.2.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Write an entry of a table of messages.
    Message {
        /// Whose table this is.
        connection: u8,
        /// The entry, from 0 to 47.
        index: u8,
        /// What it gets.
        value: u32,
    },
    /// Write words 0 and 1 of the entry of a device. They say which RAM it reaches.
    Memory {
        /// The place of the device.
        place: u16,
        /// The two words.
        words: [u64; 2],
    },
    /// Write word 2 of the entry of a device. It says which interrupts it can send.
    Interrupts {
        /// The place of the device.
        place: u16,
        /// The word.
        word: u64,
    },
    /// Give this command to the IOMMU.
    Command([u64; 2]),
}

/// A part of a round. The parts come one after the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// Messages that a device can no longer send.
    OldMessages,
    /// Entries of devices that become blocked.
    Blocked,
    /// Messages that a device can send from now on. It cannot do so before the IOMMU has
    /// forgotten the old ones.
    NewMessages,
    /// Entries of devices that become connected.
    Connected,
    /// The commands to forget entries of devices.
    ForgetDevices,
    /// The commands to forget the translations of connections.
    ForgetConnections,
    /// The commands to forget the translations of areas.
    ForgetAreas,
    /// The commands to forget messages, for each entry that has changed.
    ForgetMessages,
    /// The same for connections whose entry stays, but whose messages have changed.
    ForgetOtherMessages,
    /// The command after which the round is over.
    Wait,
    /// Nothing is left.
    Over,
}

/// All steps that tell one IOMMU what has changed, in the right order.
///
/// 1. Everything that ends is taken out of the tables.
/// 2. Everything new is put in.
/// 3. The IOMMU forgets the old state. The commands about domains and messages come after
///    those about devices, as section 2.4.11 asks.
/// 4. The kernel waits until the IOMMU has written the new count.
///
/// **With several IOMMUs,** the kernel makes a round for each, with its own counter. The
/// tables belong to all of them, so writing them again changes nothing, and the kernel can
/// skip those steps from the second one on. It must wait for all of them.
///
/// A round has at most 211 commands: 65 for devices, 64 and 16 for domains, 65 for messages,
/// and one to wait. A list of 4 KiB has room for 255.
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
}

impl<'a> Round<'a> {
    /// The most commands in one round.
    pub const MAX_COMMANDS: usize = 211;

    /// Starts with the first step.
    #[must_use]
    pub const fn new(work: &'a IommuWork, addresses: &'a Addresses) -> Self {
        Self {
            work,
            addresses,
            part: Part::OldMessages,
            at: 0,
        }
    }

    /// Goes to another part.
    const fn go_to(&mut self, part: Part) {
        self.part = part;
        self.at = 0;
    }

    /// Returns the change with this index in a list of changed entries, twice each: first
    /// for the RAM and then for the interrupts. `None` after the last one.
    fn entry(&self, wants_blocked: bool) -> Option<Option<Step>> {
        let item = *self.work.entries.get(self.at / 2)?;
        let Some((place, entry)) = item else {
            return Some(None);
        };
        if (entry == DeviceEntry::Blocked) != wants_blocked {
            return Some(None);
        }
        let [first, second, word, _] = device(entry, self.addresses);
        Some(Some(if self.at.is_multiple_of(2) {
            Step::Memory {
                place,
                words: [first, second],
            }
        } else {
            Step::Interrupts { place, word }
        }))
    }

    /// Returns the change of the message with this index: `None` after the last one.
    fn message(&self, wants_old: bool) -> Option<Option<Step>> {
        let item = *self.work.messages.get(self.at)?;
        let index = u8::try_from(self.at).ok()?;
        let Some((old, new)) = item else {
            return Some(None);
        };
        let (connection, value) = if wants_old {
            (old, 0)
        } else {
            (new, message(self.addresses, index))
        };
        let Some(connection) = connection else {
            return Some(None);
        };
        Some(Some(Step::Message {
            connection,
            index,
            value,
        }))
    }

    /// Returns the command to forget the entry, or else the messages, of the device whose
    /// entry has this index in the list of changes: `None` after the last one.
    fn for_entry(&self, wants_messages: bool) -> Option<Option<Step>> {
        let item = *self.work.entries.get(self.at)?;
        let Some((place, _)) = item else {
            return Some(None);
        };
        Some(Some(Step::Command(if wants_messages {
            forget_messages(place)
        } else {
            forget_device(place)
        })))
    }

    /// Returns the command to forget the domain of the connection with this index: `None`
    /// after the last one.
    fn for_connection(&self) -> Option<Option<Step>> {
        if self.at >= CONNECTIONS {
            return None;
        }
        let connection = u8::try_from(self.at).ok()?;
        let bit = 1_u64.checked_shl(u32::from(connection))?;
        let is_named = self.work.domains & bit != 0;
        let step = Step::Command(forget_domain(domain(connection)));
        Some(is_named.then_some(step))
    }

    /// Returns the command to forget the domain of the set of areas with this index: `None`
    /// after the last one, or if no entry has changed. Nobody but the kernel's table of
    /// devices knows whether a device has reached areas until now.
    fn for_areas(&self) -> Option<Option<Step>> {
        let set = u8::try_from(self.at).ok()?;
        let mut has_changes = false;
        for entry in &self.work.entries {
            has_changes |= entry.is_some();
        }
        if set >= self.addresses.areas || !has_changes {
            return None;
        }
        let domain = FIRST_AREAS.saturating_add(u64::from(set));
        Some(Some(Step::Command(forget_domain(domain))))
    }

    /// Returns the command to forget the messages of the connection with this index, if any
    /// has changed and its entry has not: `None` after the last one.
    fn for_messages(&self) -> Option<Option<Step>> {
        let item = *self.work.places.get(self.at)?;
        let connection = u8::try_from(self.at).ok();
        let Some(place) = item else {
            return Some(None);
        };
        let mut has_new_entry = false;
        for entry in self.work.entries.iter().flatten() {
            has_new_entry |= entry.0 == place;
        }
        let mut has_changes = false;
        for (old, new) in self.work.messages.iter().flatten() {
            has_changes |= *old == connection || *new == connection;
        }
        let step = Step::Command(forget_messages(place));
        Some((has_changes && !has_new_entry).then_some(step))
    }
}

impl Iterator for Round<'_> {
    type Item = Step;

    fn next(&mut self) -> Option<Step> {
        loop {
            let (step, after) = match self.part {
                Part::OldMessages => (self.message(true), Part::Blocked),
                Part::Blocked => (self.entry(true), Part::NewMessages),
                Part::NewMessages => (self.message(false), Part::Connected),
                Part::Connected => (self.entry(false), Part::ForgetDevices),
                Part::ForgetDevices => (self.for_entry(false), Part::ForgetConnections),
                Part::ForgetConnections => (self.for_connection(), Part::ForgetAreas),
                Part::ForgetAreas => (self.for_areas(), Part::ForgetMessages),
                Part::ForgetMessages => (self.for_entry(true), Part::ForgetOtherMessages),
                Part::ForgetOtherMessages => (self.for_messages(), Part::Wait),
                Part::Wait => {
                    self.go_to(Part::Over);
                    return Some(Step::Command(wait(
                        self.addresses.counter,
                        self.addresses.count,
                    )));
                }
                Part::Over => return None,
            };
            match step {
                None => self.go_to(after),
                Some(step) => {
                    self.at = self.at.saturating_add(1);
                    if step.is_some() {
                        return step;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::iommu::MESSAGES;

    const ADDRESSES: Addresses = Addresses {
        empty: PhysAddr::new(0x10_0000),
        messages: PhysAddr::new(0x20_0000),
        counter: PhysAddr::new(0x30_0008),
        count: 77,
        areas: 0,
        processor: 3,
        first_vector: 192,
    };

    #[test]
    fn an_iommu_must_forget_and_translate() {
        // That of QEMU, and that of a laptop.
        for features in [1 << 6, 0x2465_77ef_a205_4ada] {
            assert_eq!(check_features(features), Ok(()));
        }
        assert_eq!(check_features(!(1 << 6)), Err(Unusable::CannotForget));
        for (levels, expected) in [
            (0, Ok(())),
            (1, Ok(())),
            (2, Ok(())),
            (3, Err(Unusable::NoTranslation)),
        ] {
            assert_eq!(check_features(levels << 10 | 1 << 6), expected);
        }
    }

    #[test]
    fn the_control_register_follows_the_firmware_and_nothing_else() {
        // `IommuEn`, `EventLogEn`, `Coherent` and `CmdBufEn`.
        let always = 1 | 1 << 2 | 1 << 10 | 1 << 12;
        for (flags, bit) in [(1, 1), (2, 8), (4, 9), (8, 11)] {
            assert_eq!(control(flags, 0), always | 1 << bit, "{flags}");
        }
        // `IotlbSup`, `Coherent` and two bits without a meaning.
        assert_eq!(control(0xf0, 0), always);
        // Of what the firmware has left, only the filter for its interrupts stays.
        assert_eq!(control(0, u64::MAX), always | 1 << 22 | 1 << 24);
        // Without these, it stands still.
        assert_eq!(always & !RUNNING, 1 << 10);
        assert_eq!(REPORTING, 1 << 2);
    }

    #[test]
    fn the_registers_name_the_size_of_what_they_lead_to() {
        let table = device_table_register(PhysAddr::new(0x1234_5620_0000));
        assert_eq!((table & 0x1ff) + 1, DEVICE_TABLE_SIZE / 4096);
        assert_eq!(table & !0x1ff, 0x1234_5620_0000);
        let list = list_register(PhysAddr::new(0x1234_5678_9000));
        assert_eq!(1 << (list >> 56), LIST_LENGTH);
        assert_eq!(list & 0x00ff_ffff_ffff_ffff, 0x1234_5678_9000);
        const { assert!(Round::MAX_COMMANDS < LIST_LENGTH) };
    }

    /// Returns bits `last` to `first` of an entry, counted over all words as in the manual.
    fn bits(words: &[u64], last: usize, first: usize) -> u64 {
        assert_eq!(last / 64, first / 64, "no field here crosses a word");
        let word = words[first / 64] >> (first % 64);
        let width = last - first + 1;
        if width == 64 {
            word
        } else {
            word & ((1 << width) - 1)
        }
    }

    /// Checks every bit of the entry of a device that table 7 names, apart from the ones
    /// given.
    fn check_device(words: [u64; 4], top: u64, access: bool, domain: u64) {
        // V, TV, no HAD, Mode.
        assert_eq!((bits(&words, 0, 0), bits(&words, 1, 1)), (1, 1));
        assert_eq!(bits(&words, 8, 2), 0);
        assert_eq!(bits(&words, 11, 9), 4);
        assert_eq!(bits(&words, 51, 12) << 12, top);
        // Nothing about the tables of a guest, and no requests for Pages.
        assert_eq!(bits(&words, 60, 52), 0);
        // IR, IW, and a reserved bit.
        assert_eq!(bits(&words, 61, 61), u64::from(access));
        assert_eq!(bits(&words, 62, 62), u64::from(access));
        assert_eq!(bits(&words, 63, 63), 0);
        assert_eq!(bits(&words, 79, 64), domain);
        // From I to EX, all are off apart from `SysMgt`.
        assert_eq!(bits(&words, 103, 80), 0);
        assert_eq!(bits(&words, 105, 104), 0b10);
        assert_eq!(bits(&words, 127, 106), 0);
        // INIT, ExtInt, NMI, LINT0 and LINT1 never pass.
        assert_eq!(bits(&words, 187, 180), 0);
        assert_eq!(bits(&words, 191, 190), 0);
        assert_eq!(words[3], 0);
    }

    #[test]
    fn entries_of_devices_follow_the_manual() {
        let blocked = device(DeviceEntry::Blocked, &ADDRESSES);
        check_device(blocked, 0x10_0000, false, 65);
        // IV without `IntCtl` blocks all interrupts.
        assert_eq!(blocked[2], 1);
        assert_eq!(blocked, [0x10_0803, 0x0200_0000_0041, 1, 0]);

        for connection in [0, 1, 63] {
            let entry = DeviceEntry::Connected {
                top: PhysAddr::new(0x7_1234_6000),
                connection,
            };
            let words = device(entry, &ADDRESSES);
            check_device(words, 0x7_1234_6000, true, u64::from(connection) + 1);
            // IV, IntTabLen for 64 entries, the table, and IntCtl.
            assert_eq!(bits(&words, 128, 128), 1);
            assert_eq!(1 << bits(&words, 132, 129), 64);
            assert_eq!(bits(&words, 133, 133), 0);
            let table = bits(&words, 179, 134) << 6;
            assert_eq!(table, 0x20_0000 + 256 * u64::from(connection));
            assert_eq!(bits(&words, 189, 188), 0b10);
        }

        let areas = device_with_areas(PhysAddr::new(0x5000), 15);
        check_device(areas, 0x5000, true, 81);
        assert_eq!(areas[2], 1);

        // For an interrupt controller, IV is 0, so its interrupts pass.
        let controller = interrupt_controller(ADDRESSES.empty);
        check_device(controller, 0x10_0000, false, 65);
        assert_eq!(controller[2], 0);
    }

    #[test]
    fn entries_of_page_tables_follow_the_manual() {
        for (level, bits_of_table) in (1..).zip(TABLES.tables) {
            let entry = [bits_of_table];
            assert_eq!(bits(&entry, 0, 0), 1);
            assert_eq!(bits(&entry, 11, 9), level);
            assert_eq!((bits(&entry, 61, 61), bits(&entry, 62, 62)), (1, 1));
            // All other bits are ignored or reserved.
            assert_eq!(bits_of_table & !(0x6000_0000_0000_0e01), 0);
        }
        // PR and FC, and the two rights.
        assert_eq!(TABLES.page, 0x1000_0000_0000_0001);
        assert_eq!(TABLES.page | TABLES.read, 0x3000_0000_0000_0001);
        assert_eq!(
            TABLES.page | TABLES.read | TABLES.write,
            0x7000_0000_0000_0001
        );
    }

    #[test]
    fn commands_follow_the_manual() {
        assert_eq!(
            wait(PhysAddr::new(0x30_0008), 5),
            [0x1000_0000_0030_0009, 5]
        );
        assert_eq!(forget_device(0xabcd), [0x2000_0000_0000_abcd, 0]);
        assert_eq!(
            forget_domain(65),
            [0x3000_0041_0000_0000, 0x7fff_ffff_ffff_f003]
        );
        assert_eq!(forget_messages(0xabcd), [0x5000_0000_0000_abcd, 0]);
        assert_eq!(FORGET_ALL, [0x8000_0000_0000_0000, 0]);
        // RemapEn, a fixed interrupt for processor 3, and the vector.
        assert_eq!(message(&ADDRESSES, 0), 0x00c0_0301);
        assert_eq!(message(&ADDRESSES, 47), 0x00ef_0301);
    }

    #[test]
    fn reports_follow_the_manual() {
        // A write to a Page that is mapped, but only for reading: RW, PR and PE are 1.
        let fault = |bits: u64| 2 << 60 | bits | 7 << 32 | 0x18;
        let (pr, rw, i, tr) = (1 << 52, 1 << 53, 1 << 51, 1 << 56);
        let page = 0x1f3_7000;
        let blocked = |what| Some(Report::Blocked { place: 0x18, what });
        for (word, address, expected) in [
            (fault(pr | rw), page, blocked(Request::Write(page))),
            (fault(pr), page, blocked(Request::Read(page))),
            // For a Page that is not mapped, the hardware does not say what it was.
            (fault(rw), page, blocked(Request::Access(page))),
            (fault(pr | rw | i), page, blocked(Request::Access(page))),
            (fault(pr | rw | tr), page, blocked(Request::Access(page))),
            (fault(i), 0xfee0_0000, blocked(Request::Interrupt)),
            (fault(pr | rw), 0xfeef_ffff, blocked(Request::Interrupt)),
            (fault(0), 0xfef0_0000, blocked(Request::Access(0xfef0_0000))),
            (fault(0), 0xfedf_ffff, blocked(Request::Access(0xfedf_ffff))),
            (
                8 << 60 | pr | rw | 0x18,
                page,
                blocked(Request::Access(page)),
            ),
            (
                1 << 60 | 0xffff,
                page,
                Some(Report::WrongEntry { place: 0xffff }),
            ),
            (
                3 << 60 | 9,
                page,
                Some(Report::UnreadableTable { place: 9 }),
            ),
            (
                4 << 60 | 9,
                page,
                Some(Report::UnreadableTable { place: 9 }),
            ),
            (5 << 60, page, Some(Report::WrongCommand)),
            (6 << 60, page, Some(Report::WrongCommand)),
            (7 << 60, page, Some(Report::Unknown { code: 7 })),
            (0xf << 60, page, Some(Report::Unknown { code: 15 })),
            (0x0fff_ffff_ffff_ffff, page, None),
        ] {
            assert_eq!(read_report([word, address]), expected, "{word:#x}");
        }
    }

    fn connected(top: u64, connection: u8) -> DeviceEntry {
        DeviceEntry::Connected {
            top: PhysAddr::new(top),
            connection,
        }
    }

    fn steps(work: &IommuWork, areas: u8) -> Vec<Step> {
        Round::new(work, &Addresses { areas, ..ADDRESSES }).collect()
    }

    #[test]
    fn a_round_takes_away_before_it_gives() {
        let mut work = IommuWork::NOTHING;
        work.entries[0] = Some((0x18, DeviceEntry::Blocked));
        work.entries[1] = Some((0x20, connected(0x4000, 2)));
        // Number 128 leaves the first device, 129 goes from connection 2 to 5, and 130 to 2.
        work.messages[0] = Some((Some(1), None));
        work.messages[1] = Some((Some(2), Some(5)));
        work.messages[2] = Some((None, Some(2)));
        work.domains = 1 << 1 | 1 << 2 | 1 << 5 | 1 << 63;
        work.places[1] = Some(0x18);
        work.places[2] = Some(0x20);
        work.places[5] = Some(0x28);
        work.places[63] = Some(0x30);
        let [blocked, new] =
            [DeviceEntry::Blocked, connected(0x4000, 2)].map(|entry| device(entry, &ADDRESSES));
        let message = |connection, index, value| Step::Message {
            connection,
            index,
            value,
        };
        let memory = |place, words: [u64; 4]| Step::Memory {
            place,
            words: [words[0], words[1]],
        };
        let interrupts = |place, words: [u64; 4]| Step::Interrupts {
            place,
            word: words[2],
        };
        let expected = [
            message(1, 0, 0),
            message(2, 1, 0),
            memory(0x18, blocked),
            interrupts(0x18, blocked),
            message(5, 1, 0x00c1_0301),
            message(2, 2, 0x00c2_0301),
            memory(0x20, new),
            interrupts(0x20, new),
            Step::Command(forget_device(0x18)),
            Step::Command(forget_device(0x20)),
            Step::Command(forget_domain(2)),
            Step::Command(forget_domain(3)),
            Step::Command(forget_domain(6)),
            Step::Command(forget_domain(64)),
            Step::Command(forget_messages(0x18)),
            Step::Command(forget_messages(0x20)),
            // The entry of this one stays. That of place 0x30 stays too, and so do its
            // messages.
            Step::Command(forget_messages(0x28)),
            Step::Command(wait(ADDRESSES.counter, 77)),
        ];
        assert_eq!(steps(&work, 0), expected);
        // With areas, any of the changed devices could have used them.
        let with_areas = steps(&work, 2);
        assert_eq!(with_areas.len(), expected.len() + 2);
        let [first, second] = [66, 67].map(|domain| Step::Command(forget_domain(domain)));
        assert_eq!(with_areas[14..16], [first, second]);
    }

    #[test]
    fn a_round_without_changed_entries_forgets_only_translations() {
        let mut work = IommuWork::NOTHING;
        work.domains = 1;
        work.places[0] = Some(9);
        let expected = [forget_domain(1), wait(ADDRESSES.counter, 77)].map(Step::Command);
        assert_eq!(steps(&work, 16), expected);
    }

    #[test]
    fn both_devices_forget_a_number_that_moves() {
        let mut work = IommuWork::NOTHING;
        work.messages[0] = Some((Some(1), Some(2)));
        work.places[1] = Some(0x18);
        work.places[2] = Some(0x20);
        // No entry of a device changes. Without the first command, the old owner could still
        // send the interrupt.
        let expected = [
            forget_messages(0x18),
            forget_messages(0x20),
            wait(ADDRESSES.counter, 77),
        ]
        .map(Step::Command);
        let steps = steps(&work, 16);
        let commands = steps.iter().filter(|step| matches!(step, Step::Command(_)));
        assert!(commands.eq(&expected), "{steps:?}");
    }

    #[test]
    fn the_longest_round_fits_into_the_list() {
        let mut work = IommuWork::NOTHING;
        for (place, entry) in (0..).zip(&mut work.entries) {
            *entry = Some((place, connected(0x4000, u8::try_from(place % 64).unwrap())));
        }
        for (place, item) in (0..).zip(&mut work.places) {
            *item = Some(place);
        }
        work.domains = u64::MAX;
        work.messages = [Some((Some(1), Some(2))); MESSAGES];
        let steps = steps(&work, 16);
        let commands = steps.iter().filter(|step| matches!(step, Step::Command(_)));
        assert_eq!(commands.count(), Round::MAX_COMMANDS);
        assert_eq!(steps.len(), Round::MAX_COMMANDS + 2 * 65 + 2 * 48);
        const { assert!(Round::MAX_COMMANDS < 255) };
    }
}
