//! Page tables: finding the entry for an address, filling and clearing entries,
//! and emptying a table that dies.
//!
//! The first 4,096 bytes of a PageTable, AddressSpace or DeviceSpace are the entries that
//! the processor or an IOMMU reads. The rest holds a **back link** for each entry:
//!
//! | Back link | The entry |
//! |---|---|
//! | 0 | Is empty |
//! | A slot, stored like the links of a slot | Belongs to the capability in it |
//! | All ones | Was made at boot, without a capability |
//!
//! The capability in turn stores the address of the entry. The functions here
//! change an entry, its back link and the capability together, which keeps rule 6
//! of the invariants. Emptying a table does not go into the tables below it, so
//! there is no recursion.

use abi::Error;

use crate::addr::{PhysAddr, ProgramAddr, SizeBits};
use crate::cap::{Cap, Mapping, Reader};
use crate::machine::{TableFormat, target};
use crate::mem::Window;
use crate::slot::{SlotAddr, decode_link, encode_link, load_cap, load_mapped, store_mapped};

/// How many entries a table has.
pub(crate) const ENTRIES: u64 = 512;

/// How many entries of an AddressSpace are for programs. The others are the
/// kernel's.
pub(crate) const PROGRAM_ENTRIES: u64 = 256;

/// How far the back link is behind its entry, which is also the size of all
/// entries together.
pub(crate) const LINKS: u64 = 4096;

/// The first address after those that the entries for programs cover.
const HALF: u64 = 1 << 47;

/// The back link of an entry that was made at boot. It differs from every slot,
/// because the address of a slot is a multiple of 64.
pub(crate) const MADE_AT_BOOT: u64 = u64::MAX;

/// The place of a table in the chain that leads to a Page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    /// Its entries map Pages.
    One,
    /// Its entries lead to tables of level 1.
    Two,
    /// Its entries lead to tables of level 2.
    Three,
    /// An AddressSpace or DeviceSpace. Its entries lead to tables of level 3.
    Four,
}

impl Level {
    /// Returns the level that the entries of this one lead to, or `None` if they
    /// map Pages.
    pub(crate) const fn below(self) -> Option<Self> {
        match self {
            Self::One => None,
            Self::Two => Some(Self::One),
            Self::Three => Some(Self::Two),
            Self::Four => Some(Self::Three),
        }
    }

    /// Returns the level whose entries lead to this one.
    const fn above(self) -> Option<Self> {
        match self {
            Self::One => Some(Self::Two),
            Self::Two => Some(Self::Three),
            Self::Three => Some(Self::Four),
            Self::Four => None,
        }
    }

    /// Returns the lowest bit of an address that chooses an entry here.
    pub(crate) const fn shift(self) -> u32 {
        match self {
            Self::One => 12,
            Self::Two => 21,
            Self::Three => 30,
            Self::Four => 39,
        }
    }

    /// Returns the position of the level in an array of all four.
    const fn position(self) -> usize {
        match self {
            Self::One => 0,
            Self::Two => 1,
            Self::Three => 2,
            Self::Four => 3,
        }
    }
}

/// Returns which entry of a table of this level an address uses. Always below
/// 512, and below 256 for the top table and an address of a program.
const fn index(address: u64, level: Level) -> u64 {
    (address >> level.shift()) & 511
}

/// Returns where entry `index` of a table is.
pub(crate) const fn entry_at(table: PhysAddr, index: u64) -> PhysAddr {
    table.plus(index.saturating_mul(8))
}

/// Reads the back link of an entry as it is stored.
pub(crate) fn load_back_link(mem: &Window, entry: PhysAddr) -> u64 {
    mem.read_word(entry.plus(LINKS))
}

/// Changes the back link of an entry, and nothing else.
fn store_back_link(mem: &mut Window, entry: PhysAddr, link: u64) {
    mem.write_word(entry.plus(LINKS), link);
}

/// Returns the slot whose capability is mapped at an entry. `None` if the entry
/// is empty or was made at boot.
fn owner(mem: &Window, entry: PhysAddr) -> Option<SlotAddr> {
    match load_back_link(mem, entry) {
        MADE_AT_BOOT => None,
        link => decode_link(link),
    }
}

/// Where the walk for an address ends.
pub(crate) struct Place {
    /// The last entry on the way.
    pub entry: PhysAddr,
    /// The level of the table that the entry is in. Above level 1, the entry is
    /// empty: the table below is missing.
    pub level: Level,
}

/// Goes down from the top table `top` towards `address`, as far as there are
/// tables. That is at most 4 steps.
fn walk(mem: &Window, top: PhysAddr, address: ProgramAddr) -> Place {
    let mut table = top;
    let mut level = Level::Four;
    loop {
        let entry = entry_at(table, index(address.raw(), level));
        let Some(below) = level.below() else {
            return Place { entry, level };
        };
        if load_back_link(mem, entry) == 0 {
            return Place { entry, level };
        }
        table = target(mem.read_entry(entry));
        level = below;
    }
}

/// Finds the empty entry that a Page at `address` needs.
///
/// # Errors
/// `NoPageTable` if a table on the way is missing, then `AddressInUse` if
/// something is mapped there.
pub(crate) fn place_for_page(
    mem: &Window,
    top: PhysAddr,
    address: ProgramAddr,
) -> Result<PhysAddr, Error> {
    let place = walk(mem, top, address);
    if place.level != Level::One {
        Err(Error::NoPageTable)
    } else if load_back_link(mem, place.entry) != 0 {
        Err(Error::AddressInUse)
    } else {
        Ok(place.entry)
    }
}

/// Finds the empty entry for the highest table that is missing on the way to
/// `address`.
///
/// # Errors
/// `AddressInUse` if no table is missing.
pub(crate) fn place_for_table(
    mem: &Window,
    top: PhysAddr,
    address: ProgramAddr,
) -> Result<Place, Error> {
    let place = walk(mem, top, address);
    if place.level == Level::One {
        Err(Error::AddressInUse)
    } else {
        Ok(place)
    }
}

/// Reports whether no entry of a PageTable is in use.
pub(crate) fn is_table_empty(mem: &Window, table: PhysAddr) -> bool {
    mem.is_zero(table.plus(LINKS), LINKS)
}

/// Maps the capability in `slot` at an empty entry, which gets this value.
///
/// An IOMMU can use the new entry at once. If it reads past the processor's caches, all of a
/// new PageTable must be in RAM before that. Whoever has cleared it did not do that.
pub(crate) fn connect(mem: &mut Window, slot: SlotAddr, mapping: Mapping, value: u64) {
    if mapping.reader == Reader::Iommu
        && let Cap::PageTable { object, .. } = load_cap(mem, slot)
    {
        mem.write_back(object, LINKS);
    }
    store_mapped(mem, slot, Some(mapping));
    store_back_link(mem, mapping.entry, encode_link(Some(slot)));
    mem.write_entry_for(mapping.reader, mapping.entry, value);
}

/// Undoes [`connect`]. The reader of the entry may still remember it, so the
/// caller must announce that old translations have to go.
pub(crate) fn disconnect(mem: &mut Window, slot: SlotAddr, entry: PhysAddr) {
    assert!(
        owner(mem, entry) == Some(slot),
        "the entry at {entry:?} does not belong to {slot:?}"
    );
    // The assertion says that the slot has a mapping, so the fallback never applies.
    let reader = load_mapped(mem, slot).map_or(Reader::Iommu, |mapping| mapping.reader);
    mem.write_entry_for(reader, entry, 0);
    store_back_link(mem, entry, 0);
    store_mapped(mem, slot, None);
}

/// Lets the entry at `entry` belong to the slot `to`, after its capability has
/// moved there.
pub(crate) fn follow_move(mem: &mut Window, entry: PhysAddr, to: SlotAddr) {
    store_back_link(mem, entry, encode_link(Some(to)));
}

/// Unmaps everything that is mapped directly in the first `entries` entries of a
/// table, and returns who reads the entries that were there. That is the same for all of
/// them (rule 19 of the invariants). `None` if there were none. Leaves entries made at
/// boot, which no capability knows.
///
/// Like after [`disconnect`], old translations have to go.
pub(crate) fn empty_table(mem: &mut Window, table: PhysAddr, entries: u64) -> Option<Reader> {
    let mut found = None;
    let mut index = 0;
    while index < entries {
        let entry = entry_at(table, index);
        if let Some(slot) = owner(mem, entry) {
            if let Some(mapping) = load_mapped(mem, slot) {
                found = Some(mapping.reader);
            }
            disconnect(mem, slot, entry);
        }
        index = index.saturating_add(1);
    }
    found
}

/// Fills the kernel's half of a new AddressSpace, whose other entries are empty.
pub(crate) fn fill_kernel_half(mem: &mut Window, top: PhysAddr, format: &TableFormat) {
    for (position, value) in format.kernel {
        // `Machine::assert_valid` checked the positions, so the fallback, which is
        // outside every window, never applies.
        let position = u64::try_from(position).unwrap_or(u64::MAX);
        if value != 0 {
            mem.write_entry(entry_at(top, position), value);
        }
    }
}

/// Writes the back links of the tables that boot built by hand, from the top
/// table `top` down. Boot has cleared these tables and filled only entries.
///
/// # Panics
/// If a table does not start at a multiple of 8,192.
pub(crate) fn mark_boot_tables(mem: &mut Window, top: PhysAddr) {
    // The entries for the kernel have no back links.
    mem.clear(top.plus(LINKS), LINKS);
    let mut tables = Walk::new(top);
    while let Some((entry, level)) = tables.entry() {
        let value = mem.read_entry(entry);
        if value == 0 {
            store_back_link(mem, entry, 0);
            tables.skip();
            continue;
        }
        store_back_link(mem, entry, MADE_AT_BOOT);
        if level == Level::One {
            tables.skip();
        } else {
            let table = target(value);
            assert!(
                table.is_aligned(SizeBits::TABLE),
                "no PageTable fits at {table:?}"
            );
            tables.enter(table);
        }
    }
}

/// A way through all entries for programs below a top table. It visits each
/// entry once, a table directly after the entry that leads to it.
///
/// The caller decides at each entry whether to go down. So it can check the
/// entry before it is followed.
pub(crate) struct Walk {
    /// The table of each level that the walk is in, from level 1 on.
    tables: [PhysAddr; 4],
    /// The level of the current entry.
    level: Level,
    /// The first address that the current entry covers.
    address: u64,
}

impl Walk {
    /// Starts at the first entry of the top table.
    pub(crate) const fn new(top: PhysAddr) -> Self {
        Self {
            tables: [top; 4],
            level: Level::Four,
            address: 0,
        }
    }

    /// Returns where the current entry is and the level of its table, or `None`
    /// after the last one.
    pub(crate) fn entry(&self) -> Option<(PhysAddr, Level)> {
        if self.address() >= HALF {
            return None;
        }
        let table = self.tables.get(self.level.position()).copied()?;
        Some((entry_at(table, index(self.address, self.level)), self.level))
    }

    /// Returns the first address that the current entry covers.
    pub(crate) const fn address(&self) -> u64 {
        self.address
    }

    /// Goes to the first entry of `table`, which the current entry leads to. An
    /// entry of level 1 leads to no table, so this goes to the next one instead.
    pub(crate) fn enter(&mut self, table: PhysAddr) {
        let Some(below) = self.level.below() else {
            return self.skip();
        };
        if let Some(place) = self.tables.get_mut(below.position()) {
            *place = table;
        }
        self.level = below;
    }

    /// Goes to the next entry without looking at what is below the current one.
    pub(crate) fn skip(&mut self) {
        self.address = self.address.saturating_add(1 << self.level.shift());
        // After the last entry of a table, the walk continues in the one above.
        while index(self.address, self.level) == 0
            && let Some(above) = self.level.above()
        {
            self.level = above;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::{Cap, ObjectType, Rights};
    use crate::machine::PROGRAM_END;
    use crate::mem::testing::with_window;
    use crate::ops::Progress;
    use crate::slot::{clear_slot, load_cap, store_cap};
    use crate::testing::{BOOT_PAGES, BOOT_TABLES, MACHINE, Program, steps, with_program};

    /// An address on whose way boot made only the PageTable of level 3.
    const FAR: u64 = 0x40_0000_0000;

    const READ_WRITE: Rights = Rights {
        extra: false,
        ..Rights::ALL
    };

    /// Maps the Page in slot `page` for the first program.
    fn map(program: &mut Program, page: u64, address: u64) -> Result<(), Error> {
        let page = program.slot(page);
        program.map_page(page, address, READ_WRITE)
    }

    /// Maps the PageTable in slot `table` for the first program.
    fn map_table(program: &mut Program, table: u64, address: u64) -> Result<(), Error> {
        let (table, space) = (program.slot(table), program.slot(3));
        let address = ProgramAddr::new(address)?;
        program.core.map_table(table, space, address)
    }

    fn mapped(program: &Program, index: u64) -> Option<PhysAddr> {
        program.core.cap(program.slot(index)).mapped()
    }

    /// Follows the entries as the processor does, without the back links. Returns
    /// where the bytes at `address` are in RAM.
    fn translate(program: &Program, address: u64) -> Option<u64> {
        let mut table = PhysAddr::new(BOOT_TABLES[0]);
        for shift in [39, 30, 21, 12] {
            let entry = table.plus((address >> shift & 511) * 8);
            let value = program.core.mem().read_entry(entry);
            if value & 1 == 0 {
                return None;
            }
            table = target(value);
        }
        Some(table.raw() + address % 4096)
    }

    #[test]
    fn the_example_in_the_specification() {
        with_program(|mut program| {
            let address = 0x100_0000_0000;
            program.retype(ObjectType::Page, 1, 60);
            program.retype(ObjectType::PageTable, 3, 61);
            assert_eq!(map(&mut program, 60, address), Err(Error::NoPageTable));
            for table in [61, 62, 63] {
                assert_eq!(translate(&program, address), None);
                assert_eq!(map_table(&mut program, table, address), Ok(()));
                program.check_rules();
            }
            assert_eq!(map(&mut program, 60, address), Ok(()));
            assert!(!program.core.take_flush(), "nothing was cleared");
            let page = program.object(60).raw();
            assert_eq!(translate(&program, address + 5), Some(page + 5));
            let again = map(&mut program, 60, address + 0x1000);
            assert_eq!(again, Err(Error::AlreadyMapped));

            program.core.delete(program.slot(62));
            assert!(program.core.take_flush() && !program.core.take_flush());
            assert_eq!(
                (mapped(&program, 63), translate(&program, address)),
                (None, None)
            );
            assert!(mapped(&program, 60).is_some());
            program.check_rules();
            let full = map_table(&mut program, 63, address);
            assert_eq!(full, Err(Error::TableNotEmpty));
            program.core.unmap(program.slot(63)).unwrap();
            assert!(program.core.take_flush());
            assert_eq!(mapped(&program, 60), None);
            assert_eq!(map_table(&mut program, 63, address), Ok(()));
            program.check_rules();
        });
    }

    #[test]
    fn boot_marks_exactly_the_entries_it_made() {
        with_program(|program| {
            let mem = program.core.mem();
            let [top, three, two, one] = BOOT_TABLES;
            for (table, used) in [(top, 0..1), (three, 0..1), (two, 0..1), (one, 1..3)] {
                for index in 0..ENTRIES {
                    let link = load_back_link(mem, entry_at(PhysAddr::new(table), index));
                    let expected = if used.contains(&index) {
                        MADE_AT_BOOT
                    } else {
                        0
                    };
                    assert_eq!(link, expected, "entry {index} of {table:#x}");
                }
            }
            for (address, page) in [(0x1000, BOOT_PAGES[0]), (0x2000, BOOT_PAGES[1])] {
                assert_eq!(translate(&program, address), Some(page));
            }
            program.check_rules();
        });
    }

    #[test]
    fn pages_can_be_mapped_through_the_tables_of_boot() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            assert_eq!(map(&mut program, 10, 0x1000), Err(Error::AddressInUse));
            assert_eq!(map_table(&mut program, 10, 0x3000), Err(Error::WrongKind));
            program.retype(ObjectType::PageTable, 1, 11);
            let full = map_table(&mut program, 11, 0x3000);
            assert_eq!(full, Err(Error::AddressInUse));
            assert_eq!(map(&mut program, 10, 0x3000), Ok(()));
            program.check_rules();

            // Without a capability for the AddressSpace, the Page stays mapped in
            // the lower table, which boot made and nobody can finish.
            let own = program.core.thread_slot(program.slot(2), 2).unwrap();
            program.core.delete(own);
            assert!(!program.core.take_flush());
            program.core.delete(program.slot(3));
            assert!(program.core.take_flush());
            assert_eq!(program.core.top_table(), None);
            assert!(mapped(&program, 10).is_some());
            program.check_rules();
            program.core.unmap(program.slot(10)).unwrap();
            assert!(program.core.take_flush());
            assert_eq!(mapped(&program, 10), None);
            program.check_rules();
        });
    }

    #[test]
    fn the_last_address_of_a_program_is_the_end_of_the_last_page_but_one() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            program.retype(ObjectType::PageTable, 3, 11);
            for (address, error) in [
                (PROGRAM_END, Error::InvalidAddress),
                (PROGRAM_END - 1, Error::InvalidAddress),
                (0xffff_8000_0000_0000, Error::InvalidAddress),
                (1, Error::InvalidAddress),
                (PROGRAM_END - 4096, Error::NoPageTable),
            ] {
                assert_eq!(map(&mut program, 10, address), Err(error), "{address:#x}");
            }
            let past = map_table(&mut program, 11, PROGRAM_END);
            assert_eq!(past, Err(Error::InvalidAddress));
            for table in [11, 12, 13] {
                assert_eq!(map_table(&mut program, table, PROGRAM_END - 1), Ok(()));
            }
            assert_eq!(map(&mut program, 10, PROGRAM_END - 4096), Ok(()));
            // The last entry for programs in the top table.
            let first = PhysAddr::new(BOOT_TABLES[0]);
            assert_eq!(mapped(&program, 11), Some(entry_at(first, 255)));
            program.check_rules();
        });
    }

    #[test]
    fn a_mapping_follows_its_capability() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            program.map_three_tables(FAR + (1 << 39), 11);
            let address = FAR + (1 << 39);
            map(&mut program, 10, address).unwrap();
            for (from, to) in [(10, 20), (11, 21), (12, 22), (13, 23)] {
                let place = mapped(&program, from);
                let (source, target) = (program.slot(from), program.slot(to));
                program.core.move_cap(source, target).unwrap();
                assert_eq!(mapped(&program, to), place);
                program.check_rules();
            }
            assert!(translate(&program, address).is_some());
            assert!(!program.core.take_flush(), "nothing was cleared");
            program.core.delete(program.slot(23));
            assert_eq!(
                (translate(&program, address), mapped(&program, 20)),
                (None, None)
            );
            program.check_rules();
        });
    }

    #[test]
    fn each_copy_of_a_page_has_its_own_mapping() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            map(&mut program, 10, 0x3000).unwrap();
            let (source, copy) = (program.slot(10), program.slot(11));
            let read_only = Rights {
                read: true,
                ..Rights::NONE
            };
            program.core.copy(source, copy, read_only, 0).unwrap();
            assert_eq!(mapped(&program, 11), None);
            // The copy lacks the right to write.
            assert_eq!(map(&mut program, 11, 0x4000), Err(Error::InvalidAccess));
            program.map_page(copy, 0x4000, read_only).unwrap();
            program.check_rules();
            program.core.delete(source);
            assert!(program.core.take_flush());
            assert_eq!(translate(&program, 0x3000), None);
            assert!(translate(&program, 0x4000).is_some());
            program.check_rules();
        });
    }

    #[test]
    fn the_processor_may_mark_entries_as_used() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            map(&mut program, 10, 0x3000).unwrap();
            for entry in [
                mapped(&program, 10).unwrap(),
                PhysAddr::new(BOOT_TABLES[0]),
                PhysAddr::new(BOOT_TABLES[0] + 8 * 256),
            ] {
                let mem = program.core.mem_mut();
                let value = mem.read_entry(entry);
                mem.write_entry(entry, value | MACHINE.tables.set_by_processor);
                program.check_rules();
            }
            program.core.unmap(program.slot(10)).unwrap();
            program.check_rules();
        });
    }

    #[test]
    fn a_new_address_space_has_only_the_entries_of_the_kernel() {
        with_program(|mut program| {
            program.retype(ObjectType::AddressSpace, 2, 10);
            for index in [10, 11] {
                let top = program.object(index);
                let mem = program.core.mem();
                for position in 0..512 {
                    let entry = mem.read_entry(top.plus(8 * u64::try_from(position).unwrap()));
                    assert_eq!(entry, MACHINE.tables.kernel_entry(position));
                }
                assert!(mem.is_zero(top.plus(LINKS), LINKS));
            }
            program.check_rules();
        });
    }

    #[test]
    fn finishing_an_address_space_unmaps_what_is_directly_in_it() {
        with_program(|mut program| {
            program.retype(ObjectType::AddressSpace, 1, 10);
            program.retype(ObjectType::PageTable, 3, 11);
            let space = program.slot(10);
            // Two tables of level 3, and one of level 2 in the first.
            for (table, address) in [(11, 0), (12, 1 << 39), (13, 0)] {
                let table = program.slot(table);
                let address = ProgramAddr::new(address).unwrap();
                program.core.map_table(table, space, address).unwrap();
            }
            let copy = program.slot(20);
            program.core.copy(space, copy, Rights::NONE, 0).unwrap();
            program.core.delete(space);
            assert!(mapped(&program, 11).is_some(), "a capability is left");
            assert!(!program.core.take_flush());
            program.core.delete(copy);
            assert!(program.core.take_flush());
            assert_eq!([11, 12].map(|index| mapped(&program, index)), [None; 2]);
            assert!(mapped(&program, 13).is_some());
            program.check_rules();
        });
    }

    #[test]
    fn an_empty_address_space_also_announces_its_end() {
        with_program(|mut program| {
            program.retype(ObjectType::AddressSpace, 1, 10);
            program.retype(ObjectType::PageTable, 1, 11);
            program.core.delete(program.slot(11));
            assert!(!program.core.take_flush(), "it was mapped nowhere");
            program.core.delete(program.slot(10));
            assert!(program.core.take_flush());
        });
    }

    #[test]
    fn unmap_works_only_for_pages_and_tables() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            program.retype(ObjectType::PageTable, 1, 11);
            for index in [10, 11] {
                assert_eq!(program.core.unmap(program.slot(index)), Ok(()));
            }
            assert!(!program.core.take_flush(), "nothing was mapped");
            for (index, error) in [
                (3, Error::WrongKind),
                (4, Error::WrongKind),
                (12, Error::EmptySlot),
            ] {
                assert_eq!(program.core.unmap(program.slot(index)), Err(error));
            }
        });
    }

    #[test]
    fn a_page_table_cannot_be_copied() {
        with_program(|mut program| {
            program.retype(ObjectType::PageTable, 1, 10);
            let (source, full) = (program.slot(10), program.slot(3));
            let copy = program.core.copy(source, full, Rights::ALL, 0);
            assert_eq!(copy, Err(Error::CannotCopy));
        });
    }

    #[test]
    fn revoking_the_ram_of_tables_and_pages_leaves_no_mapping() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 3, 10);
            program.map_three_tables(1 << 40, 13);
            for (page, address) in [(10, 1 << 40), (11, (1 << 40) + 0x1000), (12, 0x5000)] {
                map(&mut program, page, address).unwrap();
            }
            let untyped = program.slot(4);
            loop {
                let run = program.core.revoke(untyped, &mut steps(1)).unwrap();
                program.check_rules();
                if run == Progress::Done {
                    break;
                }
            }
            assert!(program.core.take_flush());
            assert_eq!(translate(&program, 0x5000), None);
            // Everything is clear again, so the same RAM can hold other tables.
            program.retype(ObjectType::AddressSpace, 2, 10);
            program.check_rules();
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri makes the bytes unreadable instead")]
    #[cfg_attr(not(debug_assertions), ignore = "release builds mark nothing")]
    fn a_dead_table_keeps_its_entries_and_marks_its_links() {
        with_program(|mut program| {
            program.retype(ObjectType::AddressSpace, 1, 10);
            let top = program.object(10);
            program.core.delete(program.slot(10));
            let mem = program.core.mem();
            assert_eq!(mem.read_entry(top), 0);
            let kernel = mem.read_entry(top.plus(256 * 8));
            assert_eq!(kernel, MACHINE.tables.kernel_entry(256));
            assert_eq!(load_back_link(mem, top), 0xa5a5_a5a5_a5a5_a5a5);
        });
    }

    #[test]
    fn a_walk_visits_every_entry_once_and_in_order() {
        with_program(|program| {
            let mut tables = Walk::new(PhysAddr::new(BOOT_TABLES[0]));
            let mut visits = [0; 4];
            while let Some((entry, level)) = tables.entry() {
                visits[level.position()] += 1;
                if level == Level::One || load_back_link(program.core.mem(), entry) == 0 {
                    tables.skip();
                } else {
                    tables.enter(target(program.core.mem().read_entry(entry)));
                }
            }
            assert_eq!(visits, [512, 512, 512, 256]);
        });
    }

    #[test]
    #[should_panic(expected = "does not belong to")]
    fn a_wrong_back_link_stops_the_kernel() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            map(&mut program, 10, 0x3000).unwrap();
            let entry = mapped(&program, 10).unwrap();
            let other = program.slot(11);
            follow_move(program.core.mem_mut(), entry, other);
            assert!(matches!(
                program.core.cap(program.slot(10)),
                Cap::Page { .. }
            ));
            program.core.delete(program.slot(10));
        });
    }

    /// An entry, its back link and the capability agree after mapping, after moving
    /// the capability, and after unmapping (rule 6). Nothing else in the table
    /// changes.
    ///
    /// This tries every entry of a table. **Only samples** are the values that are
    /// written to it. The functions copy them and never decide by them.
    #[test]
    fn an_entry_and_its_capability_stay_paired() {
        const TABLE: PhysAddr = PhysAddr::new(0x4000);
        const SLOTS: PhysAddr = PhysAddr::new(0x1000);
        // Checks all entries and back links. Only `used` may differ from 0.
        let check_table = |mem: &Window, used: Option<(PhysAddr, u64, SlotAddr)>| {
            for index in 0..ENTRIES {
                let entry = entry_at(TABLE, index);
                let (value, slot) = match used {
                    Some((at, value, slot)) if at == entry => (value, Some(slot)),
                    _ => (0, None),
                };
                assert_eq!(mem.read_entry(entry), value);
                assert_eq!(load_back_link(mem, entry), encode_link(slot));
                assert_eq!(owner(mem, entry), slot);
            }
        };
        let page = |mapped| Cap::Page {
            object: PhysAddr::new(0x9000),
            rights: Rights::ALL,
            device: false,
            mapped,
        };
        let [slot, new] = [1, 2].map(|index| SlotAddr::in_container(SLOTS, index));
        // Miri is slow, so it tries only the first and the last entry.
        let step = if cfg!(miri) { 511 } else { 1 };
        with_window(0x1000, 5, |mut mem| {
            mem.clear(TABLE, 2 * LINKS);
            for index in (0..ENTRIES).step_by(step) {
                let entry = entry_at(TABLE, index);
                for (value, reader) in [
                    (0, Reader::Processor),
                    (1, Reader::Iommu),
                    (0x8000_0000_0000_9005, Reader::Processor),
                    (u64::MAX, Reader::Iommu),
                ] {
                    let mapping = Mapping { entry, reader };
                    store_cap(&mut mem, slot, page(None));
                    connect(&mut mem, slot, mapping, value);
                    assert_eq!(load_cap(&mem, slot), page(Some(mapping)));
                    check_table(&mem, Some((entry, value, slot)));

                    store_cap(&mut mem, new, page(Some(mapping)));
                    follow_move(&mut mem, entry, new);
                    clear_slot(&mut mem, slot);
                    check_table(&mem, Some((entry, value, new)));

                    disconnect(&mut mem, new, entry);
                    assert_eq!(load_cap(&mem, new), page(None));
                    check_table(&mem, None);
                }
            }
        });
    }
}

#[cfg(kani)]
mod proofs {
    //! **Not proved:** the loops over whole tables. The tests cover them.

    use super::*;

    /// Where the table is.
    const TABLE: PhysAddr = PhysAddr::new(0x4000);

    /// Returns any level.
    fn any_level() -> Level {
        match kani::any::<u8>() {
            0 => Level::One,
            1 => Level::Two,
            2 => Level::Three,
            _ => Level::Four,
        }
    }

    /// Walking uses only entries that exist, and only those for programs in the
    /// top table. Together, the four positions and the offset in the Page give the
    /// address back, so two addresses never share an entry of level 1 by mistake.
    #[kani::proof]
    fn an_address_chooses_one_entry_for_programs_at_each_level() {
        let address: u64 = kani::any();
        assert!(index(address, any_level()) < ENTRIES);
        if ProgramAddr::new(address).is_ok() {
            let four = index(address, Level::Four);
            assert!(four < PROGRAM_ENTRIES);
            let whole = four << 39
                | index(address, Level::Three) << 30
                | index(address, Level::Two) << 21
                | index(address, Level::One) << 12
                | address % 4096;
            assert!(whole == address);
        }
    }

    /// Each step of a [`Walk`] leads to a later address, and stays at the first
    /// address of an entry. So the walk ends.
    #[kani::proof]
    #[kani::unwind(5)]
    fn a_walk_only_goes_forward() {
        let level = any_level();
        let address: u64 = kani::any();
        // TRUST: this is where a walk can be. The last assertion shows that a
        // step leads to such a place again.
        kani::assume(address < HALF && address % (1 << level.shift()) == 0);
        let mut tables = Walk {
            tables: [TABLE; 4],
            level,
            address,
        };
        if kani::any() {
            tables.enter(TABLE);
            assert!(tables.address == address || level == Level::One);
            assert!(tables.address > address || Some(tables.level) == level.below());
        } else {
            tables.skip();
            assert!(tables.address == address + (1 << level.shift()));
        }
        assert!(tables.address <= HALF);
        assert!(tables.address % (1 << tables.level.shift()) == 0);
        assert!(tables.entry().is_some() == (tables.address < HALF));
    }
}
