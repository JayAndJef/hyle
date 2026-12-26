//! What devices can reach, and the parts of a computer that limit it: the IOMMUs.
//!
//! `docs/spec/device-spaces.md` says what programs can rely on, and
//! `docs/design/iommu.md` how the kernel does it.
//!
//! | Module | What it does |
//! |---|---|
//! | [`ivrs`] | Reads the table in which the firmware describes the IOMMUs of AMD |
//! | [`dmar`] | Reads the one for those of Intel |
//! | [`areas`] | Finds out what each device reaches at the start, because the firmware needs it |
//! | [`amd`] | Computes what an IOMMU of AMD reads, and the order in which it gets it |
//! | [`intel`] | Does the same for one of Intel |
//! | `connections` | Remembers which devices are connected, and what the IOMMUs must be told |
//! | [`reports`] | Chooses which blocked accesses become a line on the serial port |

use core::fmt;

use crate::acpi::{Controllers, whole_table};
use crate::addr::{PhysAddr, ProgramAddr};
use crate::boot::{Block, BootError};

pub mod amd;
pub mod areas;
pub(crate) mod connections;
pub mod dmar;
pub mod intel;
pub mod ivrs;
pub mod reports;

/// How many places PCI devices can have: 256 buses with 32 devices of 8 functions.
pub const PLACES: usize = 1 << 16;

/// The most IOMMUs that the kernel can use.
pub const MAX_UNITS: usize = 8;

/// The most areas of RAM that the firmware can keep for devices.
pub const MAX_AREAS: usize = 16;

/// How many devices can be connected at the same time.
pub const CONNECTIONS: usize = 64;

/// How many numbers there are for interrupts that are messages, from 128 on.
pub const MESSAGES: usize = 48;

/// The first address that no device can use: 512 GiB. Some IOMMUs do not accept more.
const DEVICE_END: u64 = 1 << 39;

/// The addresses at which a write of a device is an interrupt, for the IOMMUs of AMD
/// (table 3 of the manual) and of Intel.
const INTERRUPTS: core::ops::RangeInclusive<u64> = 0xfee0_0000..=0xfeef_ffff;

/// Reports whether nothing can be mapped at this address of a DeviceSpace.
///
/// # Examples
/// ```
/// use kcore::addr::ProgramAddr;
/// use kcore::iommu::is_refused;
///
/// let is_refused = |address| is_refused(ProgramAddr::new(address).unwrap());
/// assert!(is_refused(0xfee0_0000) && is_refused(0x80_0000_0000));
/// assert!(!is_refused(0xfef0_0000) && !is_refused(0x7f_ffff_f000));
/// ```
#[must_use]
pub fn is_refused(address: ProgramAddr) -> bool {
    address.raw() >= DEVICE_END || INTERRUPTS.contains(&address.raw())
}

/// The most pieces of RAM that the kernel can take for the IOMMUs.
pub const MAX_PIECES: usize = 32;

/// The most places that nobody can connect: those of all IOMMUs and interrupt controllers.
pub const MAX_REFUSED: usize = MAX_UNITS + Controllers::MAX;

/// Who has made the IOMMUs. This decides what the core does differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// AMD.
    Amd,
    /// Intel.
    Intel {
        /// Whether one of them reads its tables past the processor's caches. Then the core
        /// writes every change of a page table for devices back to RAM.
        reads_past_caches: bool,
        /// The places without an IOMMU, or with one that cannot force their accesses through
        /// the caches. [`Description::unlimited`](dmar::Description::unlimited) finds them.
        /// Nobody can connect them.
        unlimited: Places,
    },
}

/// A set of places, as ranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Places([Option<(u16, u16)>; Self::MAX]);

impl Places {
    /// The most ranges that it remembers exactly.
    pub const MAX: usize = 32;

    /// Contains no place.
    pub const NONE: Self = Self([None; Self::MAX]);

    /// Adds the places from `first` to `last`, which come after all that are in the set. If
    /// there is no room, then the last range grows to `last`. So the set can contain too many
    /// places, but never too few.
    pub(crate) const fn add(&mut self, first: u16, last: u16) {
        let mut rest = self.0.as_mut_slice();
        while let Some((range, others)) = rest.split_first_mut() {
            if range.is_none() {
                *range = Some((first, last));
                return;
            }
            rest = others;
        }
        if let Some(Some(range)) = self.0.last_mut() {
            range.1 = last;
        }
    }

    /// Reports whether a place is in the set.
    #[must_use]
    pub fn contains(&self, place: u16) -> bool {
        let mut is_in = false;
        for (first, last) in self.0.iter().flatten() {
            is_in |= *first <= place && place <= *last;
        }
        is_in
    }
}

/// What the core knows about the IOMMUs, if the kernel uses them.
#[derive(Clone, Copy, Debug)]
pub struct IommuFormat {
    /// The RAM for the kernel's table of connected devices, which takes
    /// [`SizeBits::CONNECTED_DEVICES`](crate::addr::SizeBits::CONNECTED_DEVICES) bytes.
    /// [`Core::new`](crate::ops::Core::new) makes it. It overlaps no other object, and also
    /// nothing in `ram`.
    pub table: PhysAddr,
    /// The places of the IOMMUs and of the interrupt controllers. Nobody can connect them.
    pub refused: [Option<u16>; MAX_REFUSED],
    /// The RAM that the kernel has taken for their tables, commands and reports. No object
    /// overlaps it (rule 21 of the invariants), and only
    /// [`check_all`](crate::invariants::check_all) looks at this list.
    pub ram: [Option<Block>; MAX_PIECES],
    /// Who has made them.
    pub kind: Kind,
}

impl IommuFormat {
    /// Reports whether nobody can connect the device at this place.
    #[must_use]
    pub fn refuses(&self, place: u16) -> bool {
        let is_unlimited = match self.kind {
            Kind::Amd => false,
            Kind::Intel { unlimited, .. } => unlimited.contains(place),
        };
        is_unlimited || self.refused.contains(&Some(place))
    }

    /// Reports whether an IOMMU reads its tables past the processor's caches. Those of AMD
    /// always look there.
    pub(crate) const fn reads_past_caches(&self) -> bool {
        match self.kind {
            Kind::Amd => false,
            Kind::Intel {
                reads_past_caches, ..
            } => reads_past_caches,
        }
    }

    /// Returns the address to which a device writes to send an interrupt. The value is the
    /// number of the interrupt minus 128, for every kind of IOMMU.
    pub(crate) const fn message_address(&self) -> u64 {
        match self.kind {
            Kind::Amd => amd::MESSAGE_ADDRESS,
            Kind::Intel { .. } => intel::MESSAGE_ADDRESS,
        }
    }
}

/// What the IOMMUs must be told. The kernel does all of it before a program runs and before
/// any RAM is used again (rule 22 of the invariants).
///
/// [`amd::Round`] or [`intel::Round`] turns this into steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IommuWork {
    /// The places whose entry changes, first all that are blocked from now on.
    pub entries: [Option<(u16, DeviceEntry)>; CONNECTIONS + 1],
    /// For each number for messages whose owner has changed: the connection that had it,
    /// and the one that has it now.
    pub messages: [Option<(Option<u8>, Option<u8>)>; MESSAGES],
    /// The connections whose translations the IOMMUs must forget, one bit for each. They
    /// can have ended.
    pub domains: u64,
    /// The place of each of these connections.
    pub places: [Option<u16>; CONNECTIONS],
}

impl IommuWork {
    /// Nothing has changed.
    pub const NOTHING: Self = Self {
        entries: [None; CONNECTIONS + 1],
        messages: [None; MESSAGES],
        domains: 0,
        places: [None; CONNECTIONS],
    };
}

/// What a device can reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceEntry {
    /// Nothing. It cannot send any interrupt either.
    Blocked,
    /// What its DeviceSpace maps.
    Connected {
        /// The top table.
        top: PhysAddr,
        /// The number of its connection, from 0 to 63.
        connection: u8,
    },
}

/// Why the kernel uses none of the IOMMUs, so that nothing limits devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unusable {
    /// The table that describes the IOMMUs is damaged.
    Damaged(BootError),
    /// The table names no IOMMU.
    NoUnit,
    /// There are more than [`MAX_UNITS`] IOMMUs.
    TooManyUnits,
    /// The firmware puts the registers of an IOMMU at an impossible address, or describes
    /// an IOMMU twice in different ways.
    WrongUnit,
    /// The firmware's table says two different things: about the registers of two IOMMUs,
    /// about the devices behind them, or about an interrupt controller.
    Contradiction,
    /// There is a device at this place, but the firmware does not say which IOMMU is
    /// responsible for it. Perhaps none is.
    HiddenDevice(u16),
    /// The computer has several groups of PCI buses.
    SeveralGroups,
    /// The IOMMUs are so old that they do not say what they can do.
    NoFeatures,
    /// The IOMMUs do not accept all addresses below 2^39, or not those of an area that the
    /// firmware needs.
    ShortAddresses,
    /// An IOMMU has no tables that translate addresses.
    NoTranslation,
    /// An IOMMU has no command to forget everything, which the kernel needs at the start.
    CannotForget,
    /// The firmware does not say from which place the interrupt controller with this number
    /// sends its interrupts. An IOMMU would block all lines that lead to it.
    HiddenController(u8),
    /// The firmware names more than [`Controllers::MAX`](crate::acpi::Controllers::MAX) places of interrupt controllers.
    TooManyControllers,
    /// The firmware keeps more than [`MAX_AREAS`] areas for devices.
    TooManyAreas,
    /// The areas belong to devices in more than [`MAX_SETS`](areas::MAX_SETS) combinations.
    TooManySets,
    /// The firmware keeps an area for devices at an impossible address.
    WrongArea,
    /// The areas are so large that an IOMMU needs too many tables for them.
    LargeAreas,
    /// The IOMMUs cannot limit interrupts.
    NoInterrupts,
    /// The firmware asks the kernel not to use the IOMMUs, or not the mode of interrupts that
    /// the kernel uses (x2APIC).
    OptedOut,
    /// An IOMMU does not know the mode of interrupts that the kernel uses (x2APIC).
    OldInterrupts,
    /// An IOMMU cannot read commands from RAM.
    NoCommands,
    /// An IOMMU cannot wait until everything that a device has begun has arrived.
    CannotWait,
    /// An IOMMU has too few domains.
    FewDomains,
    /// The firmware names more than [`MAX_NAMED`](dmar::MAX_NAMED) devices, or paths over
    /// more than [`Bridges::MAX`](dmar::Bridges::MAX) bridges.
    TooManyDevices,
}

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self {
            Self::Damaged(reason) => {
                return write!(
                    f,
                    "the firmware's table about IOMMUs is damaged: {reason:?}"
                );
            }
            Self::HiddenController(number) => {
                return write!(
                    f,
                    "the firmware does not say where interrupt controller {number} is"
                );
            }
            Self::HiddenDevice(place) => {
                let place = reports::Place(*place);
                return write!(f, "the firmware names no IOMMU for the device {place}");
            }
            Self::Contradiction => "the firmware's table about IOMMUs contradicts itself",
            Self::NoUnit => "the firmware's table names no IOMMU",
            Self::TooManyUnits => "there are more than 8 IOMMUs",
            Self::WrongUnit => "the firmware describes an IOMMU in an impossible way",
            Self::SeveralGroups => "there are several groups of PCI buses",
            Self::NoFeatures => "the IOMMUs are too old to say what they can do",
            Self::ShortAddresses => "the IOMMUs do not accept all addresses below 2^39",
            Self::NoTranslation => "an IOMMU cannot translate addresses",
            Self::CannotForget => "an IOMMU cannot forget everything at once",
            Self::TooManyControllers => "the firmware names more than 8 interrupt controllers",
            Self::TooManyAreas => "the firmware keeps more than 16 areas for devices",
            Self::TooManySets => "the firmware combines its areas in more than 16 ways",
            Self::WrongArea => "the firmware keeps an area for devices at an impossible address",
            Self::LargeAreas => "the areas that the firmware keeps for devices are too large",
            Self::NoInterrupts => "the IOMMUs cannot limit interrupts",
            Self::OptedOut => "the firmware asks not to use the IOMMUs or an x2APIC",
            Self::OldInterrupts => "an IOMMU cannot send interrupts to an x2APIC",
            Self::NoCommands => "an IOMMU cannot read commands from RAM",
            Self::CannotWait => "an IOMMU cannot wait for what a device has begun",
            Self::FewDomains => "an IOMMU has too few domains",
            Self::TooManyDevices => "the firmware names more than 128 devices or 32 bridges",
        };
        f.write_str(reason)
    }
}

impl From<BootError> for Unusable {
    fn from(reason: BootError) -> Self {
        Self::Damaged(reason)
    }
}

/// Fails unless `known` names a place for each interrupt controller of the MADT.
///
/// # Errors
/// `HiddenController` with the number of the first one that is missing.
fn check_controllers(
    known: &[Option<(u8, u16)>; Controllers::MAX],
    controllers: &Controllers,
) -> Result<(), Unusable> {
    let mut index = 0;
    while let Some(number) = controllers.number(index) {
        let mut is_named = false;
        for controller in known.iter().flatten() {
            is_named |= controller.0 == number;
        }
        if !is_named {
            return Err(Unusable::HiddenController(number));
        }
        index = index.saturating_add(1);
    }
    Ok(())
}

/// Which maker's table this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Maker {
    /// The table is an IVRS.
    Amd,
    /// The table is a DMAR.
    Intel,
}

/// The addresses that programs must never use as device memory: the registers of all
/// IOMMUs, and the areas that the firmware keeps for devices.
///
/// Whoever could write to the registers could switch the limit off. This list does not
/// depend on whether the kernel uses the IOMMUs. So it contains everything that the
/// table names, also if there is more of it than the kernel could use. It ends at the
/// first part of the table that makes no sense.
///
/// # Examples
/// ```no_run
/// use kcore::boot::DeviceMemory;
/// use kcore::iommu::Kept;
///
/// # let table: &[u8] = &[];
/// let mut memory = DeviceMemory::new(1 << 40);
/// for block in Kept::new(table) {
///     memory.keep(block.start.raw(), block.len).unwrap();
/// }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Kept<'a> {
    /// The table, or no bytes if it is damaged.
    table: &'a [u8],
    /// Who has made the IOMMUs.
    maker: Maker,
    /// Where the next part of the table starts.
    at: usize,
    /// Whether only the registers count.
    only_registers: bool,
}

impl<'a> Kept<'a> {
    /// As [`Kept::new`], but without the areas that a device must reach.
    #[must_use]
    pub fn registers(table: &'a [u8]) -> Self {
        Self {
            only_registers: true,
            ..Self::new(table)
        }
    }

    /// Starts with an IVRS or a DMAR. Any other table, and one that is damaged, names
    /// nothing.
    #[must_use]
    pub fn new(table: &'a [u8]) -> Self {
        let (maker, signature, at) = if dmar::is_dmar(table) {
            (Maker::Intel, dmar::SIGNATURE, dmar::FIRST_BLOCK)
        } else {
            (Maker::Amd, ivrs::SIGNATURE, ivrs::FIRST_BLOCK)
        };
        Self {
            table: whole_table(table, signature).unwrap_or(&[]),
            maker,
            at,
            only_registers: false,
        }
    }
}

impl Iterator for Kept<'_> {
    type Item = Block;

    fn next(&mut self) -> Option<Block> {
        loop {
            let block = block_at(self.table, self.at).ok()??;
            self.at = self.at.saturating_add(block.len());
            let (kept, is_area) = match self.maker {
                Maker::Amd => (ivrs::kept(block), ivrs::is_area(block)),
                Maker::Intel => (dmar::kept(block), dmar::is_area(block)),
            };
            if kept.is_some() && !(is_area && self.only_registers) {
                return kept;
            }
        }
    }
}

/// Returns the part of an IVRS or a DMAR that starts at `at`, or `None` at the end of the
/// table. In both, bytes 2 and 3 of each part are its length.
fn block_at(table: &[u8], at: usize) -> Result<Option<&[u8]>, BootError> {
    if at >= table.len() {
        return Ok(None);
    }
    let rest = table.get(at..).unwrap_or(&[]);
    let length = crate::bytes::u16_at(rest, 2).ok_or(BootError::TableCutShort)?;
    // Something shorter than its own header would never lead to the next part.
    if length < 4 {
        return Err(BootError::TableCutShort);
    }
    rest.get(..usize::from(length))
        .map(Some)
        .ok_or(BootError::TableCutShort)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::BTreeSet;
    use std::string::ToString;

    use super::*;
    use crate::cap::{Cap, ObjectType, Reader, Rights};
    use crate::machine::Machine;
    use crate::mem::events::{self, Event};
    use crate::ops::{Count, Progress};
    use crate::paging::entry_at;
    use crate::testing::{
        INTEL, IOMMU, MACHINE, Numbers, Program, REFUSED, steps, with_iommu, with_program,
        with_program_on,
    };
    use abi::Error;

    const READ_WRITE: Rights = Rights {
        extra: false,
        ..Rights::ALL
    };

    const READ: Rights = Rights {
        write: false,
        ..READ_WRITE
    };

    #[test]
    fn the_reasons_name_the_limits_that_count() {
        let hidden = Unusable::HiddenController(34).to_string();
        assert_eq!(
            hidden,
            "the firmware does not say where interrupt controller 34 is"
        );
        let damaged = Unusable::from(BootError::TableCutShort).to_string();
        assert_eq!(
            damaged,
            "the firmware's table about IOMMUs is damaged: TableCutShort"
        );
        for (reason, limit) in [
            (Unusable::TooManyUnits, MAX_UNITS),
            (Unusable::TooManyControllers, Controllers::MAX),
            (Unusable::TooManyAreas, MAX_AREAS),
            (Unusable::TooManySets, areas::MAX_SETS),
        ] {
            let text = reason.to_string();
            assert!(text.contains(&std::format!("more than {limit} ")), "{text}");
        }
    }

    /// An address that a device can use.
    const HERE: u64 = 0x12_3456_7000;

    /// Adds a DeviceSpace in slot 10, a PageTable of each level for [`HERE`] in the slots 11
    /// to 13, and Pages in the slots 14 and 15.
    fn with_space(mut program: Program) -> Program {
        program.retype(ObjectType::DeviceSpace, 1, 10);
        program.map_three_tables_in(10, HERE, 11);
        program.retype(ObjectType::Page, 2, 14);
        program
    }

    /// Maps the Page in slot `page` for devices.
    fn map(program: &mut Program, page: u64, address: u64, access: Rights) -> Result<(), Error> {
        let (page, space) = (program.slot(page), program.slot(10));
        let address = ProgramAddr::new(address)?;
        program.core.map_page(page, space, address, access, false)
    }

    /// Reports whether the IOMMUs must be told something, and forgets it.
    fn is_announced(program: &mut Program) -> bool {
        let (_, watched) = program.core.parts();
        let is_announced = watched.has_old_translations();
        assert!(!watched.flush, "the processor has nothing to forget");
        let _ = program.core.take_iommu_work();
        assert!(!program.core.parts().1.has_old_translations());
        is_announced
    }

    #[test]
    fn a_device_space_has_the_form_that_iommus_read() {
        with_iommu(|program| {
            let mut program = with_space(program);
            assert_eq!(map(&mut program, 14, HERE, READ_WRITE), Ok(()));
            assert_eq!(map(&mut program, 15, HERE + 0x1000, READ), Ok(()));
            let format = MACHINE.device_tables;
            // Follows the entries without the back links, as an IOMMU does.
            let mut table = program.object(10);
            for (shift, index, bits) in [
                (39, 11, format.tables[2]),
                (30, 12, format.tables[1]),
                (21, 13, format.tables[0]),
            ] {
                let entry = entry_at(table, HERE >> shift & 511);
                table = program.object(index);
                assert_eq!(program.core.mem().read_entry(entry), table.raw() | bits);
            }
            let first = entry_at(table, HERE >> 12 & 511);
            for (entry, page, access) in [
                (first, 14, format.read | format.write),
                (first.plus(8), 15, format.read),
            ] {
                let expected = program.object(page).raw() | format.page | access;
                assert_eq!(program.core.mem().read_entry(entry), expected);
                let mapping = program.core.cap(program.slot(page)).mapping().unwrap();
                assert_eq!((mapping.entry, mapping.reader), (entry, Reader::Iommu));
            }
        });
    }

    #[test]
    fn a_device_space_has_no_half_of_the_kernel() {
        with_program(|mut program| {
            program.retype(ObjectType::DeviceSpace, 1, 10);
            let (space, size) = program.core.cap(program.slot(10)).object().unwrap();
            assert_eq!(size.bytes(), 8192);
            assert!(program.core.mem().is_zero(space, 8192));
        });
    }

    #[test]
    fn mapping_for_a_device_checks_in_the_order_of_the_specification() {
        with_iommu(|program| {
            let mut program = with_space(program);
            let device = program.slot(20);
            let (start, size) = (PhysAddr::new(1 << 40), crate::addr::SizeBits::PAGE);
            program.core.boot_untyped(device, start, size, true);
            let target = program
                .core
                .slots(program.table, 21, Count::new(1).unwrap());
            let run = program
                .core
                .retype(device, ObjectType::Page, target.unwrap(), &mut steps(1));
            assert_eq!(run, Ok(Progress::Done));
            let read_only = (program.slot(15), program.slot(22));
            program
                .core
                .copy(read_only.0, read_only.1, READ, 0)
                .unwrap();

            let refused = [0x80_0000_0000, 0x7fff_ffff_e000, 0xfee0_0000, 0xfeef_f000];
            for (page, address, access, error) in [
                (50, HERE + 1, Rights::NONE, Error::InvalidAddress),
                (50, HERE, Rights::NONE, Error::InvalidAccess),
                (50, refused[0], Rights::ALL, Error::EmptySlot),
                (10, refused[0], Rights::ALL, Error::WrongKind),
                (21, refused[0], Rights::ALL, Error::InvalidAddress),
                (14, refused[1], READ, Error::InvalidAddress),
                (14, refused[2], READ, Error::InvalidAddress),
                (14, refused[3], READ, Error::InvalidAddress),
                // One that programs can execute, and device memory.
                (14, HERE, Rights::ALL, Error::InvalidAccess),
                (21, HERE, READ, Error::InvalidAccess),
                (22, HERE, READ_WRITE, Error::InvalidAccess),
                (22, 0x7f_ffff_f000, READ, Error::NoPageTable),
                (22, 0xfedf_f000, READ, Error::NoPageTable),
                (22, 0xfef0_0000, READ, Error::NoPageTable),
            ] {
                let result = map(&mut program, page, address, access);
                assert_eq!(result, Err(error), "{page} at {address:#x}");
            }
            let (page, space) = (program.slot(21), program.slot(10));
            let address = ProgramAddr::new(HERE).unwrap();
            let result = program.core.map_page(page, space, address, READ, true);
            assert_eq!(result, Err(Error::InvalidAccess));

            assert_eq!(map(&mut program, 14, HERE, READ), Ok(()));
            let again = map(&mut program, 14, 0, READ);
            assert_eq!(again, Err(Error::AlreadyMapped));
            let other = map(&mut program, 22, HERE, READ);
            assert_eq!(other, Err(Error::AddressInUse));

            let mut map_table = |table: u64, address| {
                let (table, space) = (program.slot(table), program.slot(10));
                let address = ProgramAddr::new(address).unwrap();
                program.core.map_table(table, space, address)
            };
            assert_eq!(map_table(50, refused[0]), Err(Error::EmptySlot));
            assert_eq!(map_table(14, refused[0]), Err(Error::WrongKind));
            // The slots 11 to 13 are mapped already, and this comes first.
            for address in refused {
                assert_eq!(map_table(11, address), Err(Error::InvalidAddress));
            }
            assert_eq!(map_table(11, HERE), Err(Error::AlreadyMapped));
        });
    }

    #[test]
    fn everything_that_an_iommu_may_remember_is_announced() {
        with_iommu(|program| {
            let mut program = with_space(program);
            // The three tables. A new object changes nothing.
            let is_set = is_announced(&mut program);
            assert!(is_set);
            // An IOMMU may remember that nothing was there.
            map(&mut program, 14, HERE, READ).unwrap();
            assert!(is_announced(&mut program));
            assert_eq!(map(&mut program, 15, HERE, READ), Err(Error::AddressInUse));
            assert!(!is_announced(&mut program));
            program.core.unmap(program.slot(14)).unwrap();
            assert!(is_announced(&mut program));
            program.core.unmap(program.slot(14)).unwrap();
            assert!(!is_announced(&mut program));

            // A table that is not mapped any more, but keeps what is in it.
            map(&mut program, 14, HERE, READ).unwrap();
            program.core.unmap(program.slot(12)).unwrap();
            assert!(is_announced(&mut program));
            program.core.unmap(program.slot(13)).unwrap();
            assert!(is_announced(&mut program), "the Page was mapped there");

            // Any capability for a DeviceSpace can be the one of a connection.
            let (space, copy) = (program.slot(10), program.slot(20));
            program.core.copy(space, copy, Rights::NONE, 0).unwrap();
            assert!(!is_announced(&mut program));
            program.core.delete(copy);
            assert!(is_announced(&mut program));
            program.core.delete(space);
            assert!(is_announced(&mut program));
            let top = program.core.cap(program.slot(11));
            assert_eq!(top.mapping(), None, "its table is gone");
        });
    }

    #[test]
    fn no_ram_is_cleared_before_the_iommus_have_forgotten_it() {
        with_iommu(|mut program| {
            program.retype(ObjectType::DeviceSpace, 1, 10);
            program.core.delete(program.slot(10));
            assert!(!program.core.take_flush());
            let untyped = program.slot(4);
            let one = Count::new(1).unwrap();
            let target = program.core.slots(program.table, 10, one).unwrap();
            let mut budget = steps(100);
            let mut run = |program: &mut Program| {
                let page = ObjectType::Page;
                let run = program.core.retype(untyped, page, target, &mut budget);
                (run, budget.left())
            };
            assert_eq!(run(&mut program), (Ok(Progress::Unfinished), 100));
            assert_eq!(run(&mut program), (Ok(Progress::Unfinished), 100));
            assert!(is_announced(&mut program));
            assert_eq!(run(&mut program), (Ok(Progress::Unfinished), 98));
            assert_eq!(run(&mut program), (Ok(Progress::Done), 98));
        });
    }

    #[test]
    fn without_an_iommu_nobody_has_to_forget() {
        with_program(|program| {
            let mut program = with_space(program);
            map(&mut program, 14, HERE, READ).unwrap();
            program.core.unmap(program.slot(14)).unwrap();
            program.core.delete(program.slot(10));
            assert!(!is_announced(&mut program));
        });
    }

    #[test]
    fn the_kinds_differ_in_what_they_refuse_and_in_their_messages() {
        for place in [0, REFUSED - 1, 0xff, 0x200, u16::MAX] {
            assert!(!IOMMU.refuses(place) && !INTEL.refuses(place), "{place}");
        }
        for place in [0x100, 0x1ff] {
            assert!(!IOMMU.refuses(place) && INTEL.refuses(place), "{place}");
        }
        assert!(IOMMU.refuses(REFUSED) && INTEL.refuses(REFUSED));
        assert_eq!(IOMMU.message_address(), 0xfee0_0000);
        assert_eq!(INTEL.message_address(), 0xfee0_0018);
        assert!(!IOMMU.reads_past_caches() && INTEL.reads_past_caches());
    }

    /// Which parts of the RAM hold what the processor has written, for sure.
    #[derive(Default)]
    struct Settled(BTreeSet<u64>);

    impl Settled {
        /// Reports whether this is so for all entries of a table.
        fn has_table(&self, table: PhysAddr) -> bool {
            let start = table.raw();
            (start..start + 4096)
                .step_by(64)
                .all(|line| self.0.contains(&line))
        }

        /// Follows what a window has done, one step after the other. As soon as an entry
        /// leads to a table, an IOMMU can use that one.
        fn follow(&mut self) {
            for event in events::take() {
                match event {
                    Event::Write(start, len) => {
                        let first = start.raw() / 64 * 64;
                        let end = start.raw() + len;
                        self.0.retain(|line| *line < first || end <= *line);
                    }
                    Event::Entry(at, value) => {
                        self.0.remove(&(at.raw() / 64 * 64));
                        if MACHINE.device_tables.tables.contains(&(value & 0xfff)) {
                            let table = crate::machine::target(value);
                            assert!(self.has_table(table), "{table:?} is not in RAM");
                        }
                    }
                    Event::Line(line) => {
                        self.0.insert(line.raw());
                    }
                }
            }
        }

        /// Checks all tables under a top table.
        fn check(&self, program: &Program, table: PhysAddr, level: u32) {
            assert!(self.has_table(table), "{table:?} at level {level}");
            for index in 0..512 {
                let value = program.core.mem().read_entry(entry_at(table, index));
                if value != 0 && level > 1 {
                    self.check(program, crate::machine::target(value), level - 1);
                }
            }
        }
    }

    /// Whatever happens, an IOMMU that reads past the caches finds in RAM what the processor
    /// has written: when a table can be reached for the first time, and after each work.
    #[test]
    #[cfg_attr(miri, ignore = "it only looks at numbers, and Miri is slow")]
    fn no_table_for_devices_stays_in_the_caches() {
        let machine = Machine {
            iommu: Some(INTEL),
            device_tables: intel::TABLES,
            ..MACHINE
        };
        let mut counts = [0; 3];
        for seed in 1..=30 {
            let _ = events::take();
            with_program_on(machine, |mut program| {
                let mut settled = Settled::default();
                let mut numbers = Numbers(0x9e37_79b9_7f4a_7c15 ^ seed);
                program.add_devices();
                let devices = program.slot(crate::testing::DEVICES);
                let mut is_full = false;
                for _ in 0..500 {
                    // Slots 10 and 11 are for spaces, 12 to 19 for tables, 20 to 23 for
                    // Pages.
                    let space = program.slot(10 + numbers.below(4) / 3);
                    let index = 10 + numbers.below(14);
                    let slot = program.slot(index);
                    let address = numbers.below(4) << 12 | (numbers.below(6) / 5) << 21;
                    let address = ProgramAddr::new(address).unwrap();
                    match numbers.below(12) {
                        0..=2 => {
                            let kind = match index {
                                10 | 11 => ObjectType::DeviceSpace,
                                12..=19 => ObjectType::PageTable,
                                _ => ObjectType::Page,
                            };
                            let (untyped, one) = (program.slot(4), Count::new(1).unwrap());
                            if let Ok(target) = program.core.slots(program.table, index, one) {
                                let mut budget = steps(1000);
                                let result =
                                    program.core.retype(untyped, kind, target, &mut budget);
                                is_full = result == Err(Error::NotEnoughRam);
                            }
                        }
                        3..=6 => {
                            let table = program.slot(12 + numbers.below(8));
                            let result = program.core.map_table(table, space, address);
                            counts[0] += u32::from(result.is_ok());
                        }
                        7 | 8 => {
                            let page = program.slot(20 + numbers.below(4));
                            let result = program.core.map_page(page, space, address, READ, false);
                            counts[1] += u32::from(result.is_ok());
                        }
                        9 => {
                            let _ = program.core.unmap(slot);
                        }
                        10 if numbers.below(3) == 0 => program.core.delete(slot),
                        10 => {}
                        _ => {
                            let place = 0x20 + numbers.below(2);
                            let result = program.core.connect_device(devices, place, Some(space));
                            counts[2] += u32::from(result.is_ok());
                        }
                    }
                    let _ = program.core.take_iommu_work();
                    settled.follow();
                    for (_, top) in program.core.connected_devices().into_iter().flatten() {
                        settled.check(&program, top, 4);
                    }
                    // All RAM is used again.
                    if core::mem::take(&mut is_full) {
                        for index in 10..24 {
                            program.core.delete(program.slot(index));
                        }
                    }
                }
            });
        }
        assert!(counts.iter().all(|count| *count > 100), "{counts:?}");
    }

    #[test]
    fn nothing_is_written_back_if_every_iommu_looks_into_the_caches() {
        let Kind::Intel { unlimited, .. } = INTEL.kind else {
            panic!("this one is of Intel");
        };
        let kind = Kind::Intel {
            reads_past_caches: false,
            unlimited,
        };
        for kind in [Kind::Amd, kind] {
            let machine = Machine {
                iommu: Some(IommuFormat { kind, ..INTEL }),
                ..MACHINE
            };
            let _ = events::take();
            with_program_on(machine, |program| {
                let mut program = with_space(program);
                map(&mut program, 14, HERE, READ).unwrap();
                program.core.unmap(program.slot(14)).unwrap();
            });
            assert_eq!(events::take(), []);
        }
    }

    /// An entry for Intel does not need its level, but the check of rule 19 does.
    #[test]
    fn the_tables_for_intel_keep_all_rules() {
        let machine = Machine {
            iommu: Some(INTEL),
            device_tables: intel::TABLES,
            ..MACHINE
        };
        with_program_on(machine, |program| {
            let mut program = with_space(program);
            map(&mut program, 14, HERE, READ).unwrap();
            assert_eq!(program.broken_rule(), None);
        });
    }

    #[test]
    fn a_table_for_programs_stays_in_the_caches() {
        let machine = Machine {
            iommu: Some(INTEL),
            device_tables: intel::TABLES,
            ..MACHINE
        };
        with_program_on(machine, |mut program| {
            let _ = events::take();
            program.retype(ObjectType::PageTable, 3, 11);
            for index in 11..14 {
                let (table, space) = (program.slot(index), program.slot(3));
                let address = ProgramAddr::new(1 << 40).unwrap();
                program.core.map_table(table, space, address).unwrap();
            }
            program.core.unmap(program.slot(13)).unwrap();
            let events = events::take();
            assert!(!events.iter().any(|event| matches!(event, Event::Line(_))));
        });
    }

    #[test]
    fn a_table_can_serve_a_program_after_a_device() {
        with_iommu(|program| {
            let mut program = with_space(program);
            map(&mut program, 14, HERE, READ).unwrap();
            let (table, space) = (program.slot(13), program.slot(3));
            program.core.unmap(program.slot(12)).unwrap();
            // It still holds the Page, in the form for an IOMMU.
            program.core.unmap(table).unwrap();
            assert!(is_announced(&mut program));
            let address = ProgramAddr::new(1 << 40).unwrap();
            assert_eq!(program.core.map_table(table, space, address), Ok(()));
            assert!(!is_announced(&mut program));
            let mapping = program.core.cap(table).mapping().unwrap();
            assert_eq!(mapping.reader, Reader::Processor);
        });
    }

    #[test]
    fn a_thread_cannot_use_a_device_space() {
        with_program(|mut program| {
            program.retype(ObjectType::DeviceSpace, 1, 10);
            let (thread, space) = (program.slot(2), program.slot(10));
            for index in 1..=3 {
                let result = program.core.attach(thread, index, space);
                assert_eq!(result, Err(Error::WrongKind));
            }
            let copy = program.slot(11);
            program.core.copy(space, copy, Rights::NONE, 0).unwrap();
            assert_eq!(program.core.cap(copy), program.core.cap(space));
            assert!(matches!(program.core.cap(copy), Cap::DeviceSpace { .. }));
        });
    }
}

#[cfg(test)]
pub(crate) mod testing {
    extern crate std;

    use std::vec::Vec;

    /// Builds a table of the firmware whose sum is right. `content` follows the header.
    pub(crate) fn table(signature: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut table = std::vec![0x11; 36];
        table[..4].copy_from_slice(signature);
        table.extend_from_slice(content);
        let length = u32::try_from(table.len()).unwrap();
        table[4..8].copy_from_slice(&length.to_le_bytes());
        fix_sum(&mut table);
        table
    }

    /// Changes byte 9 so that all bytes add up to 0.
    pub(crate) fn fix_sum(table: &mut [u8]) {
        let sum = table.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
        table[9] = table[9].wrapping_sub(sum);
    }
}
