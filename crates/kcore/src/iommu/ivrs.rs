//! The table IVRS, in which the firmware describes the IOMMUs of AMD.
//!
//! It consists of blocks, and some of them of entries. The numbers come from section 5.2
//! of AMD's manual about IOMMUs (48882, revision 3.10):
//!
//! ```text
//! 48 bytes     about all IOMMUs
//! block 10h    an IOMMU, and entries for the devices behind it
//! block 11h    the same IOMMU again, with more details
//! block 40h    the same IOMMU again, with devices that are not on PCI
//! block 20h    an area of RAM that devices must reach (also 21h and 22h)
//! ```
//!
//! [`Description::read`] only looks at bytes. Whatever they contain, it does not panic and
//! does not read outside them. It goes through the table three times, and for each entry
//! about an alias through at most 16 areas.
//!
//! **The kernel can only check what the table says.** If the firmware leaves out a
//! device, the IOMMU still blocks it. If it leaves out a whole IOMMU, nothing limits the
//! devices behind that one, and nobody notices.

use super::{MAX_AREAS, MAX_UNITS, Unusable, block_at};
use crate::acpi::{Controllers, whole_table};
use crate::addr::{PhysAddr, SizeBits};
use crate::boot::{Block, BootError};
use crate::bytes::{bytes_at, u16_at, u32_at, u64_at};

/// The letters with which the table starts.
pub(super) const SIGNATURE: [u8; 4] = *b"IVRS";

/// Where the first block starts (table 83).
pub(super) const FIRST_BLOCK: usize = 48;

/// How many bytes of registers an IOMMU has (section 3.4).
const REGISTERS: SizeBits = SizeBits::new(14).unwrap();

/// The same if it can count events. The address is a multiple of this then.
const REGISTERS_WITH_COUNTERS: SizeBits = SizeBits::new(19).unwrap();

/// Reports whether a table is the IVRS, from its first bytes.
#[must_use]
pub fn is_ivrs(header: &[u8]) -> bool {
    bytes_at(header, 0) == Some(SIGNATURE)
}

/// An IOMMU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unit {
    /// Its own place as a PCI device.
    pub place: u16,
    /// Where its registers are: a multiple of 16 KiB.
    pub registers: PhysAddr,
    /// What the firmware recommends for its control register: `HtTunEn` (bit 0), `PassPW`
    /// (1), `ResPassPW` (2), `Isoc` (3) and `Coherent` (5), as in table 95.
    pub flags: u8,
    /// The kind of block that this comes from. A higher one says more.
    kind: u8,
}

/// An area of RAM that some devices must reach, because the firmware uses them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    /// The first place of the devices.
    pub first: u16,
    /// The last one, which can be the same.
    pub last: u16,
    /// The first byte: a multiple of 4,096.
    pub start: PhysAddr,
    /// The number of bytes, also a multiple of 4,096.
    pub len: u64,
    /// Whether the devices can read there.
    pub read: bool,
    /// Whether they can write there.
    pub write: bool,
}

/// An entry that says that devices use the place of another one in their accesses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Alias {
    /// The first place of these devices.
    first: u16,
    /// The last one, which can be the same.
    last: u16,
    /// The place that the IOMMU sees.
    seen: u16,
}

/// What an IVRS says about a computer whose IOMMUs the kernel can use. Each list ends at
/// its first `None`.
///
/// # Examples
/// ```no_run
/// use kcore::acpi::Controllers;
/// use kcore::iommu::ivrs::Description;
///
/// # let (ivrs, madt): (&[u8], &[u8]) = (&[], &[]);
/// let controllers = Controllers::new(madt).unwrap();
/// let description = Description::read(ivrs).unwrap();
/// description.check_controllers(&controllers).unwrap();
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    /// The IOMMUs.
    pub units: [Option<Unit>; MAX_UNITS],
    /// The number of each interrupt controller, and the place from which it sends its
    /// interrupts.
    pub controllers: [Option<(u8, u16)>; Controllers::MAX],
    /// The areas for devices. The same area can be there several times, for different
    /// devices.
    pub areas: [Option<Area>; MAX_AREAS],
}

impl Description {
    /// Reads the IVRS.
    ///
    /// # Errors
    /// If the table is damaged, or if the kernel cannot use all of the IOMMUs. Each
    /// [`Unusable`] says when it is returned. `HiddenController` and `SeveralGroups` for
    /// other tables than this one are up to the caller.
    pub fn read(table: &[u8]) -> Result<Self, Unusable> {
        let table = whole_table(table, SIGNATURE)?;
        check_information(u32_at(table, 36).ok_or(BootError::TableCutShort)?)?;
        let mut description = Self {
            units: [None; MAX_UNITS],
            controllers: [None; Controllers::MAX],
            areas: [None; MAX_AREAS],
        };
        // Which blocks count is known only after the last one.
        let mut at = FIRST_BLOCK;
        while let Some(block) = block_at(table, at)? {
            description.add_unit(block)?;
            at = at.saturating_add(block.len());
        }
        if description.units.first().copied().flatten().is_none() {
            return Err(Unusable::NoUnit);
        }
        let mut at = FIRST_BLOCK;
        while let Some(block) = block_at(table, at)? {
            description.add_controllers(block)?;
            description.add_area(block)?;
            at = at.saturating_add(block.len());
        }
        // An alias can name a device whose area comes later in the table. The areas for
        // aliases do not count here, because the IOMMU sees only one place.
        let named = description.areas;
        let mut at = FIRST_BLOCK;
        while let Some(block) = block_at(table, at)? {
            description.add_aliases(block, &named)?;
            at = at.saturating_add(block.len());
        }
        Ok(description)
    }

    /// Fails unless the table says for each interrupt controller of the MADT from which
    /// place it sends its interrupts.
    ///
    /// # Errors
    /// `HiddenController` with the number of the first one that is missing.
    pub fn check_controllers(&self, controllers: &Controllers) -> Result<(), Unusable> {
        let mut index = 0;
        while let Some(number) = controllers.number(index) {
            let mut is_named = false;
            for controller in self.controllers.iter().flatten() {
                is_named |= controller.0 == number;
            }
            if !is_named {
                return Err(Unusable::HiddenController(number));
            }
            index = index.saturating_add(1);
        }
        Ok(())
    }

    /// Adds the IOMMU that a block describes. Of several blocks for the same one, the
    /// highest kind counts (section 4.5).
    fn add_unit(&mut self, block: &[u8]) -> Result<(), Unusable> {
        let Some(new) = unit(block)? else {
            return Ok(());
        };
        for item in &mut self.units {
            match item {
                Some(old) if old.place == new.place => {
                    if old.kind == new.kind {
                        return Err(Unusable::WrongUnit);
                    }
                    if old.kind < new.kind {
                        *old = new;
                    }
                    return Ok(());
                }
                Some(old) if old.registers == new.registers => return Err(Unusable::WrongUnit),
                Some(_) => {}
                None => {
                    *item = Some(new);
                    return Ok(());
                }
            }
        }
        Err(Unusable::TooManyUnits)
    }

    /// Returns the entries of a block, or no bytes if it describes no IOMMU or a higher
    /// kind of block describes the same one.
    fn entries<'a>(&self, block: &'a [u8]) -> Result<&'a [u8], Unusable> {
        let Some(new) = unit(block)? else {
            return Ok(&[]);
        };
        let mut counts = false;
        for unit in self.units.iter().flatten() {
            counts |= *unit == new;
        }
        if counts {
            Ok(block.get(header(new.kind)..).unwrap_or(&[]))
        } else {
            Ok(&[])
        }
    }

    /// Adds the places of the interrupt controllers that a block names (tables 105 and
    /// 107).
    fn add_controllers(&mut self, block: &[u8]) -> Result<(), Unusable> {
        let entries = self.entries(block)?;
        let mut at = 0;
        while let Some(entry) = entry_at(entries, at)? {
            if entry.first() == Some(&0x48) && entry.get(7) == Some(&1) {
                let [number] = bytes_at(entry, 4).ok_or(BootError::TableCutShort)?;
                let place = u16_at(entry, 5).ok_or(BootError::TableCutShort)?;
                if !insert(&mut self.controllers, (number, place)) {
                    return Err(Unusable::TooManyControllers);
                }
            }
            at = at.saturating_add(entry.len());
        }
        Ok(())
    }

    /// Adds the area that a block describes (tables 109 to 111).
    fn add_area(&mut self, block: &[u8]) -> Result<(), Unusable> {
        let Some(area) = area(block)? else {
            return Ok(());
        };
        if insert(&mut self.areas, area) {
            Ok(())
        } else {
            Err(Unusable::TooManyAreas)
        }
    }

    /// Gives the areas in `named` also to the places that the IOMMU sees instead of
    /// those of their devices.
    fn add_aliases(
        &mut self,
        block: &[u8],
        named: &[Option<Area>; MAX_AREAS],
    ) -> Result<(), Unusable> {
        let entries = self.entries(block)?;
        let mut at = 0;
        while let Some(entry) = entry_at(entries, at)? {
            let next = at.saturating_add(entry.len());
            if let Some(alias) = alias(entry, entries.get(next..).unwrap_or(&[]))? {
                for area in named.iter().flatten() {
                    let concerns = area.first <= alias.last && alias.first <= area.last;
                    let has_it = area.first <= alias.seen && alias.seen <= area.last;
                    let new = Area {
                        first: alias.seen,
                        last: alias.seen,
                        ..*area
                    };
                    if concerns && !has_it && !insert(&mut self.areas, new) {
                        return Err(Unusable::TooManyAreas);
                    }
                }
            }
            at = next;
        }
        Ok(())
    }
}

/// Puts an item at the end of a list, unless it is there already. Returns `false` if
/// there is no room.
fn insert<T: Copy + PartialEq>(list: &mut [Option<T>], new: T) -> bool {
    for item in list {
        match item {
            Some(old) if *old == new => return true,
            Some(_) => {}
            None => {
                *item = Some(new);
                return true;
            }
        }
    }
    false
}

/// Checks what the table says about all IOMMUs together (table 86).
fn check_information(information: u32) -> Result<(), Unusable> {
    if information & 1 == 0 {
        return Err(Unusable::NoFeatures);
    }
    // These are the values that the manual allows, apart from 32 (offset 10h in section
    // 3.2).
    match (information >> 15) & 0x7f {
        40 | 48 | 64 => Ok(()),
        _ => Err(Unusable::ShortAddresses),
    }
}

/// Returns how many bytes come before the entries of a block about an IOMMU (table 87).
const fn header(kind: u8) -> usize {
    if kind == 0x10 { 24 } else { 40 }
}

/// Reads a block about an IOMMU. Returns `None` if it is about something else.
fn unit(block: &[u8]) -> Result<Option<Unit>, Unusable> {
    let short = BootError::TableCutShort;
    let [kind, flags] = bytes_at(block, 0).ok_or(short)?;
    if !matches!(kind, 0x10 | 0x11 | 0x40) {
        return Ok(None);
    }
    let block = block.get(..header(kind)).ok_or(short)?;
    let place = u16_at(block, 4).ok_or(short)?;
    let registers = PhysAddr::new(u64_at(block, 8).ok_or(short)?);
    let group = u16_at(block, 16).ok_or(short)?;
    let attributes = u32_at(block, 20).ok_or(short)?;
    if group != 0 {
        return Err(Unusable::SeveralGroups);
    }
    let end = registers.checked_add(REGISTERS.bytes());
    let is_possible = registers.raw() != 0
        && registers.is_aligned(REGISTERS)
        && end.is_some_and(|end| end.raw() <= SizeBits::MAX.bytes());
    if !is_possible {
        return Err(Unusable::WrongUnit);
    }
    // In the oldest kind of block, this bit means something else (tables 92 and 96).
    if kind != 0x10 && attributes & 1 != 0 {
        return Err(Unusable::NoTranslation);
    }
    Ok(Some(Unit {
        place,
        registers,
        flags,
        kind,
    }))
}

/// Reads a block about an area. Returns `None` if it is about something else, or if no
/// device may use the area.
fn area(block: &[u8]) -> Result<Option<Area>, Unusable> {
    let short = BootError::TableCutShort;
    let [kind, flags] = bytes_at(block, 0).ok_or(short)?;
    if !matches!(kind, 0x20..=0x22) {
        return Ok(None);
    }
    let place = u16_at(block, 4).ok_or(short)?;
    let other = u16_at(block, 6).ok_or(short)?;
    let group = u16_at(block, 8).ok_or(short)?;
    let start = u64_at(block, 16).ok_or(short)?;
    let len = u64_at(block, 24).ok_or(short)?;
    let (first, last) = match kind {
        0x20 => (0, u16::MAX),
        0x21 => (place, place),
        _ => (place, other),
    };
    if kind != 0x20 && group != 0 {
        return Err(Unusable::SeveralGroups);
    }
    // In an "exclusion range" the devices can do everything, whatever the other bits say.
    let is_excluded = flags & 8 != 0;
    let read = is_excluded || flags & 2 != 0;
    let write = is_excluded || flags & 4 != 0;
    if len == 0 || !(read || write) {
        return Ok(None);
    }
    let end = start.checked_add(len).ok_or(Unusable::WrongArea)?;
    if first > last || end > SizeBits::MAX.bytes() {
        return Err(Unusable::WrongArea);
    }
    let start = PhysAddr::new(start).align_down(SizeBits::PAGE);
    let end = PhysAddr::new(end)
        .align_up(SizeBits::PAGE)
        .ok_or(Unusable::WrongArea)?;
    Ok(Some(Area {
        first,
        last,
        start,
        len: end.raw().saturating_sub(start.raw()),
        read,
        write,
    }))
}

/// Returns the entry of a block that starts at `at`, or `None` at the end of the block.
/// Every entry has at least 4 bytes.
fn entry_at(entries: &[u8], at: usize) -> Result<Option<&[u8]>, BootError> {
    if at >= entries.len() {
        return Ok(None);
    }
    let rest = entries.get(at..).unwrap_or(&[]);
    // The kind decides the length (tables 101 and 108).
    let length = match rest.first() {
        Some(0..0x40) => 4,
        Some(0x40..0x80) => 8,
        Some(0xf0) => {
            let [length] = bytes_at(rest, 21).ok_or(BootError::TableCutShort)?;
            usize::from(length).saturating_add(22)
        }
        // Nobody knows how long this is, so what follows cannot be read either.
        _ => return Err(BootError::TableCutShort),
    };
    rest.get(..length).map(Some).ok_or(BootError::TableCutShort)
}

/// Reads an entry about an alias. `rest` is what follows it, because the end of a range
/// is an entry of its own (table 105). Returns `None` for all other entries.
fn alias(entry: &[u8], rest: &[u8]) -> Result<Option<Alias>, BootError> {
    let kind = entry.first();
    if !matches!(kind, Some(0x42 | 0x43)) {
        return Ok(None);
    }
    let first = u16_at(entry, 1).ok_or(BootError::TableCutShort)?;
    let seen = u16_at(entry, 5).ok_or(BootError::TableCutShort)?;
    let last = if kind == Some(&0x42) {
        first
    } else if rest.first() == Some(&4) {
        u16_at(rest, 1).ok_or(BootError::TableCutShort)?
    } else {
        return Err(BootError::TableCutShort);
    };
    Ok(Some(Alias { first, last, seen }))
}

/// Returns the addresses that a block names, if it names any. This does not check
/// whether the kernel can use them.
pub(super) fn kept(block: &[u8]) -> Option<Block> {
    let (start, len) = match block.first()? {
        0x10 | 0x11 | 0x40 => {
            let start = u64_at(block, 8)?;
            if start == 0 {
                return None;
            }
            // Only a register says whether the IOMMU can count events. Without that, some
            // addresses are kept that belong to nobody.
            let has_room = PhysAddr::new(start).is_aligned(REGISTERS_WITH_COUNTERS);
            let size = if has_room {
                REGISTERS_WITH_COUNTERS
            } else {
                REGISTERS
            };
            (start, size.bytes())
        }
        0x20..=0x22 => (u64_at(block, 16)?, u64_at(block, 24)?),
        _ => return None,
    };
    Some(Block {
        start: PhysAddr::new(start),
        // What lies after the last address cannot be used anyway.
        len: len.min(u64::MAX.saturating_sub(start)),
    })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::iommu::Kept;
    use crate::iommu::testing::{fix_sum, table};

    /// What QEMU says about all IOMMUs: they have features, and addresses have 64 bits.
    const INFORMATION: u32 = 1 | 2 << 5 | 52 << 8 | 64 << 15;

    fn ivrs_with(information: u32, blocks: &[&[u8]]) -> Vec<u8> {
        let mut content = information.to_le_bytes().to_vec();
        content.extend([0; 8]);
        content.extend(blocks.concat());
        table(b"IVRS", &content)
    }

    fn ivrs(blocks: &[&[u8]]) -> Vec<u8> {
        ivrs_with(INFORMATION, blocks)
    }

    /// Builds a block about an IOMMU with these entries.
    fn unit(kind: u8, place: u16, registers: u64, entries: &[&[u8]]) -> Vec<u8> {
        let mut block = std::vec![kind, 0xb0, 0, 0];
        block.extend(place.to_le_bytes());
        block.extend(0x40_u16.to_le_bytes());
        block.extend(registers.to_le_bytes());
        block.extend([0; 8]);
        if kind != 0x10 {
            block.extend([0x77; 16]);
        }
        block.extend(entries.concat());
        let length = u16::try_from(block.len()).unwrap();
        block[2..4].copy_from_slice(&length.to_le_bytes());
        block
    }

    /// Builds a block about an area.
    fn area(kind: u8, flags: u8, places: (u16, u16), start: u64, len: u64) -> Vec<u8> {
        let mut block = std::vec![kind, flags, 32, 0];
        block.extend(places.0.to_le_bytes());
        block.extend(places.1.to_le_bytes());
        block.extend([0; 8]);
        block.extend(start.to_le_bytes());
        block.extend(len.to_le_bytes());
        block
    }

    fn controller(number: u8, place: u16) -> [u8; 8] {
        let [low, high] = place.to_le_bytes();
        [0x48, 0, 0, 0xd7, number, low, high, 1]
    }

    fn alias(kind: u8, first: u16, seen: u16) -> [u8; 8] {
        let ([a, b], [c, d]) = (first.to_le_bytes(), seen.to_le_bytes());
        [kind, a, b, 0, 0, c, d, 0]
    }

    fn end(last: u16) -> [u8; 4] {
        let [low, high] = last.to_le_bytes();
        [4, low, high, 0]
    }

    fn error(table: &[u8]) -> Unusable {
        Description::read(table).unwrap_err()
    }

    /// The units, the interrupt controllers and the areas of a table.
    fn read(blocks: &[&[u8]]) -> (Vec<Unit>, Vec<(u8, u16)>, Vec<Area>) {
        let description = Description::read(&ivrs(blocks)).unwrap();
        (
            description.units.into_iter().flatten().collect(),
            description.controllers.into_iter().flatten().collect(),
            description.areas.into_iter().flatten().collect(),
        )
    }

    /// What QEMU describes: the same IOMMU twice, the devices behind it, and the
    /// interrupt controller at 00:14.0.
    fn qemu() -> Vec<u8> {
        let entries: [&[u8]; 2] = [&[2, 0x80, 0, 0], &controller(0, 0xa0)];
        ivrs(&[
            &unit(0x10, 0x10, 0xfed8_0000, &entries),
            &unit(0x11, 0x10, 0xfed8_0000, &entries),
        ])
    }

    /// Builds a MADT with interrupt controllers that have these numbers.
    fn controllers(numbers: &[u8]) -> Controllers {
        let mut content = std::vec![0; 8];
        for (index, number) in (1..).zip(numbers) {
            content.extend([
                1,
                12,
                *number,
                0,
                0,
                0x10 * index,
                0,
                0,
                24 * index,
                0,
                0,
                0,
            ]);
        }
        Controllers::new(&table(b"APIC", &content)).unwrap()
    }

    #[test]
    fn the_table_of_qemu() {
        let description = Description::read(&qemu()).unwrap();
        let unit = Unit {
            place: 0x10,
            registers: PhysAddr::new(0xfed8_0000),
            flags: 0xb0,
            kind: 0x11,
        };
        assert_eq!(description.units[..2], [Some(unit), None]);
        assert_eq!(description.controllers[..2], [Some((0, 0xa0)), None]);
        assert_eq!(description.areas, [None; MAX_AREAS]);
        assert_eq!(description.check_controllers(&controllers(&[0])), Ok(()));
        assert!(is_ivrs(&qemu()) && !is_ivrs(b"IVR") && !is_ivrs(b"DMAR"));
    }

    #[test]
    fn every_interrupt_controller_needs_a_place() {
        let entries: [&[u8]; 4] = [
            &controller(33, 0xa0),
            // The same again, a timer (HPET), and one at another place.
            &controller(33, 0xa0),
            &[0x48, 0, 0, 0, 34, 0xa0, 0, 2],
            &controller(35, 1),
        ];
        let table = ivrs(&[&unit(0x11, 2, 0x4000, &entries)]);
        let description = Description::read(&table).unwrap();
        assert_eq!(
            description.controllers[..3],
            [Some((33, 0xa0)), Some((35, 1)), None]
        );
        let check = |numbers: &[u8]| description.check_controllers(&controllers(numbers));
        assert_eq!(check(&[35, 33]), Ok(()));
        assert_eq!(check(&[33, 34]), Err(Unusable::HiddenController(34)));
        assert_eq!(check(&[0]), Err(Unusable::HiddenController(0)));
    }

    #[test]
    fn the_block_that_says_most_counts() {
        let [old, new, newest] = [0x10, 0x11, 0x40]
            .map(|kind| unit(kind, 2, 0x4000, &[&controller(kind, u16::from(kind))]));
        for order in [
            [&old, &new, &newest],
            [&newest, &old, &new],
            [&new, &newest, &old],
        ] {
            let (units, controllers, _) = read(&order.map(|block| &block[..]));
            assert_eq!((units.len(), units[0].kind), (1, 0x40));
            assert_eq!(controllers, [(0x40, 0x40)]);
        }
        // Another IOMMU has only an old block, and that one counts too.
        let other = unit(0x10, 0x6002, 0x8000, &[&controller(9, 9)]);
        let (units, controllers, _) = read(&[&old, &other, &new]);
        assert_eq!(units.len(), 2);
        assert_eq!(controllers, [(9, 9), (0x11, 0x11)]);
    }

    #[test]
    fn areas_name_their_devices() {
        let (_, _, areas) = read(&[
            &unit(0x11, 2, 0x4000, &[]),
            &area(0x20, 0b0011, (7, 8), 0x1000, 0x1000),
            // Rounded to whole pages.
            &area(0x21, 0b0101, (7, 8), 0x2fff, 2),
            &area(0x22, 0b0111, (7, 8), 0x5000, 0x2000),
            // An "exclusion range" allows everything.
            &area(0x21, 0b1000, (9, 0), (1 << 47) - 0x1000, 0x1000),
            // The same again, one that no device may use, and one without bytes.
            &area(0x22, 0b0111, (7, 8), 0x5000, 0x2000),
            &area(0x20, 0, (0, 0), 0x9000, 0x1000),
            &area(0x20, 0b0111, (0, 0), 0x9000, 0),
        ]);
        let expected = |first, last, start, len, read, write| Area {
            first,
            last,
            start: PhysAddr::new(start),
            len,
            read,
            write,
        };
        assert_eq!(
            areas,
            [
                expected(0, 0xffff, 0x1000, 0x1000, true, false),
                expected(7, 7, 0x2000, 0x2000, false, true),
                expected(7, 8, 0x5000, 0x2000, true, true),
                expected(9, 9, (1 << 47) - 0x1000, 0x1000, true, true),
            ]
        );
    }

    #[test]
    fn the_place_that_the_iommu_sees_gets_the_area_too() {
        let entries: [&[u8]; 7] = [
            &alias(0x42, 0x300, 0x20),
            &alias(0x43, 0x400, 0x28),
            &end(0x4ff),
            // Its area has this place already.
            &alias(0x42, 0x410, 0x411),
            // Nobody has an area for this one.
            &alias(0x42, 0x600, 0x30),
            // These have bytes at the same place that mean something else.
            &alias(0x46, 0x300, 0x99),
            // The areas do not go on from the place that the IOMMU sees.
            &alias(0x42, 0x20, 0x77),
        ];
        let blocks: [&[u8]; 3] = [
            &area(0x21, 7, (0x300, 0), 0x1000, 0x1000),
            &unit(0x11, 2, 0x4000, &entries),
            &area(0x22, 7, (0x410, 0x411), 0x2000, 0x1000),
        ];
        let (_, _, areas) = read(&blocks);
        let places: Vec<_> = areas
            .iter()
            .map(|area| (area.first, area.last, area.start.raw()))
            .collect();
        let expected = [
            (0x300, 0x300, 0x1000),
            (0x410, 0x411, 0x2000),
            (0x20, 0x20, 0x1000),
            (0x28, 0x28, 0x2000),
        ];
        assert_eq!(places, expected);
        // A range must end right after it has begun.
        for rest in [
            &[&alias(0x43, 1, 2)[..], &[0; 4][..], &end(9)[..]][..],
            &[&alias(0x43, 1, 2)],
        ] {
            let table = ivrs(&[&unit(0x11, 2, 0x4000, rest)]);
            assert_eq!(error(&table), Unusable::Damaged(BootError::TableCutShort));
        }
    }

    #[test]
    fn iommus_that_the_kernel_cannot_use_are_refused() {
        let good = unit(0x11, 2, 0x4000, &[]);
        for (information, expected) in [
            (INFORMATION & !1, Err(Unusable::NoFeatures)),
            (1 | 32 << 15, Err(Unusable::ShortAddresses)),
            (1, Err(Unusable::ShortAddresses)),
            (1 | 39 << 15, Err(Unusable::ShortAddresses)),
            (1 | 40 << 15, Ok(())),
            (1 | 48 << 15 | 1 << 22, Ok(())),
        ] {
            let table = ivrs_with(information, &[&good]);
            assert_eq!(Description::read(&table).map(drop), expected);
        }
        assert_eq!(error(&ivrs(&[])), Unusable::NoUnit);
        assert_eq!(
            error(&ivrs(&[&area(0x20, 7, (0, 0), 0, 1)])),
            Unusable::NoUnit
        );

        let mut other_group = good.clone();
        other_group[16] = 1;
        assert_eq!(
            error(&ivrs(&[&good, &other_group])),
            Unusable::SeveralGroups
        );
        let mut other_group = area(0x21, 7, (0, 0), 0x1000, 0x1000);
        other_group[9] = 1;
        assert_eq!(
            error(&ivrs(&[&good, &other_group])),
            Unusable::SeveralGroups
        );
        // For all devices, these bytes have no meaning.
        other_group[0] = 0x20;
        assert!(Description::read(&ivrs(&[&good, &other_group])).is_ok());

        let mut without_tables = good.clone();
        without_tables[20] = 1;
        assert_eq!(error(&ivrs(&[&without_tables])), Unusable::NoTranslation);
        // In the oldest kind of block, the same bit is about interrupts.
        let mut old = unit(0x10, 2, 0x4000, &[]);
        old[20] = 1;
        assert!(Description::read(&ivrs(&[&old])).is_ok());

        for registers in [0, 0x2000, 0x4001, 1 << 47, u64::MAX - 0x3fff] {
            let table = ivrs(&[&unit(0x11, 2, registers, &[])]);
            assert_eq!(error(&table), Unusable::WrongUnit);
        }
        // Twice the same block, and twice the same registers.
        assert_eq!(error(&ivrs(&[&good, &good])), Unusable::WrongUnit);
        let twin = unit(0x11, 3, 0x4000, &[]);
        assert_eq!(error(&ivrs(&[&good, &twin])), Unusable::WrongUnit);

        for wrong in [
            area(0x22, 7, (8, 7), 0x1000, 0x1000),
            area(0x20, 7, (0, 0), 1 << 47, 1),
            area(0x20, 7, (0, 0), u64::MAX, 2),
        ] {
            assert_eq!(error(&ivrs(&[&good, &wrong])), Unusable::WrongArea);
        }
    }

    #[test]
    fn each_list_has_a_limit() {
        let units: Vec<_> = (1..=9)
            .map(|n| unit(0x11, n, 0x4000 * u64::from(n), &[]))
            .collect();
        let units: Vec<&[u8]> = units.iter().map(Vec::as_slice).collect();
        assert_eq!(read(&units[..8]).0.len(), 8);
        assert_eq!(error(&ivrs(&units)), Unusable::TooManyUnits);

        let entries: Vec<_> = (0..9).map(|n| controller(n, 0xa0)).collect();
        let entries: Vec<&[u8]> = entries.iter().map(|entry| &entry[..]).collect();
        assert_eq!(read(&[&unit(0x11, 2, 0x4000, &entries[..8])]).1.len(), 8);
        let table = ivrs(&[&unit(0x11, 2, 0x4000, &entries)]);
        assert_eq!(error(&table), Unusable::TooManyControllers);

        let areas: Vec<_> = (0..17)
            .map(|n| area(0x21, 7, (n, 0), 0x1000, 0x1000))
            .collect();
        let mut blocks: Vec<&[u8]> = areas.iter().map(Vec::as_slice).collect();
        assert_eq!(
            error(&ivrs(&[&[units[0]], &blocks[..]].concat())),
            Unusable::TooManyAreas
        );
        blocks.pop();
        assert_eq!(read(&[&[units[0]], &blocks[..]].concat()).2.len(), 16);
        // There is no room for the area of an alias either.
        let with_alias = unit(0x11, 2, 0x4000, &[&alias(0x42, 3, 99)]);
        let table = ivrs(&[&[&with_alias[..]], &blocks[..]].concat());
        assert_eq!(error(&table), Unusable::TooManyAreas);
    }

    #[test]
    fn entries_of_any_kind_are_passed() {
        // A device that is not on PCI, with a name of 3 bytes.
        let mut named = std::vec![0xf0; 25];
        named[21] = 3;
        let controller = controller(7, 7);
        let entries: [&[u8]; 6] = [
            &[0; 4],
            &[1, 0, 0, 0],
            &named,
            &[0x3f; 4],
            &[0x7f; 8],
            &controller,
        ];
        let block = unit(0x40, 2, 0x4000, &entries);
        // Blocks of a kind that does not exist yet are passed too.
        assert_eq!(read(&[&[0x99, 0, 5, 0, 0], &block]).1, [(7, 7)]);
        let short = Unusable::Damaged(BootError::TableCutShort);
        for wrong in [
            &[0x80_u8; 8][..],
            &[2, 0, 0],
            &[0x48, 0, 0, 0],
            &named[..24],
            &named[..20],
        ] {
            let table = ivrs(&[&unit(0x40, 2, 0x4000, &[wrong])]);
            assert_eq!(error(&table), short);
        }
        for wrong in [
            &[0x11, 0, 0, 0][..],
            &[0x99, 0, 3, 0],
            &[0x99],
            &[0x99, 0, 200, 0],
            &[0x11, 0, 5, 0, 0],
            &[0x20, 7, 5, 0, 0],
        ] {
            assert_eq!(error(&ivrs(&[&block, wrong])), short, "{wrong:x?}");
        }
    }

    #[test]
    fn registers_and_areas_are_kept_whatever_else_is_wrong() {
        let kept = |table: &[u8]| -> Vec<(u64, u64)> {
            Kept::new(table)
                .map(|block| (block.start.raw(), block.len))
                .collect()
        };
        assert_eq!(kept(&qemu()), [(0xfed8_0000, 0x8_0000); 2]);
        // The kernel cannot use this computer's IOMMUs.
        let table = ivrs_with(
            0,
            &[
                &unit(0x10, 2, 0xfd20_0000, &[]),
                &unit(0x10, 3, 0xfd20_4000, &[]),
                &unit(0x10, 4, 0, &[]),
                &area(0x20, 0, (0, 0), 0x1234, 0x10),
                &area(0x22, 7, (9, 8), u64::MAX, 7),
                &[0x99, 0, 4, 0],
                &area(0x21, 7, (9, 8), 0x9000, 0x1000),
                &[0x11, 0, 3, 0],
                &unit(0x10, 5, 0x4000, &[]),
            ],
        );
        let expected = [
            (0xfd20_0000, 0x8_0000),
            (0xfd20_4000, 0x4000),
            (0x1234, 0x10),
            (u64::MAX, 0),
            (0x9000, 0x1000),
        ];
        assert_eq!(kept(&table), expected);
        assert_eq!(kept(b"APIC"), []);
    }

    #[test]
    fn damaged_tables_never_stop_the_kernel() {
        let entries: [&[u8]; 4] = [
            &controller(0, 0xa0),
            &alias(0x43, 1, 9),
            &end(3),
            &[2, 0, 0, 0],
        ];
        let good = ivrs(&[
            &unit(0x10, 2, 0x4000, &entries),
            &unit(0x40, 2, 0x4000, &entries),
            &area(0x22, 7, (1, 2), 0x1000, 0x1000),
        ]);
        assert!(Description::read(&good).is_ok());
        for length in 0..good.len() {
            assert!(Description::read(&good[..length]).is_err());
            assert_eq!(Kept::new(&good[..length]).count(), 0);
        }
        let step = if cfg!(miri) { 29 } else { 1 };
        for at in (0..good.len()).step_by(step) {
            for value in (0..=255).step_by(step) {
                let mut bad = good.clone();
                bad[at] = value;
                assert_eq!(Description::read(&bad).is_ok(), bad == good);
                // The same damage with a sum that is right.
                fix_sum(&mut bad);
                let _ = Description::read(&bad);
                assert!(Kept::new(&bad).count() <= bad.len() / 4);
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Returns some of the bytes, from the first one on.
    fn any_part(bytes: &[u8]) -> &[u8] {
        bytes.get(..kani::any()).unwrap_or(bytes)
    }

    /// Finding the next block or entry never panics, and each one starts further on, but not
    /// after the end. So going through a table always ends.
    #[kani::proof]
    fn any_step_through_an_ivrs_makes_progress() {
        let bytes: [u8; 32] = kani::any();
        let (bytes, at) = (any_part(&bytes), kani::any());
        if let Ok(Some(block)) = block_at(bytes, at) {
            assert!(block.len() >= 4 && at < bytes.len() && block.len() <= bytes.len() - at);
        }
        if let Ok(Some(entry)) = entry_at(bytes, at) {
            assert!(entry.len() >= 4 && at < bytes.len() && entry.len() <= bytes.len() - at);
        }
    }

    /// Whatever a block says, an IOMMU that is accepted has possible registers, and an area
    /// that is accepted consists of whole Pages below 2^47.
    #[kani::proof]
    fn any_block_of_an_ivrs_can_be_read() {
        let block: [u8; 44] = kani::any();
        let block = any_part(&block);
        if let Ok(Some(unit)) = unit(block) {
            assert!(unit.registers.raw() != 0 && unit.registers.is_aligned(REGISTERS));
        }
        if let Ok(Some(area)) = area(block) {
            assert!(area.first <= area.last && area.len > 0);
            assert!(area.start.is_aligned(SizeBits::PAGE) && area.len.is_multiple_of(4096));
            assert!(area.start.raw() + area.len <= SizeBits::MAX.bytes());
        }
        if let Some(kept) = kept(block) {
            assert!(kept.start.raw().checked_add(kept.len).is_some());
        }
    }

    /// Any entry of up to 12 bytes can be read as an alias, whatever follows it. A list
    /// takes a new item exactly if it has room or has the item already.
    #[kani::proof]
    #[kani::unwind(5)]
    fn any_alias_can_be_read_and_noted() {
        let (entry, rest): ([u8; 12], [u8; 6]) = (kani::any(), kani::any());
        if let Ok(Some(alias)) = alias(any_part(&entry), any_part(&rest)) {
            assert!(alias.first == alias.last || rest[0] == 4);
        }
        let old: [Option<(u8, u16)>; 3] = kani::any();
        let (mut list, new) = (old, kani::any());
        let has_place = old.iter().any(|item| item.is_none() || *item == Some(new));
        assert!(insert(&mut list, new) == has_place);
        assert!(!has_place || list.contains(&Some(new)));
    }
}
