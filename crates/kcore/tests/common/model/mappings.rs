//! Page tables, as `docs/spec/address-spaces.md` describes them.

use std::collections::BTreeMap;

use abi::Error;
use kcore::cap::Rights;

use super::{Capability, Kind, Model, PAGE};
use crate::common::machine::BootSpace;

/// "The last Page below `0x8000_0000_0000` is refused."
const PROGRAM_END: u64 = 0x8000_0000_0000 - PAGE;

/// What an entry allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// It leads to a PageTable.
    Table,
    /// It maps a Page, which programs can always read.
    Page { write: bool, execute: bool },
}

/// Who filled an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Boot,
    /// The capability in this slot is mapped here.
    Slot(u64),
}

/// An entry that is not empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The address of the PageTable or Page.
    pub leads_to: u64,
    pub access: Access,
    /// Whether it has the bits for device memory: "either not cached or marked for
    /// Combine".
    pub device: bool,
    /// Which of these two.
    pub combine: bool,
    /// For an entry that an IOMMU reads: the level of the table that it leads to, or 0 for
    /// a Page. "An entry for the IOMMU also names the level that it leads to." `None` for
    /// an entry that the processor reads.
    pub device_level: Option<usize>,
    pub by: By,
}

/// Returns the address of an entry, which is what a capability records.
pub fn entry_address(table: u64, index: u64) -> u64 {
    table + 8 * index
}

impl Model {
    /// Makes the address space of the first program. Its lower tables and its
    /// Pages have no capability.
    pub fn boot_space(&mut self, target: u64, space: &BootSpace) {
        let [top, upper, middle, lowest] = space.tables;
        self.boot_tables.extend([upper, middle, lowest]);
        let mut fill = |table, index, leads_to, access| {
            let by = By::Boot;
            let entry = Entry {
                leads_to,
                access,
                device: false,
                combine: false,
                device_level: None,
                by,
            };
            self.entries.insert((table, index), entry);
        };
        for (address, page, access) in space.pages {
            let [four, three, two, one] = indices(*address);
            fill(top, four, upper, Access::Table);
            fill(upper, three, middle, Access::Table);
            fill(middle, two, lowest, Access::Table);
            // "readable, plus 1 for writable, plus 2 for executable"
            let access = Access::Page {
                write: access % 2 == 1,
                execute: access / 2 == 1,
            };
            fill(lowest, one, *page, access);
        }
        let cap = Capability::first(Kind::AddressSpace, top, 13, false);
        self.boot_cap(target, cap);
    }

    /// Follows the picture in "The parts" and returns the entries on the way to
    /// `address`: up to the first empty one, or all four.
    fn way(&self, space: u64, address: u64) -> Vec<(u64, u64)> {
        let mut way = Vec::new();
        let mut table = space;
        for index in indices(address) {
            way.push((table, index));
            match self.entries.get(&(table, index)) {
                Some(entry) => table = entry.leads_to,
                None => break,
            }
        }
        way
    }

    /// Returns how many PageTables are missing on the way to `address` in the
    /// AddressSpace at `space`.
    pub fn missing_tables(&self, space: u64, address: u64) -> usize {
        4 - self.way(space, address).len()
    }

    /// Reports whether something is mapped at `address` in the AddressSpace at
    /// `space`.
    pub fn is_used(&self, space: u64, address: u64) -> bool {
        let way = self.way(space, address);
        way.len() == 4 && self.entries.contains_key(&way[3])
    }

    /// Reports whether nothing is mapped in a table.
    pub fn is_empty_table(&self, table: u64) -> bool {
        self.entries.keys().all(|(holder, _)| *holder != table)
    }

    /// Returns the capability in `slot` if it is of this kind.
    pub(super) fn cap_of(&self, slot: u64, kind: Kind) -> Result<Capability, Error> {
        match self.cap(slot) {
            None => Err(Error::EmptySlot),
            Some(cap) if cap.kind == kind => Ok(cap),
            Some(_) => Err(Error::WrongKind),
        }
    }

    /// Returns the top table in `slot`, and whether it is one for a device: "an AddressSpace
    /// or a DeviceSpace".
    fn top_of(&self, slot: u64) -> Result<(u64, bool), Error> {
        let cap = self.cap(slot).ok_or(Error::EmptySlot)?;
        match cap.kind {
            Kind::AddressSpace => Ok((cap.address, false)),
            Kind::DeviceSpace => Ok((cap.address, true)),
            _ => Err(Error::WrongKind),
        }
    }

    /// Check 1 of `map_page` and `map_table`, as far as it is about `address`.
    pub(super) fn check_address(address: u64) -> Result<(), Error> {
        if address < PROGRAM_END {
            Ok(())
        } else {
            Err(Error::InvalidAddress)
        }
    }

    pub(super) fn map_page(
        &mut self,
        page: u64,
        space: u64,
        address: u64,
        access: Rights,
        combine: bool,
    ) -> Result<(), Error> {
        let cap = self.cap_of(page, Kind::Page)?;
        let (space, for_device) = self.top_of(space)?;
        if for_device {
            if is_refused(address) {
                return Err(Error::InvalidAddress);
            }
            if access.extra || combine || cap.device {
                return Err(Error::InvalidAccess);
            }
        }
        let had = cap.rights.unwrap();
        if !had.read || (access.write && !had.write) || (access.extra && !had.extra) {
            return Err(Error::InvalidAccess);
        }
        // "If `access` has the bit for Combine, the Page is device memory."
        if combine && !cap.device {
            return Err(Error::InvalidAccess);
        }
        if cap.mapped.is_some() {
            return Err(Error::AlreadyMapped);
        }
        let way = self.way(space, address);
        if way.len() < 4 {
            return Err(Error::NoPageTable);
        }
        if self.entries.contains_key(&way[3]) {
            return Err(Error::AddressInUse);
        }
        let access = Access::Page {
            write: access.write,
            execute: access.extra,
        };
        if cap.device {
            self.happened("a device Page is mapped".to_owned());
        }
        self.fill(way[3], &cap, access, page, for_device.then_some(0));
        self.entries.get_mut(&way[3]).unwrap().combine = combine;
        Ok(())
    }

    pub(super) fn map_table(&mut self, table: u64, space: u64, address: u64) -> Result<(), Error> {
        let cap = self.cap_of(table, Kind::PageTable)?;
        let (space, for_device) = self.top_of(space)?;
        if for_device && is_refused(address) {
            return Err(Error::InvalidAddress);
        }
        if cap.mapped.is_some() {
            return Err(Error::AlreadyMapped);
        }
        if !self.is_empty_table(cap.address) {
            return Err(Error::TableNotEmpty);
        }
        let way = self.way(space, address);
        if way.len() == 4 {
            return Err(Error::AddressInUse);
        }
        let level = for_device.then_some(4 - way.len());
        self.fill(*way.last().unwrap(), &cap, Access::Table, table, level);
        Ok(())
    }

    fn fill(
        &mut self,
        at: (u64, u64),
        cap: &Capability,
        access: Access,
        slot: u64,
        device_level: Option<usize>,
    ) {
        if device_level.is_some() {
            // "That one is also set for an entry that was empty before".
            self.announce_to_iommus();
            let what = if access == Access::Table {
                "PageTable"
            } else {
                "Page"
            };
            self.happened(format!("a {what} is mapped for a device"));
        }
        let entry = Entry {
            leads_to: cap.address,
            access,
            device: cap.device,
            combine: false,
            device_level,
            by: By::Slot(slot),
        };
        assert!(self.entries.insert(at, entry).is_none(), "{at:x?} was full");
    }

    pub(super) fn unmap(&mut self, slot: u64) -> Result<(), Error> {
        let cap = self.cap(slot).ok_or(Error::EmptySlot)?;
        if !matches!(cap.kind, Kind::Page | Kind::PageTable) {
            return Err(Error::WrongKind);
        }
        self.clear_mapping_of(slot);
        if cap.kind == Kind::PageTable {
            self.clear_entries(|(table, _), entry| table == cap.address && entry.by != By::Boot);
        }
        Ok(())
    }

    /// Clears every entry that `goes` accepts, and returns how many those were.
    fn clear_entries(&mut self, goes: impl Fn((u64, u64), &Entry) -> bool) -> usize {
        let mut cleared = [0; 2];
        self.entries.retain(|at, entry| {
            let goes = goes(*at, entry);
            cleared[usize::from(entry.device_level.is_some())] += usize::from(goes);
            !goes
        });
        let [for_programs, for_devices] = cleared;
        self.flush |= for_programs > 0;
        if for_devices > 0 {
            self.announce_to_iommus();
        }
        for_programs + for_devices
    }

    /// "The same goes for the IOMMUs, with a flag of its own." Nobody needs it without them.
    pub(super) fn announce_to_iommus(&mut self) {
        self.flush_devices = self.has_iommus;
    }

    pub(super) fn clear_mapping_of(&mut self, slot: u64) {
        self.clear_entries(|_, entry| entry.by == By::Slot(slot));
    }

    /// Clears what is mapped directly in a table whose last capability is gone.
    pub(super) fn finish_table(&mut self, cap: &Capability) {
        let cleared = self.clear_entries(|(table, _), _| table == cap.address);
        self.emptied = Some(cleared);
        // "kcore sets a flag whenever it clears an entry, or finishes an
        // AddressSpace."
        self.flush |= cap.kind == Kind::AddressSpace;
    }

    pub(super) fn cache_entry_of(&mut self, slot: u64) {
        for entry in self.entries.values_mut() {
            entry.device &= entry.by != By::Slot(slot);
        }
    }

    pub(super) fn raise_level_of(&mut self, slot: u64) {
        for entry in self.entries.values_mut() {
            if entry.by == By::Slot(slot) {
                entry.device_level = entry.device_level.map(|level| level + 1);
            }
        }
    }

    pub(super) fn hand_over_mapping(&mut self, from: u64, to: u64) {
        for entry in self.entries.values_mut() {
            if entry.by == By::Slot(from) {
                entry.by = By::Slot(to);
            }
        }
    }

    /// Returns the address of the entry that belongs to the capability in `slot`.
    pub(super) fn mapping_of(&self, slot: u64) -> Option<u64> {
        let mut entries = self.entries.iter();
        let ((table, index), _) = entries.find(|(_, entry)| entry.by == By::Slot(slot))?;
        Some(entry_address(*table, *index))
    }

    /// Reports whether a table for devices leads to the object of the capability in `slot`.
    pub fn is_read_by_a_device(&self, slot: u64) -> bool {
        let mut entries = self.entries.values();
        entries.any(|entry| entry.by == By::Slot(slot) && entry.device_level.is_some())
    }

    /// Returns every table with its entries.
    pub(super) fn tables(&self) -> BTreeMap<u64, BTreeMap<u64, Entry>> {
        let named = self
            .caps()
            .filter(|(_, cap)| {
                matches!(
                    cap.kind,
                    Kind::PageTable | Kind::AddressSpace | Kind::DeviceSpace
                )
            })
            .map(|(_, cap)| cap.address);
        let mut tables: BTreeMap<u64, BTreeMap<u64, Entry>> = named
            .chain(self.boot_tables.iter().copied())
            .map(|table| (table, BTreeMap::new()))
            .collect();
        for ((table, index), entry) in &self.entries {
            tables.get_mut(table).unwrap().insert(*index, *entry);
        }
        tables
    }

    /// Returns how many entries the last `delete` cleared in a table that it
    /// finished, or `None` if it finished no table.
    pub fn emptied(&self) -> Option<usize> {
        self.emptied
    }

    /// Reports whether old translations must go.
    pub fn needs_flush(&self) -> bool {
        self.flush || self.flush_devices
    }

    /// Also lets the IOMMUs forget.
    pub fn take_flush(&mut self) -> bool {
        self.tell_iommus();
        std::mem::take(&mut self.flush)
    }

    /// Checks the rules 6, 19 and 21.
    pub(super) fn check_mappings(&self) -> Result<(), String> {
        let broken = |rule: u8, at: (u64, u64)| Err(format!("rule {rule} is broken at {at:x?}"));
        let tables = self.tables();
        for (at, entry) in &self.entries {
            if !tables.contains_key(&at.0) {
                return broken(6, *at);
            }
            let By::Slot(slot) = entry.by else { continue };
            let Some(cap) = self.cap(slot) else {
                return broken(6, *at);
            };
            let allowed = match (cap.kind, entry.access) {
                (Kind::PageTable, Access::Table) => true,
                (Kind::Page, Access::Page { write, execute }) => {
                    let rights = cap.rights.unwrap();
                    rights.read && (rights.write || !write) && (rights.extra || !execute)
                }
                _ => false,
            };
            let entries = self.entries.values().filter(|other| other.by == entry.by);
            let agrees = entry.leads_to == cap.address && entry.device == cap.device;
            if !allowed || !agrees || entries.count() != 1 {
                return broken(6, *at);
            }
        }
        // Rule 19, from every AddressSpace and DeviceSpace down.
        for (_, cap) in self.caps() {
            let for_device = match cap.kind {
                Kind::AddressSpace => false,
                Kind::DeviceSpace => true,
                _ => continue,
            };
            let mut level = vec![cap.address];
            for depth in 0..4 {
                let mut below = Vec::new();
                for ((table, index), entry) in &self.entries {
                    if !level.contains(table) {
                        continue;
                    }
                    let named = for_device.then_some(3 - depth);
                    if (entry.access == Access::Table) != (depth < 3) || entry.device_level != named
                    {
                        return broken(19, (*table, *index));
                    }
                    // Rule 30.
                    if for_device && (entry.device || depth == 0 && *index > 0) {
                        return broken(30, (*table, *index));
                    }
                    below.push(entry.leads_to);
                }
                level = below;
            }
        }
        // Rule 21.
        for ((table, index), entry) in &self.entries {
            if entry.by != By::Boot {
                continue;
            }
            for (_, cap) in self.caps() {
                let size = if entry.access == Access::Table {
                    2 * PAGE
                } else {
                    PAGE
                };
                if cap.address < entry.leads_to + size && entry.leads_to < cap.end() {
                    return broken(21, (*table, *index));
                }
            }
        }
        Ok(())
    }
}

/// "From `0x80_0000_0000` (512 GiB) on, and `0xfee0_0000` to `0xfeef_ffff`, where a write is
/// an interrupt."
pub fn is_refused(address: u64) -> bool {
    address >= 0x80_0000_0000 || (0xfee0_0000..=0xfeef_ffff).contains(&address)
}

/// Returns the bits of an address that choose the entry in each of the four
/// tables, from the top down: 39 to 46, 30 to 38, 21 to 29 and 12 to 20.
pub fn indices(address: u64) -> [u64; 4] {
    [39, 30, 21, 12].map(|lowest| (address >> lowest) % 512)
}
