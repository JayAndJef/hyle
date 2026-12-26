//! What each device reaches before the first program runs.
//!
//! Most reach nothing. But the firmware goes on using some devices, and its table names the
//! [areas](Area) of RAM that these must reach. This module finds out which device reaches
//! which areas, and computes the page tables for that. The `kernel` crate takes the RAM and
//! writes the numbers there.
//!
//! **A set** is a choice out of all areas. All devices with the same areas share one set, and
//! so one top table. A device finds each area at its physical address.
//!
//! # Examples
//! An area of 8 KiB for the device at place 24:
//!
//! ```
//! use kcore::addr::PhysAddr;
//! use kcore::iommu::MAX_AREAS;
//! use kcore::iommu::areas::AreaSets;
//! use kcore::iommu::ivrs::Area;
//!
//! let mut areas = [None; MAX_AREAS];
//! let start = PhysAddr::new(0x8000_0000);
//! areas[0] = Some(Area { first: 24, last: 24, start, len: 0x2000, read: true, write: true });
//! let sets = AreaSets::new(&areas).unwrap();
//! assert_eq!((sets.count(), sets.of(24), sets.of(25)), (1, Some(0), None));
//!
//! // One table for each level. The last one maps the two Pages.
//! let tables = sets.tables(0);
//! assert_eq!(tables.count(), 4);
//! let at = PhysAddr::new(0x10_0000);
//! let pages = (0..512).filter(|index| tables.entry(3, *index, at) != 0);
//! assert_eq!(pages.count(), 2);
//! ```

use core::fmt;

use super::amd;
use super::ivrs::{Area, Description};
use super::reports::Place;
use super::{MAX_AREAS, Unusable};
use crate::addr::{PhysAddr, SizeBits};
use crate::cap::Rights;
use crate::machine::DeviceFormat;
use crate::paging::Level;

/// The most sets of areas. Each needs a [domain](super::amd) of its own.
pub const MAX_SETS: usize = 16;

/// The most tables for one set. Besides the top table, a table is needed only where an area
/// starts or ends within what one entry could map. That gives at most two for each area and
/// each of the three lower levels.
pub const MAX_TABLES: usize = 1 + 3 * 2 * MAX_AREAS;

impl Area {
    /// Reports whether any byte of the area lies in the `len` bytes from `start` on.
    #[must_use]
    pub const fn overlaps(&self, start: u64, len: u64) -> bool {
        let first = self.start.raw();
        first < start.saturating_add(len) && start < first.saturating_add(self.len)
    }
}

/// Says where the area is, and for which devices.
impl fmt::Display for Area {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let start = self.start.raw();
        let last = start.saturating_add(self.len).saturating_sub(1);
        write!(f, "{start:#x} to {last:#x} for ")?;
        let (first, last) = (Place(self.first), Place(self.last));
        if self.first == self.last {
            write!(f, "device {first}")
        } else {
            write!(f, "devices {first} to {last}")
        }
    }
}

/// How the page tables for areas look.
#[derive(Clone, Copy, Debug)]
pub struct AreaFormat {
    /// The bits of the entries.
    pub entries: DeviceFormat,
    /// Added to an entry above level 1 that maps something directly.
    pub large: u64,
    /// The most that one entry can map, as a power of 2.
    pub largest: u32,
}

impl AreaFormat {
    /// Reports whether an entry of this level can map something directly.
    const fn is_direct(&self, level: Level) -> bool {
        level.shift() <= self.largest
    }
}

/// Which places reach which areas.
#[derive(Clone, Copy, Debug)]
pub struct AreaSets {
    /// How the tables look.
    format: AreaFormat,
    /// All areas.
    areas: [Option<Area>; MAX_AREAS],
    /// The areas of each set, one bit for each. The sets come first, followed by zeros.
    sets: [u16; MAX_SETS],
}

impl AreaSets {
    /// Finds all sets, for tables that an IOMMU of AMD reads. The list can have gaps.
    ///
    /// # Errors
    /// `TooManySets` if there are more than [`MAX_SETS`].
    pub fn new(areas: &[Option<Area>; MAX_AREAS]) -> Result<Self, Unusable> {
        Self::with_format(areas, amd::AREAS)
    }

    /// Does the same for tables that look like this.
    ///
    /// # Errors
    /// `TooManySets`, and `LargeAreas` if a set needs more than [`MAX_TABLES`]. That cannot
    /// happen if one entry can map as much as in a table of AMD.
    pub fn with_format(
        areas: &[Option<Area>; MAX_AREAS],
        format: AreaFormat,
    ) -> Result<Self, Unusable> {
        let mut new = Self {
            format,
            areas: *areas,
            sets: [0; MAX_SETS],
        };
        // From one place to the next, the set changes only where an area begins or has ended.
        // So these places show every set.
        for area in areas.iter().flatten() {
            new.insert(new.areas_of(area.first))?;
            if let Some(next) = area.last.checked_add(1) {
                new.insert(new.areas_of(next))?;
            }
        }
        for set in 0..new.count() {
            if !new.tables(set).is_complete {
                return Err(Unusable::LargeAreas);
            }
        }
        Ok(new)
    }

    /// Adds a set, unless it is there already or empty.
    fn insert(&mut self, set: u16) -> Result<(), Unusable> {
        if set == 0 {
            return Ok(());
        }
        for place in &mut self.sets {
            if *place == 0 {
                *place = set;
            }
            if *place == set {
                return Ok(());
            }
        }
        Err(Unusable::TooManySets)
    }

    /// Returns the areas for the device at a place, one bit for each.
    fn areas_of(&self, place: u16) -> u16 {
        let mut set = 0;
        let mut bit = 1_u16;
        for area in &self.areas {
            if area.is_some_and(|area| area.first <= place && place <= area.last) {
                set |= bit;
            }
            bit = bit.wrapping_shl(1);
        }
        set
    }

    /// Returns how many sets there are.
    #[must_use]
    pub fn count(&self) -> u8 {
        let mut count: u8 = 0;
        for set in &self.sets {
            count = count.saturating_add(u8::from(*set != 0));
        }
        count
    }

    /// Returns the number of the set for the device at a place, or `None` if it reaches no
    /// area.
    #[must_use]
    pub fn of(&self, place: u16) -> Option<u8> {
        let wanted = self.areas_of(place);
        let mut number: u8 = 0;
        for set in &self.sets {
            if *set == wanted && wanted != 0 {
                return Some(number);
            }
            number = number.saturating_add(1);
        }
        None
    }

    /// Reports whether an entry above level 1 maps something directly.
    #[must_use]
    pub fn has_large_entries(&self) -> bool {
        let mut has_large_entries = false;
        for set in 0..self.count() {
            has_large_entries |= self.tables(set).has_large_entries();
        }
        has_large_entries
    }

    /// Returns the page tables for a set. For a number without a set, they map nothing.
    #[must_use]
    pub fn tables(&self, set: u8) -> AreaTables {
        let mut wanted = self.sets.get(usize::from(set)).copied().unwrap_or(0);
        let mut areas = self.areas;
        for area in &mut areas {
            if wanted & 1 == 0 {
                *area = None;
            }
            wanted = wanted.wrapping_shr(1);
        }
        AreaTables::new(areas, self.format)
    }
}

/// A page table: its level, and the first address that it is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Table {
    /// The level.
    level: Level,
    /// The address.
    first: u64,
}

/// The page tables for one set of areas. They lie one after the other in RAM, the top table
/// first.
///
/// An entry at any level maps everything that it is for, if the areas allow all of it the
/// same. So a large area does not need many tables: AMD's IOMMUs accept that in each table
/// (section 2.2.3 of the manual), and most of Intel's in one of level 2.
#[derive(Clone, Copy, Debug)]
pub struct AreaTables {
    /// How the tables look.
    format: AreaFormat,
    /// Whether there was room for all tables.
    is_complete: bool,
    /// The areas of the set.
    areas: [Option<Area>; MAX_AREAS],
    /// The tables.
    tables: [Option<Table>; MAX_TABLES],
}

impl AreaTables {
    /// Finds out which tables these areas need.
    fn new(areas: [Option<Area>; MAX_AREAS], format: AreaFormat) -> Self {
        let mut new = Self {
            format,
            is_complete: true,
            areas,
            tables: [None; MAX_TABLES],
        };
        let top = Level::Four;
        new.insert(Table {
            level: top,
            first: 0,
        });
        let mut above = top;
        while let Some(level) = above.below() {
            // What one table of this level is for, which is what one entry above it maps.
            let size = 1_u64.wrapping_shl(above.shift());
            for area in areas.iter().flatten() {
                let start = area.start.raw();
                let end = start.saturating_add(area.len);
                if format.is_direct(above) {
                    for edge in [start, end] {
                        let first = edge & !size.saturating_sub(1);
                        if new.access(first, size).is_none() {
                            new.insert(Table { level, first });
                        }
                    }
                    continue;
                }
                // Everything in the area needs a table. This ends at the latest when there is
                // no more room.
                let mut first = start & !size.saturating_sub(1);
                while first < end && new.is_complete {
                    new.insert(Table { level, first });
                    first = first.saturating_add(size);
                }
            }
            above = level;
        }
        new
    }

    /// Adds a table, unless it is there already.
    fn insert(&mut self, table: Table) {
        for place in &mut self.tables {
            if place.is_none() {
                *place = Some(table);
            }
            if *place == Some(table) {
                return;
            }
        }
        self.is_complete = false;
    }

    /// Does the work of [`AreaSets::has_large_entries`] for these tables.
    fn has_large_entries(&self) -> bool {
        for (table, item) in self.tables.iter().enumerate() {
            if item.is_none_or(|item| item.level == Level::One) {
                continue;
            }
            for index in 0..512 {
                let entry = self.entry(table, index, PhysAddr::new(0));
                if entry & self.format.large != 0 {
                    return true;
                }
            }
        }
        false
    }

    /// Returns what the areas allow in the `size` bytes from `first` on, or `None` if one of
    /// them starts or ends in between.
    fn access(&self, first: u64, size: u64) -> Option<Rights> {
        let end = first.saturating_add(size);
        let mut access = Rights {
            read: false,
            write: false,
            extra: false,
        };
        for area in self.areas.iter().flatten() {
            if !area.overlaps(first, size) {
                continue;
            }
            let start = area.start.raw();
            if first < start || start.saturating_add(area.len) < end {
                return None;
            }
            access.read |= area.read;
            access.write |= area.write;
        }
        Some(access)
    }

    /// Returns how many tables there are, at least 1. Each has 4 KiB.
    #[must_use]
    pub fn count(&self) -> usize {
        self.tables.iter().flatten().count()
    }

    /// Returns the size of a piece of RAM that has room for all tables.
    #[must_use]
    pub fn size(&self) -> SizeBits {
        let mut size = SizeBits::PAGE;
        let mut room = 1;
        while room < self.count()
            && let Some(double) = SizeBits::new(size.bits().saturating_add(1))
        {
            size = double;
            room = room.saturating_mul(2);
        }
        size
    }

    /// Returns the entry `index`, below 512, of a table. `start` is where the first table
    /// lies.
    #[must_use]
    pub fn entry(&self, table: usize, index: u16, start: PhysAddr) -> u64 {
        let Some(Table { level, first }) = self.tables.get(table).copied().flatten() else {
            return 0;
        };
        let size = 1_u64.wrapping_shl(level.shift());
        let first = first.saturating_add(size.saturating_mul(u64::from(index)));
        match self.access(first, size) {
            Some(access) if !access.read && !access.write => 0,
            Some(access) if self.format.is_direct(level) => {
                let is_large = level != Level::One;
                let large = if is_large { self.format.large } else { 0 };
                let entries = self.format.entries;
                entries.page_entry(PhysAddr::new(first), access) | large
            }
            _ => {
                let next = level.below().map(|level| Table { level, first });
                let mut address = start;
                for table in &self.tables {
                    if *table == next {
                        break;
                    }
                    address = address.plus(SizeBits::PAGE.bytes());
                }
                self.format.entries.table_entry(address, level)
            }
        }
    }
}

/// The first entries in the table of devices, before any device is connected.
#[derive(Clone, Copy, Debug)]
pub struct FirstEntries<'a> {
    /// Which device reaches which areas.
    pub sets: &'a AreaSets,
    /// The top table for each set.
    pub tops: &'a [PhysAddr; MAX_SETS],
    /// What the firmware says, for the places of the interrupt controllers.
    pub description: &'a Description,
    /// A top table without any entry.
    pub empty: PhysAddr,
}

impl FirstEntries<'_> {
    /// Returns the four words of the entry for a place.
    ///
    /// Some devices of the chipset have the same place as an interrupt controller. So such a
    /// place can have areas too.
    #[must_use]
    pub fn of(&self, place: u16) -> [u64; 4] {
        let set = self.sets.of(place);
        let top = set.and_then(|set| self.tops.get(usize::from(set)));
        let mut words = match (set, top) {
            (Some(set), Some(top)) => amd::device_with_areas(*top, set),
            _ => amd::blocked_device(self.empty),
        };
        for (_, controller) in self.description.controllers.iter().flatten() {
            if *controller == place {
                let [_, _, interrupts, _] = amd::interrupt_controller(self.empty);
                let [_, _, word, _] = &mut words;
                *word = interrupts;
            }
        }
        words
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::BTreeSet;
    use std::string::ToString;
    use std::vec::Vec;

    use super::*;
    use crate::iommu::intel;
    use crate::testing::Numbers;

    const PAGE: u64 = 4096;
    const START: PhysAddr = PhysAddr::new(0x7000_0000);

    fn area(first: u16, last: u16, start: u64, len: u64) -> Area {
        Area {
            first,
            last,
            start: PhysAddr::new(start),
            len,
            read: true,
            write: true,
        }
    }

    fn list(areas: &[Area]) -> [Option<Area>; MAX_AREAS] {
        let mut list = [None; MAX_AREAS];
        for (place, area) in list.iter_mut().zip(areas) {
            *place = Some(*area);
        }
        list
    }

    /// Follows the tables as an IOMMU does, by section 2.2.3 of AMD's manual. Returns where
    /// the address leads, and whether the device can read and write there.
    fn translate(tables: &AreaTables, address: u64) -> Option<(u64, bool, bool)> {
        let (mut table, mut level) = (0, 4);
        let (mut read, mut write) = (true, true);
        loop {
            let shift = 12 + 9 * (level - 1);
            let index = (address >> shift) & 511;
            let entry = tables.entry(table, u16::try_from(index).unwrap(), START);
            if entry & 1 == 0 {
                assert_eq!(entry, 0, "an entry that is not in use is 0");
                return None;
            }
            read &= entry >> 61 & 1 == 1;
            write &= entry >> 62 & 1 == 1;
            let target = entry & 0x000f_ffff_ffff_f000;
            let next = entry >> 9 & 7;
            // The bits 1 to 8, 52 to 58 and 63 are ignored or reserved.
            let coherent = entry >> 60 & 1;
            assert_eq!(entry & !(0x600f_ffff_ffff_fe01 | 1 << 60), 0);
            if next == 0 {
                assert_eq!(coherent, 1);
                assert_eq!(target % (1 << shift), 0, "not aligned for level {level}");
                return Some((target + address % (1 << shift), read, write));
            }
            // Bit 60 is reserved in an entry that leads to a table.
            assert_eq!(coherent, 0);
            assert_eq!(next, level - 1);
            assert_eq!(target % PAGE, 0);
            table = usize::try_from((target - START.raw()) / PAGE).unwrap();
            assert!(0 < table && table < tables.count());
            level = next;
        }
    }

    /// Compares the tables with the areas, at every address where something can change.
    fn check(tables: &AreaTables, areas: &[Area]) {
        let mut addresses = BTreeSet::from([0, (1 << 48) - PAGE]);
        for area in areas {
            let start = area.start.raw();
            let end = start + area.len;
            for edge in [start, end] {
                for size in [PAGE, 1 << 21, 1 << 30, 1 << 39] {
                    let block = edge / size * size;
                    addresses.extend([block, block + size]);
                    addresses.extend([block.saturating_sub(PAGE), block + size - PAGE]);
                }
            }
            addresses.insert(start + area.len / 2 / PAGE * PAGE);
        }
        for address in addresses.into_iter().filter(|address| *address < 1 << 48) {
            let around = || areas.iter().filter(|area| area.overlaps(address, 1));
            let read = around().any(|area| area.read);
            let write = around().any(|area| area.write);
            let expected = (read || write).then_some((address, read, write));
            assert_eq!(translate(tables, address), expected, "{address:#x}");
        }
    }

    #[test]
    fn devices_with_the_same_areas_share_a_set() {
        let areas = list(&[
            area(0x10, 0x20, 0x1000, PAGE),
            area(0x18, 0x18, 0x8000, PAGE),
            area(0x30, 0xffff, 0x1000, PAGE),
        ]);
        let sets = AreaSets::new(&areas).unwrap();
        assert_eq!(sets.count(), 3);
        assert_eq!(sets.of(0x0f), None);
        assert_eq!((sets.of(0x10), sets.of(0x17)), (Some(0), Some(0)));
        assert_eq!((sets.of(0x19), sets.of(0x20)), (Some(0), Some(0)));
        assert_eq!((sets.of(0x21), sets.of(0x2f)), (None, None));
        let (both, last) = (sets.of(0x18).unwrap(), sets.of(0x30).unwrap());
        assert_eq!(sets.of(0xffff), Some(last));
        check(&sets.tables(0), &[area(0, 0, 0x1000, PAGE)]);
        check(
            &sets.tables(both),
            &[area(0, 0, 0x1000, PAGE), area(0, 0, 0x8000, PAGE)],
        );
        check(&sets.tables(last), &[area(0, 0, 0x1000, PAGE)]);
    }

    #[test]
    fn without_areas_there_is_no_set() {
        let sets = AreaSets::new(&[None; MAX_AREAS]).unwrap();
        assert_eq!(
            (sets.count(), sets.of(0), sets.of(u16::MAX)),
            (0, None, None)
        );
        // Nobody asks for these, but they must do no harm.
        for number in [0, 15, 16, 255] {
            assert_eq!(sets.tables(number).count(), 1);
            check(&sets.tables(number), &[]);
        }
    }

    #[test]
    fn a_gap_in_the_list_does_no_harm() {
        let mut areas = list(&[area(1, 1, 0x1000, PAGE), area(2, 2, 0x5000, PAGE)]);
        areas[0] = None;
        let sets = AreaSets::new(&areas).unwrap();
        assert_eq!((sets.of(1), sets.of(2), sets.count()), (None, Some(0), 1));
        check(&sets.tables(0), &[area(2, 2, 0x5000, PAGE)]);
    }

    #[test]
    fn sixteen_sets_fit_and_seventeen_do_not() {
        // Each area alone is a set.
        let alone: Vec<Area> = (0..16).map(|n| area(2 * n, 2 * n, 0x1000, PAGE)).collect();
        let sets = AreaSets::new(&list(&alone)).unwrap();
        assert_eq!(
            (sets.count(), sets.of(0), sets.of(30)),
            (16, Some(0), Some(15))
        );
        // If two of them meet at one place, the areas of that place are one more.
        let mut meeting = alone;
        meeting[0].last = 2;
        meeting[1].last = 3;
        let result = AreaSets::new(&list(&meeting)).map(|sets| sets.count());
        assert_eq!(result, Err(Unusable::TooManySets));
    }

    #[test]
    fn large_areas_need_few_tables() {
        for (start, len, count) in [
            // One Page needs a table for each level.
            (0x1000, PAGE, 4),
            // 64 MiB from a multiple of 2 MiB on are 32 entries of level 2.
            (0x8000_0000, 64 << 20, 3),
            // Shifted by a Page, both ends need a table of level 1.
            (0x8000_1000, 64 << 20, 5),
            // A multiple of 1 GiB, and of 512 GiB.
            (3 << 30, 2 << 30, 2),
            (1 << 39, 1 << 39, 1),
            // The end of one table and the start of the next, at every level.
            ((1 << 39) - PAGE, 2 * PAGE, 7),
            (PAGE, (1 << 47) - PAGE, 4),
        ] {
            let areas = [area(0, 0, start, len)];
            let tables = AreaSets::new(&list(&areas)).unwrap().tables(0);
            assert_eq!(tables.count(), count, "{start:#x}, {len:#x}");
            let room = tables.size().bytes() / PAGE;
            let count = count as u64;
            assert!(count <= room && room < 2 * count, "{room} for {count}");
            check(&tables, &areas);
        }
    }

    #[test]
    fn areas_that_overlap_allow_what_one_of_them_allows() {
        let only = |read, write, start, len| Area {
            read,
            write,
            ..area(7, 7, start, len)
        };
        let areas = [
            only(true, false, 0x20_0000, 4 << 20),
            only(false, true, 0x40_0000, 4 << 20),
            only(false, true, 0x20_3000, PAGE),
            only(true, false, 0x100_0000, 2 << 20),
        ];
        let tables = AreaSets::new(&list(&areas)).unwrap().tables(0);
        check(&tables, &areas);
        assert_eq!(
            translate(&tables, 0x20_0000),
            Some((0x20_0000, true, false))
        );
        assert_eq!(translate(&tables, 0x20_3000), Some((0x20_3000, true, true)));
        assert_eq!(translate(&tables, 0x40_0000), Some((0x40_0000, true, true)));
        assert_eq!(
            translate(&tables, 0x60_0000),
            Some((0x60_0000, false, true))
        );
    }

    #[test]
    fn the_most_tables_fit() {
        // Each end lies in other tables than all others, at every level.
        let areas: Vec<Area> = (0..16)
            .map(|n| area(0, 0, ((4 * n + 1) << 39) + PAGE, 2 << 39))
            .collect();
        let tables = AreaSets::new(&list(&areas)).unwrap().tables(0);
        assert_eq!(tables.count(), MAX_TABLES);
        assert_eq!(tables.size().bytes(), 128 * PAGE);
        check(&tables, &areas);
    }

    /// Follows the tables as an IOMMU of Intel does, by section 9.8 of its manual. Returns
    /// where the address leads. All areas allow reading and writing.
    fn translate_for_intel(tables: &AreaTables, address: u64) -> Option<u64> {
        let (mut table, mut level) = (0, 4_u64);
        loop {
            let shift = 12 + 9 * (level - 1);
            let index = (address >> shift) & 511;
            let entry = tables.entry(table, u16::try_from(index).unwrap(), START);
            if entry == 0 {
                return None;
            }
            // R and W, and nothing that is reserved.
            assert_eq!(entry & 0b11, 0b11);
            let is_large = entry & 1 << 7 != 0;
            let target = entry & 0x000f_ffff_ffff_f000;
            // An entry for a table also names the level of that table.
            let below = if level == 1 || is_large { 0 } else { level - 1 };
            let expected = target | below << 52 | u64::from(is_large) << 7 | 0b11;
            assert_eq!(entry, expected);
            if level == 1 || is_large {
                assert_eq!(is_large, level == 2);
                assert_eq!(target % (1 << shift), 0);
                return Some(target + address % (1 << shift));
            }
            table = usize::try_from((target - START.raw()) / PAGE).unwrap();
            assert!(0 < table && table < tables.count());
            level -= 1;
        }
    }

    #[test]
    fn the_tables_for_intel_map_at_most_2_mib_at_once() {
        const BIG: u64 = 2 << 20;
        for (start, len, count, is_large) in [
            (0x1000, PAGE, 4, false),
            (0x8000_0000, 64 << 20, 3, true),
            (0x8000_1000, 64 << 20, 5, true),
            // Each GiB needs a table of its own.
            (3 << 30, 2 << 30, 4, true),
            ((1 << 39) - PAGE, 2 * PAGE, 7, false),
            (0x7000, 90 << 30, 95, true),
        ] {
            let area = area(0, 0, start, len);
            let sets = AreaSets::with_format(&list(&[area]), intel::AREAS).unwrap();
            assert_eq!(sets.has_large_entries(), is_large, "{start:#x}");
            let tables = sets.tables(0);
            assert_eq!(tables.count(), count, "{start:#x}, {len:#x}");
            let end = start + len;
            for address in [0, start - PAGE, end, end + BIG, 1 << 46] {
                assert_eq!(translate_for_intel(&tables, address), None, "{address:#x}");
            }
            for distance in [0, PAGE + 5, BIG - 1, BIG, len / 2, len - PAGE, len - 1] {
                if distance < len {
                    let address = start + distance;
                    assert_eq!(translate_for_intel(&tables, address), Some(address));
                }
            }
        }
        for len in [100 << 30, 1 << 46] {
            let areas = list(&[area(0, 0, 0x1000, len)]);
            let result = AreaSets::with_format(&areas, intel::AREAS);
            assert_eq!(result.map(|_| ()), Err(Unusable::LargeAreas));
        }
        let sets = AreaSets::new(&list(&[area(0, 0, 1 << 30, 1 << 30)])).unwrap();
        assert!(
            !sets.has_large_entries(),
            "for AMD, they are nothing special"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "it takes minutes, and there is no unsafe code here")]
    fn random_areas_are_mapped_exactly() {
        let mut numbers = Numbers(5);
        for _ in 0..300 {
            let areas: Vec<Area> = (0..1 + numbers.below(16))
                .map(|_| {
                    // Ends that often meet, at every level.
                    let mut pages = || {
                        let level = numbers.below(4);
                        ((1 + numbers.below(5)) << (9 * level)) + numbers.below(3)
                    };
                    let (start, len) = (pages() * PAGE, pages() * PAGE);
                    let kind = numbers.below(3);
                    let start = start.min((1 << 47) - len);
                    Area {
                        read: kind != 0,
                        write: kind != 1,
                        ..area(0, 0, start, len)
                    }
                })
                .collect();
            let tables = AreaSets::new(&list(&areas)).unwrap().tables(0);
            check(&tables, &areas);
        }
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "all 65,536 places are too many, and no unsafe code runs"
    )]
    fn every_place_has_the_right_first_entry() {
        let empty = PhysAddr::new(0x9000);
        let mut controllers = [None; crate::acpi::Controllers::MAX];
        controllers[0] = Some((33, 0xa0));
        controllers[1] = Some((34, 0x01));
        let description = Description {
            units: [None; crate::iommu::MAX_UNITS],
            controllers,
            areas: list(&[
                area(0xa0, 0xa1, 0x1000, PAGE),
                area(0xff, 0xff, 0x2000, PAGE),
            ]),
        };
        let sets = AreaSets::new(&description.areas).unwrap();
        let mut tops = [PhysAddr::new(0); MAX_SETS];
        tops[0] = PhysAddr::new(0x1_0000);
        tops[1] = PhysAddr::new(0x2_0000);
        let entries = FirstEntries {
            sets: &sets,
            tops: &tops,
            description: &description,
            empty,
        };
        for place in 0..=u16::MAX {
            let expected = match place {
                0x01 => amd::interrupt_controller(empty),
                0xa0 => {
                    let [first, second, _, last] = amd::device_with_areas(tops[0], 0);
                    [first, second, 0, last]
                }
                0xa1 => amd::device_with_areas(tops[0], 0),
                0xff => amd::device_with_areas(tops[1], 1),
                _ => amd::blocked_device(empty),
            };
            assert_eq!(entries.of(place), expected, "{place:#x}");
        }
    }

    #[test]
    fn an_area_says_where_it_is_and_whom_it_is_for() {
        let one = area(0xa0, 0xa0, 0x8000_0000, 0x2000);
        let text = "0x80000000 to 0x80001fff for device 00:14.0";
        assert_eq!(one.to_string(), text);
        let all = area(0, 0xffff, 0x1000, 0x1000);
        let text = "0x1000 to 0x1fff for devices 00:00.0 to ff:1f.7";
        assert_eq!(all.to_string(), text);
    }

    #[test]
    fn an_area_overlaps_what_shares_a_byte_with_it() {
        let area = area(0, 0, 0x2000, 0x2000);
        for (start, len, expected) in [
            (0, 0x2000, false),
            (0, 0x2001, true),
            (0x3000, 1, true),
            (0x3fff, 1, true),
            (0x4000, u64::MAX, false),
            (0, u64::MAX, true),
        ] {
            assert_eq!(area.overlaps(start, len), expected, "{start:#x}, {len:#x}");
        }
    }
}
