//! What devices can reach, and the parts of a computer that limit it: the IOMMUs.
//!
//! `docs/spec/device-spaces.md` says what programs can rely on, and
//! `docs/design/iommu.md` how the kernel does it.
//!
//! | Module | What it does |
//! |---|---|
//! | [`ivrs`] | Reads the table in which the firmware describes the IOMMUs of AMD |
//! | [`dmar`] | Reads the one for those of Intel, as far as the kernel needs it |
//! | [`areas`] | Finds out what each device reaches at the start, because the firmware needs it |
//! | [`amd`] | Computes what an IOMMU of AMD reads, and the order in which it gets it |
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
}

/// What the IOMMUs must be told. The kernel does all of it before a program runs and before
/// any RAM is used again (rule 22 of the invariants).
///
/// [`amd::Round`] turns this into steps.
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
    /// The computer has several groups of PCI buses.
    SeveralGroups,
    /// The IOMMUs are so old that they do not say what they can do.
    NoFeatures,
    /// The IOMMUs do not accept all addresses below 2^39.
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
        };
        f.write_str(reason)
    }
}

impl From<BootError> for Unusable {
    fn from(reason: BootError) -> Self {
        Self::Damaged(reason)
    }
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
}

impl<'a> Kept<'a> {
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
        }
    }
}

impl Iterator for Kept<'_> {
    type Item = Block;

    fn next(&mut self) -> Option<Block> {
        loop {
            let block = block_at(self.table, self.at).ok()??;
            self.at = self.at.saturating_add(block.len());
            let kept = match self.maker {
                Maker::Amd => ivrs::kept(block),
                Maker::Intel => dmar::kept(block),
            };
            if kept.is_some() {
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

    use std::string::ToString;

    use super::*;
    use crate::cap::{Cap, ObjectType, Reader, Rights};
    use crate::ops::{Count, Progress};
    use crate::paging::entry_at;
    use crate::testing::{MACHINE, Program, steps, with_iommu, with_program};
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
