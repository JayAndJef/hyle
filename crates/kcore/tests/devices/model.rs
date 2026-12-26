//! What the pages of the specification say about DeviceSpaces, connections and the owners of
//! numbers for messages, as a small program. It has no tables, no bits and no IOMMU: only
//! capabilities, and for each one that is mapped, where.
//!
//! It covers the calls that can change what a device reaches, with all their errors, and the
//! errors of `retype`. Objects lie where `retype` puts them, so that a test can compare
//! physical addresses.

use std::collections::{BTreeMap, BTreeSet};

use crate::numbers::*;

/// Names a capability for as long as it exists.
type Id = usize;

/// Where a capability is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// In a slot of the CapTable at this address.
    Slot(u64, u64),
    /// In the kernel's list of connections, for the device at this place.
    Connection(u16),
    /// It is no capability any more, but the header of a dying CapTable.
    Header,
}

/// Where a capability is mapped: an entry of a DeviceSpace, AddressSpace or PageTable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    /// The address of the object.
    pub table: u64,
    pub index: u64,
    /// The level of the PageTable that is mapped there, or 0 for a Page.
    pub level: u64,
    pub can_write: bool,
}

/// What a capability names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Untyped {
        start: u64,
        bits: u64,
        used: u64,
        is_device: bool,
    },
    CapTable {
        at: u64,
        bits: u64,
    },
    Page {
        at: u64,
        rights: u64,
        is_device: bool,
        spot: Option<Spot>,
    },
    PageTable {
        at: u64,
        spot: Option<Spot>,
    },
    AddressSpace {
        at: u64,
    },
    DeviceSpace {
        at: u64,
    },
    /// Kinds that matter only because they are the wrong ones.
    Endpoint {
        at: u64,
    },
    Other {
        number: u64,
    },
    /// Interrupts, Ports, Shares or Devices, by the slot in which the first program gets them.
    Range {
        kind: u64,
        first: u64,
        count: u64,
    },
}

impl What {
    /// Returns what tells apart two objects: the kind, and the address.
    fn object(self) -> Option<(u8, u64)> {
        Some(match self {
            Self::Untyped { start, .. } => (0, start),
            Self::CapTable { at, .. } => (1, at),
            Self::Page { at, .. } => (2, at),
            Self::PageTable { at, .. } => (3, at),
            Self::AddressSpace { at } => (4, at),
            Self::DeviceSpace { at } => (5, at),
            Self::Endpoint { at } => (6, at),
            Self::Other { .. } | Self::Range { .. } => return None,
        })
    }

    fn spot(self) -> Option<Spot> {
        match self {
            Self::Page { spot, .. } | Self::PageTable { spot, .. } => spot,
            _ => None,
        }
    }

    fn set_spot(&mut self, new: Option<Spot>) {
        if let Self::Page { spot, .. } | Self::PageTable { spot, .. } = self {
            *spot = new;
        }
    }
}

#[derive(Clone, Debug)]
struct Cap {
    what: What,
    parent: Option<Id>,
    place: Place,
}

/// A place in RAM that a device reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub at: u64,
    pub can_write: bool,
}

type Outcome<T = ()> = Result<T, u64>;

/// The state of the computer, as far as devices can notice it.
#[derive(Clone, Debug)]
pub struct Model {
    scene: Scene,
    caps: BTreeMap<Id, Cap>,
    next: Id,
    /// Which device owns a number for messages.
    owners: BTreeMap<u64, u16>,
    /// The places for which `connect_device` has succeeded. Their areas have ended.
    touched: BTreeSet<u16>,
}

impl Model {
    /// The first program has started, and has made no call yet.
    pub fn new(scene: &Scene) -> Self {
        let mut model = Self {
            scene: scene.clone(),
            caps: BTreeMap::new(),
            next: 0,
            owners: BTreeMap::new(),
            touched: BTreeSet::new(),
        };
        let range = |kind, count| What::Range {
            kind,
            first: 0,
            count,
        };
        let untyped = |start, bits, is_device| What::Untyped {
            start,
            bits,
            // "At boot every Untyped has `used` equal to its size."
            used: 1 << bits,
            is_device,
        };
        for (slot, what) in [
            (
                TABLE,
                What::CapTable {
                    at: TABLE_START,
                    bits: 15,
                },
            ),
            (FIRST_THREAD, What::Other { number: 2 }),
            // It holds what boot has mapped, which the model does not know.
            (SPACE, What::AddressSpace { at: 0 }),
            (INTERRUPTS, range(INTERRUPTS, 177)),
            (PORTS, range(PORTS, 65_536)),
            (SHARES, range(SHARES, 64)),
            (DEVICES, range(DEVICES, PLACES)),
            (POOL, untyped(POOL_START, POOL_BITS, false)),
            (DEVICE_POOL, untyped(DEVICE_START, DEVICE_BITS, true)),
        ] {
            model.insert(what, None, Place::Slot(TABLE_START, slot));
        }
        model
    }

    pub fn has_iommu(&self) -> bool {
        self.scene.has_iommu
    }

    // What a device can do.

    /// Returns what the device at this place reaches at this address. `docs/spec/invariants.md`,
    /// rule 31: "only to its DeviceSpace if it is in the list, and to the areas that the
    /// firmware asks for if nobody has connected or disconnected it yet".
    pub fn target(&self, place: u16, address: u64) -> Option<Target> {
        if let Some(space) = self.space_of(place) {
            return self.look_up(space, address);
        }
        let is_inside =
            |area: &&Area| area.0 == place && (area.1..area.1 + 4096 * area.2).contains(&address);
        { self.scene.areas.iter() }
            .find(is_inside)
            .filter(|_| !self.touched.contains(&place))
            .map(|_| Target {
                at: address,
                can_write: true,
            })
    }

    /// Follows the capabilities that are mapped, from the DeviceSpace down.
    fn look_up(&self, space: u64, address: u64) -> Option<Target> {
        if is_refused(address) {
            return None;
        }
        let mut table = space;
        for level in [4, 3, 2] {
            table = self.table_at(table, level, address)?;
        }
        let what = self.mapped_at(table, 1, address)?;
        let What::Page {
            at,
            spot: Some(spot),
            ..
        } = what
        else {
            return None;
        };
        Some(Target {
            at: at + address % 4096,
            can_write: spot.can_write,
        })
    }

    /// Returns the device that can send this number.
    pub fn owner(&self, number: u64) -> Option<u16> {
        self.owners.get(&number).copied()
    }

    /// Returns the address of the DeviceSpace that this device uses.
    pub fn space_of(&self, place: u16) -> Option<u64> {
        let id = self.id_at(Place::Connection(place))?;
        let What::DeviceSpace { at } = self.caps[&id].what else {
            unreachable!("only a DeviceSpace is connected");
        };
        Some(at)
    }

    /// Returns the places of all connected devices.
    pub fn connected(&self) -> Vec<u16> {
        let place = |cap: &Cap| match cap.place {
            Place::Connection(place) => Some(place),
            _ => None,
        };
        self.caps.values().filter_map(place).collect()
    }

    /// Reports whether the areas for this device are gone.
    pub fn is_touched(&self, place: u16) -> bool {
        self.touched.contains(&place)
    }

    /// Returns everything that is mapped: the entry, and the address of the Page or PageTable.
    pub fn mappings(&self) -> impl Iterator<Item = (Spot, u64)> {
        { self.caps.values() }
            .filter_map(|cap| Some((cap.what.spot()?, cap.what.object().map(|object| object.1)?)))
    }

    /// Returns where all tables are: PageTables, AddressSpaces and DeviceSpaces.
    pub fn tables(&self) -> BTreeSet<u64> {
        let table = |cap: &Cap| match cap.what {
            What::PageTable { at, .. } | What::DeviceSpace { at } => Some(at),
            // That of the first program is not in the RAM that the model knows.
            What::AddressSpace { at } if at != 0 => Some(at),
            _ => None,
        };
        self.caps.values().filter_map(table).collect()
    }

    /// Returns where all Pages of RAM are.
    pub fn pages(&self) -> BTreeSet<u64> {
        let page = |cap: &Cap| match cap.what {
            What::Page { at, is_device, .. } => (!is_device).then_some(at),
            _ => None,
        };
        self.caps.values().filter_map(page).collect()
    }

    /// Returns where the object behind a slot of the first program is.
    pub fn object(&self, slot: u64) -> Option<u64> {
        let id = self.id_at(Place::Slot(TABLE_START, slot))?;
        self.caps[&id].what.object().map(|object| object.1)
    }

    /// Reports whether the slot is empty.
    pub fn is_empty(&self, name: u64) -> bool {
        self.find(name)
            .is_ok_and(|place| self.id_at(place).is_none())
    }

    /// Reports whether revoking this could take away the table in which the capability itself
    /// lies. The page does not say what is left then, so random sequences avoid it.
    pub fn may_lose_itself(&self, name: u64) -> bool {
        let Ok(Place::Slot(table, _)) = self.find(name) else {
            return false;
        };
        table != TABLE_START
    }

    // Slots.

    /// Finds a slot by its name `table:index`.
    fn find(&self, name: u64) -> Outcome<Place> {
        let (table, index) = (name >> 32, name & 0xffff_ffff);
        let (at, last) = self.find_table(table)?;
        if index == 0 || index > last {
            return Err(INVALID_SLOT);
        }
        Ok(Place::Slot(at, index))
    }

    /// Finds a CapTable. Returns its address and its last slot.
    fn find_table(&self, table: u64) -> Outcome<(u64, u64)> {
        if table == 0 {
            return Ok((TABLE_START, LAST));
        }
        if table > LAST {
            return Err(INVALID_SLOT);
        }
        match self.what(Place::Slot(TABLE_START, table))? {
            What::CapTable { at, bits } => Ok((at, (1 << (bits - 6)) - 1)),
            _ => Err(WRONG_KIND),
        }
    }

    fn id_at(&self, place: Place) -> Option<Id> {
        let mut all = self.caps.iter();
        all.find(|(_, cap)| cap.place == place).map(|(id, _)| *id)
    }

    fn id(&self, place: Place) -> Outcome<Id> {
        self.id_at(place).ok_or(EMPTY_SLOT)
    }

    fn what(&self, place: Place) -> Outcome<What> {
        Ok(self.caps[&self.id(place)?].what)
    }

    fn ensure_empty(&self, place: Place) -> Outcome {
        match self.id_at(place) {
            Some(_) => Err(SLOT_IN_USE),
            None => Ok(()),
        }
    }

    fn insert(&mut self, what: What, parent: Option<Id>, place: Place) {
        self.caps.insert(
            self.next,
            Cap {
                what,
                parent,
                place,
            },
        );
        self.next += 1;
    }

    // Calls.

    /// Makes a call until it is finished.
    pub fn call(&mut self, number: u64, arguments: &[u64]) -> Outcome {
        let mut all = [0; 5];
        all[..arguments.len()].copy_from_slice(arguments);
        let [a, b, c, d, e] = all;
        match number {
            RETYPE => self.retype(a, b, c, d, e),
            COPY => self.copy(a, b, c, d),
            MOVE => self.move_cap(a, b),
            DELETE => {
                let place = self.find(a)?;
                if let Some(id) = self.id_at(place) {
                    self.remove(id);
                }
                Ok(())
            }
            REVOKE => self.revoke(a),
            MAP_PAGE => self.map_page(a, b, c, d),
            MAP_TABLE => self.map_table(a, b, c),
            UNMAP => self.unmap(a),
            NARROW => self.narrow(a, b, c, d),
            MESSAGE_OF => self.message_of(a, b, c, d),
            CONNECT_DEVICE => self.connect_device(a, b, c),
            _ => panic!("the model does not know the call {number}"),
        }
    }

    fn retype(&mut self, source: u64, kind: u64, size: u64, count: u64, target: u64) -> Outcome {
        let bits = match kind {
            UNTYPED if (6..=47).contains(&size) => size,
            CAP_TABLE if (7..=47).contains(&size) => size,
            UNTYPED | CAP_TABLE => return Err(INVALID_SIZE),
            ENDPOINT | PAGE_TABLE | PAGE | ADDRESS_SPACE | DEVICE_SPACE if size != 0 => {
                return Err(INVALID_SIZE);
            }
            ENDPOINT => 6,
            PAGE => 12,
            // "8,192", for all three.
            PAGE_TABLE | ADDRESS_SPACE | DEVICE_SPACE => 13,
            10.. => return Err(INVALID_TYPE),
            _ => panic!("the model does not know the type {kind}"),
        };
        if !(1..=256).contains(&count) {
            return Err(INVALID_COUNT);
        }
        let source = self.find(source)?;
        let (table, last) = self.find_table(target >> 32)?;
        let first = target & 0xffff_ffff;
        if first == 0 || first + count - 1 > last {
            return Err(INVALID_SLOT);
        }
        let source = self.id(source)?;
        let What::Untyped {
            start,
            bits: whole,
            is_device,
            ..
        } = self.caps[&source].what
        else {
            return Err(WRONG_KIND);
        };
        if is_device && !matches!(kind, PAGE | UNTYPED) {
            return Err(DEVICE_MEMORY);
        }
        for index in first..first + count {
            self.ensure_empty(Place::Slot(table, index))?;
        }
        // "If the objects are too large for the whole Untyped, check 5 fails at once."
        let needed = u128::from(count) << bits;
        if needed > 1 << whole {
            return Err(NOT_ENOUGH_RAM);
        }
        let needed = u64::try_from(needed).unwrap();
        let begin = loop {
            let Some(child) = self.first_child(source) else {
                break 0;
            };
            let What::Untyped { used, .. } = self.caps[&source].what else {
                unreachable!("it stays an Untyped");
            };
            let begin = used.next_multiple_of(1 << bits);
            if begin + needed <= 1 << whole {
                break begin;
            }
            if self.caps[&child].place != Place::Header {
                return Err(NOT_ENOUGH_RAM);
            }
            self.empty(child);
        };
        if let What::Untyped { used, .. } = &mut self.caps.get_mut(&source).unwrap().what {
            *used = begin + needed;
        }
        for (number, index) in (0..count).zip(first..) {
            let at = start + begin + (number << bits);
            let what = match kind {
                UNTYPED => What::Untyped {
                    start: at,
                    bits,
                    used: 0,
                    is_device,
                },
                CAP_TABLE => What::CapTable { at, bits },
                PAGE_TABLE => What::PageTable { at, spot: None },
                PAGE => What::Page {
                    at,
                    rights: READ | WRITE | EXTRA,
                    is_device,
                    spot: None,
                },
                ADDRESS_SPACE => What::AddressSpace { at },
                DEVICE_SPACE => What::DeviceSpace { at },
                _ => What::Endpoint { at },
            };
            self.insert(what, Some(source), Place::Slot(table, index));
        }
        Ok(())
    }

    /// Returns the first child of an Untyped. "Children are in address order."
    fn first_child(&self, parent: Id) -> Option<Id> {
        { self.caps.iter() }
            .filter(|(_, cap)| cap.parent == Some(parent))
            .min_by_key(|(_, cap)| cap.what.object().map(|object| object.1))
            .map(|(id, _)| *id)
    }

    fn copy(&mut self, source: u64, target: u64, rights: u64, badge: u64) -> Outcome {
        let (source, target) = (self.find(source)?, self.find(target)?);
        let parent = self.id(source)?;
        let mut what = self.caps[&parent].what;
        if matches!(what, What::Untyped { .. } | What::PageTable { .. }) {
            return Err(CANNOT_COPY);
        }
        if badge != 0 && !matches!(what, What::Endpoint { .. }) {
            return Err(INVALID_BADGE);
        }
        self.ensure_empty(target)?;
        if let What::Page { rights: old, .. } = &mut what {
            *old &= rights;
        }
        what.set_spot(None);
        self.insert(what, Some(parent), target);
        Ok(())
    }

    fn move_cap(&mut self, source: u64, target: u64) -> Outcome {
        let (source, target) = (self.find(source)?, self.find(target)?);
        let id = self.id(source)?;
        self.ensure_empty(target)?;
        self.caps.get_mut(&id).unwrap().place = target;
        Ok(())
    }

    fn revoke(&mut self, slot: u64) -> Outcome {
        let id = self.id(self.find(slot)?)?;
        while let Some(child) = self.first_child(id) {
            if self.caps[&child].place == Place::Header {
                self.empty(child);
            } else {
                self.remove(child);
            }
            if !self.caps.contains_key(&id) {
                return Err(EMPTY_SLOT);
            }
        }
        Ok(())
    }

    /// Deletes a capability. "Its children become children of its parent."
    fn remove(&mut self, id: Id) {
        let cap = self.caps.remove(&id).unwrap();
        for child in self.caps.values_mut() {
            if child.parent == Some(id) {
                child.parent = cap.parent;
            }
        }
        if let Place::Connection(place) = cap.place {
            // "When the connection of the device ends, also by `revoke`, it loses its numbers."
            self.owners.retain(|_, owner| *owner != place);
        }
        let object = cap.what.object();
        let is_last = { self.caps.values() }
            .all(|other| other.place == Place::Header || other.what.object() != object);
        if !is_last {
            return;
        }
        match cap.what {
            What::PageTable { at, .. } | What::AddressSpace { at } | What::DeviceSpace { at } => {
                self.empty_mappings(at);
            }
            // "It becomes dying", also if it is empty. An Untyped with such a child is not
            // reset before somebody has looked at it.
            What::CapTable { .. } => {
                self.insert(cap.what, cap.parent, Place::Header);
            }
            _ => {}
        }
    }

    /// "Everything mapped directly in it becomes unmapped."
    fn empty_mappings(&mut self, table: u64) {
        for cap in self.caps.values_mut() {
            if cap.what.spot().is_some_and(|spot| spot.table == table) {
                cap.what.set_spot(None);
            }
        }
    }

    /// Returns a capability in this CapTable.
    fn first_in(&self, table: u64) -> Option<Id> {
        let is_inside = |cap: &Cap| matches!(cap.place, Place::Slot(at, _) if at == table);
        let mut all = self.caps.iter();
        all.find(|(_, cap)| is_inside(cap)).map(|(id, _)| *id)
    }

    /// Empties a dying CapTable, and finishes it.
    fn empty(&mut self, header: Id) {
        let What::CapTable { at, .. } = self.caps[&header].what else {
            unreachable!("only a CapTable has a header");
        };
        while let Some(id) = self.first_in(at) {
            self.remove(id);
        }
        self.caps.remove(&header);
    }

    /// The kernel empties all dying objects.
    pub fn sweep(&mut self) {
        let is_header = |(id, cap): (&Id, &Cap)| (cap.place == Place::Header).then_some(*id);
        while let Some(header) = self.caps.iter().find_map(is_header) {
            self.empty(header);
        }
    }

    // Mapping.

    /// Returns what is mapped in a table of this level for this address.
    fn mapped_at(&self, table: u64, level: u64, address: u64) -> Option<What> {
        let index = index(level, address);
        let is_there = |spot: Spot| spot.table == table && spot.index == index;
        { self.caps.values() }
            .find(|cap| cap.what.spot().is_some_and(is_there))
            .map(|cap| cap.what)
    }

    /// Returns the PageTable to which this entry leads.
    fn table_at(&self, table: u64, level: u64, address: u64) -> Option<u64> {
        match self.mapped_at(table, level, address)? {
            What::PageTable { at, .. } => Some(at),
            _ => None,
        }
    }

    /// Finds the space of `map_page` or `map_table`. The bool is true for a DeviceSpace.
    fn space(&self, place: Place) -> Outcome<(u64, bool)> {
        match self.what(place)? {
            What::AddressSpace { at } => Ok((at, false)),
            What::DeviceSpace { at } => Ok((at, true)),
            _ => Err(WRONG_KIND),
        }
    }

    fn map_page(&mut self, page: u64, space: u64, address: u64, access: u64) -> Outcome {
        if !address.is_multiple_of(4096) || address >= PROGRAM_END {
            return Err(INVALID_ADDRESS);
        }
        if access & READ == 0 || access > 15 {
            return Err(INVALID_ACCESS);
        }
        let (page, space) = (self.find(page)?, self.find(space)?);
        let id = self.id(page)?;
        let What::Page {
            rights,
            is_device,
            spot,
            ..
        } = self.caps[&id].what
        else {
            return Err(WRONG_KIND);
        };
        let (space, is_for_device) = self.space(space)?;
        if is_for_device {
            if is_refused(address) {
                return Err(INVALID_ADDRESS);
            }
            if access & (EXTRA | COMBINE) != 0 || is_device {
                return Err(INVALID_ACCESS);
            }
        }
        let wanted = access & (READ | WRITE | EXTRA);
        if rights & wanted != wanted || (access & COMBINE != 0 && !is_device) {
            return Err(INVALID_ACCESS);
        }
        if spot.is_some() {
            return Err(ALREADY_MAPPED);
        }
        let mut table = space;
        for level in [4, 3, 2] {
            table = { self.table_at(table, level, address) }.ok_or(NO_PAGE_TABLE)?;
        }
        if self.mapped_at(table, 1, address).is_some() {
            return Err(ADDRESS_IN_USE);
        }
        let spot = Spot {
            table,
            index: index(1, address),
            level: 0,
            can_write: access & WRITE != 0,
        };
        self.caps.get_mut(&id).unwrap().what.set_spot(Some(spot));
        Ok(())
    }

    /// `device-spaces.md`: "Both `map_page` and `map_table` refuse these addresses", which are
    /// those that are special for a DeviceSpace. This does so at the same point as `map_page`.
    fn map_table(&mut self, table: u64, space: u64, address: u64) -> Outcome {
        if address >= PROGRAM_END {
            return Err(INVALID_ADDRESS);
        }
        let (table, space) = (self.find(table)?, self.find(space)?);
        let id = self.id(table)?;
        let What::PageTable { at, spot } = self.caps[&id].what else {
            return Err(WRONG_KIND);
        };
        let (space, is_for_device) = self.space(space)?;
        if is_for_device && is_refused(address) {
            return Err(INVALID_ADDRESS);
        }
        if spot.is_some() {
            return Err(ALREADY_MAPPED);
        }
        if self.mappings().any(|(spot, _)| spot.table == at) {
            return Err(TABLE_NOT_EMPTY);
        }
        let mut above = space;
        for level in [4, 3, 2] {
            match self.table_at(above, level, address) {
                Some(next) => above = next,
                None => {
                    let spot = Spot {
                        table: above,
                        index: index(level, address),
                        level: level - 1,
                        can_write: true,
                    };
                    self.caps.get_mut(&id).unwrap().what.set_spot(Some(spot));
                    return Ok(());
                }
            }
        }
        Err(ADDRESS_IN_USE)
    }

    fn unmap(&mut self, slot: u64) -> Outcome {
        let id = self.id(self.find(slot)?)?;
        let what = self.caps[&id].what;
        match what {
            What::Page { .. } => {}
            What::PageTable { at, .. } => self.empty_mappings(at),
            _ => return Err(WRONG_KIND),
        }
        self.caps.get_mut(&id).unwrap().what.set_spot(None);
        Ok(())
    }

    // Permissions, connections and messages.

    /// Checks that the slot holds this kind of permission, and that the number is in its range.
    fn ensure_in_range(&self, slot: Place, wanted: u64, number: u64) -> Outcome {
        match self.what(slot)? {
            What::Range { kind, first, count } if kind == wanted => {
                if number < first || number - first >= count {
                    return Err(OUT_OF_RANGE);
                }
                Ok(())
            }
            _ => Err(WRONG_KIND),
        }
    }

    fn narrow(&mut self, source: u64, target: u64, first: u64, count: u64) -> Outcome {
        if count == 0 {
            return Err(INVALID_COUNT);
        }
        let (source, target) = (self.find(source)?, self.find(target)?);
        let parent = self.id(source)?;
        let What::Range {
            kind,
            first: start,
            count: all,
        } = self.caps[&parent].what
        else {
            return Err(WRONG_KIND);
        };
        let end = first.checked_add(count).ok_or(OUT_OF_RANGE)?;
        if first < start || end > start + all {
            return Err(OUT_OF_RANGE);
        }
        self.ensure_empty(target)?;
        let what = What::Range { kind, first, count };
        self.insert(what, Some(parent), target);
        Ok(())
    }

    fn connect_device(&mut self, devices: u64, place: u64, space: u64) -> Outcome {
        let devices = self.find(devices)?;
        let space = match space {
            0 => None,
            space => Some(self.find(space)?),
        };
        self.ensure_in_range(devices, DEVICES, place)?;
        if !self.scene.has_iommu {
            return Err(NO_IOMMU);
        }
        let place = u16::try_from(place).unwrap();
        if self.scene.is_refused(place) {
            return Err(INVALID_DEVICE);
        }
        let source = match space {
            None => None,
            Some(space) => {
                let id = self.id(space)?;
                if !matches!(self.caps[&id].what, What::DeviceSpace { .. }) {
                    return Err(WRONG_KIND);
                }
                Some(id)
            }
        };
        let connection = self.id_at(Place::Connection(place));
        let count = u64::try_from(self.connected().len()).unwrap();
        if source.is_some() && connection.is_none() && count >= MOST_DEVICES {
            return Err(TOO_MANY_DEVICES);
        }
        self.touched.insert(place);
        // "A new DeviceSpace for the same device changes nothing about" the numbers.
        let owners = self.owners.clone();
        if let Some(old) = connection {
            self.remove(old);
        }
        if let Some(id) = source {
            self.owners = owners;
            // "A copy of the capability for the DeviceSpace, as a child of the one given."
            let what = self.caps[&id].what;
            self.insert(what, Some(id), Place::Connection(place));
        }
        Ok(())
    }

    fn message_of(&mut self, interrupts: u64, number: u64, devices: u64, place: u64) -> Outcome {
        let (interrupts, devices) = (self.find(interrupts)?, self.find(devices)?);
        self.ensure_in_range(interrupts, INTERRUPTS, number)?;
        if !(FIRST_MESSAGE..AFTER_MESSAGES).contains(&number) {
            return Err(INVALID_INTERRUPT);
        }
        self.ensure_in_range(devices, DEVICES, place)?;
        if self.scene.has_iommu {
            let place = u16::try_from(place).unwrap();
            if self.id_at(Place::Connection(place)).is_none() {
                return Err(NOT_CONNECTED);
            }
            self.owners.insert(number, place);
        }
        Ok(())
    }
}

/// The entry for an address in a table of this level. Each level uses 9 bits.
const fn index(level: u64, address: u64) -> u64 {
    address >> (12 + 9 * (level - 1)) & 511
}
