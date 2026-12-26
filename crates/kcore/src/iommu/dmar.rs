//! The table DMAR, in which the firmware describes the IOMMUs of Intel.
//!
//! It consists of blocks. The numbers come from chapter 8 of Intel's manual about these
//! IOMMUs (D51397, revision 5.20):
//!
//! ```text
//! 48 bytes   about all IOMMUs
//! block 0    an IOMMU, and a list of devices behind it (DRHD)
//! block 1    an area of RAM that devices must reach (RMRR)
//! block 6    devices with special properties (SIDP)
//! ```
//!
//! **A device is named by a path:** a bus, and then a device and function for each bridge on
//! the way. The bus behind a bridge is not in the table, because the firmware or a program
//! chooses it. It is in the settings of the bridge. Nothing here can read those. So
//! [`Description::read`] stops with [`Problem::Bridge`] and names the bridge, and the caller
//! adds it to [`Bridges`] and starts again.
//!
//! Like the other readers of tables, this one only looks at bytes. Whatever they contain, it
//! does not panic and does not read outside them.

use super::ivrs::{Area, insert};
use super::{MAX_AREAS, MAX_UNITS, Places, Unusable, block_at, check_controllers};
use crate::acpi::{Controllers, whole_table};
use crate::addr::{PhysAddr, SizeBits};
use crate::boot::{Block, BootError};
use crate::bytes::{bytes_at, u16_at, u64_at};

/// The letters with which the table starts.
pub(super) const SIGNATURE: [u8; 4] = *b"DMAR";

/// Where the first block starts, after 48 bytes about all of them (section 8.1).
pub(super) const FIRST_BLOCK: usize = 48;

/// The kind of block that describes an IOMMU (section 8.3).
const UNIT: u16 = 0;

/// The kind of block that describes an area of RAM for devices (section 8.4).
const AREA: u16 = 1;

/// The kind of block about devices with special properties (section 8.9).
const PROPERTIES: u16 = 6;

/// The most devices and buses that the firmware can name one by one.
pub const MAX_NAMED: usize = 128;

/// Reports whether a table is the DMAR, from its first bytes.
#[must_use]
pub fn is_dmar(header: &[u8]) -> bool {
    bytes_at(header, 0) == Some(SIGNATURE)
}

/// Why the table could not be read to its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The path of a device leads over the bridge at this place, and [`Bridges`] does not
    /// contain it yet.
    Bridge(u16),
    /// The kernel cannot use the IOMMUs.
    Unusable(Unusable),
}

impl From<Unusable> for Problem {
    fn from(reason: Unusable) -> Self {
        Self::Unusable(reason)
    }
}

impl From<BootError> for Problem {
    fn from(reason: BootError) -> Self {
        Self::Unusable(Unusable::Damaged(reason))
    }
}

/// The first and the last bus behind a bridge.
type Buses = (u8, u8);

/// What the settings of some PCI bridges say about the buses behind them.
///
/// # Examples
/// ```
/// use kcore::iommu::dmar::Bridges;
///
/// let mut bridges = Bridges::NONE;
/// // 00:1c.0 is a bridge. The buses 3 to 5 are behind it.
/// assert!(bridges.add(0xe0, 0x0001_0000, 0x0005_0300));
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Bridges {
    /// The place of each bridge, and its buses. `None` if there is no working bridge.
    list: [Option<(u16, Option<Buses>)>; Self::MAX],
}

impl Bridges {
    /// The most bridges.
    pub const MAX: usize = 32;

    /// Knows no bridge.
    pub const NONE: Self = Self {
        list: [None; Self::MAX],
    };

    /// Where the settings of a device say what kind it is.
    pub const KIND_REGISTER: u8 = 0x0c;

    /// Where those of a bridge name its buses.
    pub const BUSES_REGISTER: u8 = 0x18;

    /// Adds the bridge at a place, with the four bytes from [`Bridges::KIND_REGISTER`] on and
    /// those from [`Bridges::BUSES_REGISTER`] on. If there is no such device, or it is no
    /// bridge, then nothing is behind it. Returns `false` if there is no room.
    pub fn add(&mut self, place: u16, kind: u32, buses: u32) -> bool {
        let [_, _, kind, _] = kind.to_le_bytes();
        let [_, first, last, _] = buses.to_le_bytes();
        let [_, own] = place.to_le_bytes();
        // Bit 7 only says that the device has several functions. A bridge that nobody has
        // set up has the bus 0 behind it.
        let is_bridge = kind & 0x7f == 1 && own < first && first <= last;
        insert(&mut self.list, (place, is_bridge.then_some((first, last))))
    }

    /// Returns the buses behind a bridge, or `None` if it does not work.
    ///
    /// # Errors
    /// `Bridge` if nobody has added it.
    fn behind(&self, place: u16) -> Result<Option<Buses>, Problem> {
        for (other, buses) in self.list.iter().flatten() {
            if *other == place {
                return Ok(*buses);
            }
        }
        Err(Problem::Bridge(place))
    }
}

/// An IOMMU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unit {
    /// Where its registers are: a multiple of their size.
    pub registers: PhysAddr,
    /// How many bytes of registers it has, at least 4,096.
    pub size: u64,
    /// Whether it is also for all devices that no block names (`INCLUDE_PCI_ALL`).
    pub takes_rest: bool,
    /// Whether the table names devices behind it that the kernel cannot find.
    pub hides_devices: bool,
}

impl Unit {
    /// Reports whether all its registers lie before those of another one.
    const fn ends_before(&self, other: &Self) -> bool {
        self.registers.raw().saturating_add(self.size) <= other.registers.raw()
    }
}

/// Some places that a block names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Named {
    /// The first place.
    first: u16,
    /// The last one, which can be the same.
    last: u16,
    /// The position of their IOMMU in the list. `None` for devices whose accesses nobody may
    /// force through the processor's caches.
    unit: Option<u8>,
}

/// What a DMAR says about a computer whose IOMMUs the kernel can perhaps use. Their
/// [registers](super::intel::Abilities) say the rest. Each list ends at its first `None`.
///
/// # Examples
/// ```no_run
/// use kcore::iommu::dmar::{Bridges, Description, Problem};
///
/// # let dmar: &[u8] = &[];
/// # let settings_at = |place: u16, register: u8| 0;
/// let mut bridges = Bridges::NONE;
/// let description = loop {
///     match Description::read(dmar, &bridges) {
///         Err(Problem::Bridge(place)) => {
///             let kind = settings_at(place, Bridges::KIND_REGISTER);
///             let buses = settings_at(place, Bridges::BUSES_REGISTER);
///             assert!(bridges.add(place, kind, buses));
///         }
///         result => break result.unwrap(),
///     }
/// };
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    /// What the table says about all IOMMUs together (section 8.1).
    flags: u8,
    /// The IOMMUs.
    pub units: [Option<Unit>; MAX_UNITS],
    /// The number of each interrupt controller, and the place from which it sends its
    /// interrupts.
    pub controllers: [Option<(u8, u16)>; Controllers::MAX],
    /// The areas for devices. The same area can be there several times, for different
    /// devices.
    pub areas: [Option<Area>; MAX_AREAS],
    /// The devices that the table names.
    named: [Option<Named>; MAX_NAMED],
}

impl Description {
    /// Reads the DMAR.
    ///
    /// # Errors
    /// `Bridge` if the settings of a bridge are needed first. `Unusable` if the table is
    /// damaged, or if the kernel cannot use all of the IOMMUs.
    pub fn read(table: &[u8], bridges: &Bridges) -> Result<Self, Problem> {
        let table = whole_table(table, SIGNATURE)?;
        let [flags] = bytes_at(table, 37).ok_or(BootError::TableCutShort)?;
        let mut description = Self {
            flags,
            units: [None; MAX_UNITS],
            controllers: [None; Controllers::MAX],
            areas: [None; MAX_AREAS],
            named: [None; MAX_NAMED],
        };
        let mut at = FIRST_BLOCK;
        while let Some(block) = block_at(table, at)? {
            match u16_at(block, 0) {
                Some(UNIT) => description.add_unit(block, bridges)?,
                Some(AREA) => description.add_areas(block, bridges)?,
                Some(PROPERTIES) => description.add_properties(block, bridges)?,
                // The others are about things that the kernel does not use, such as devices
                // that translate addresses themselves.
                _ => {}
            }
            at = at.saturating_add(block.len());
        }
        if description.units.first().copied().flatten().is_none() {
            return Err(Unusable::NoUnit.into());
        }
        Ok(description)
    }

    /// Reports whether one of the IOMMUs is responsible for all devices that no block names.
    /// If not, the kernel must [look for them](Search).
    #[must_use]
    pub fn has_unit_for_rest(&self) -> bool {
        let mut has_one = false;
        for unit in self.units.iter().flatten() {
            has_one |= unit.takes_rest;
        }
        has_one
    }

    /// Fails if there is no IOMMU for the device at a place, as far as the table says.
    ///
    /// # Errors
    /// `HiddenDevice`.
    pub fn check_device(&self, place: u16) -> Result<(), Unusable> {
        if self.has_unit_for_rest() || self.unit_of(place, place).is_some() {
            Ok(())
        } else {
            Err(Unusable::HiddenDevice(place))
        }
    }

    /// Returns the first IOMMU that the table names for any of these places.
    fn unit_of(&self, first: u16, last: u16) -> Option<u8> {
        for named in self.named.iter().flatten() {
            if named.unit.is_some() && named.first <= last && first <= named.last {
                return named.unit;
            }
        }
        None
    }

    /// Fails if the firmware says that the IOMMUs cannot limit interrupts, or asks the kernel
    /// not to use them. The kernel must switch them off also then, so [`Description::read`]
    /// does not check this.
    ///
    /// # Errors
    /// `NoInterrupts` or `OptedOut`.
    pub const fn check_flags(&self) -> Result<(), Unusable> {
        if self.flags & 1 == 0 {
            return Err(Unusable::NoInterrupts);
        }
        // The firmware does not want an x2APIC (`X2APIC_OPT_OUT`), which the kernel always
        // uses, or no IOMMU at all (`DMA_REMAP_OPT_OUT`).
        if self.flags & (1 << 1 | 1 << 3) != 0 {
            return Err(Unusable::OptedOut);
        }
        Ok(())
    }

    /// Fails unless the table says for each interrupt controller of the MADT from which
    /// place it sends its interrupts.
    ///
    /// # Errors
    /// `HiddenController` with the number of the first one that is missing.
    pub fn check_controllers(&self, controllers: &Controllers) -> Result<(), Unusable> {
        check_controllers(&self.controllers, controllers)
    }

    /// Returns the places that nobody may connect: those without an IOMMU, and those whose
    /// accesses can pass the processor's caches. `can_force` says for each IOMMU whether it
    /// can prevent that.
    ///
    /// If it is not clear to which IOMMU a device belongs, the answer is on the safe side.
    #[must_use]
    pub fn unlimited(&self, can_force: &[bool; MAX_UNITS]) -> Places {
        let mut is_unclear = false;
        for (unit, can_force) in self.units.iter().flatten().zip(can_force) {
            is_unclear |= unit.hides_devices && !can_force;
        }
        let mut places = Places::NONE;
        if is_unclear {
            places.add(0, u16::MAX);
            return places;
        }
        // From one place to the next, the answer changes only where a named range begins or
        // has ended.
        let mut first = 0;
        loop {
            let mut last = u16::MAX;
            for named in self.named.iter().flatten() {
                if named.first > first {
                    last = last.min(named.first.saturating_sub(1));
                } else if named.last >= first {
                    last = last.min(named.last);
                }
            }
            if self.is_unlimited(first, can_force) {
                places.add(first, last);
            }
            let Some(next) = last.checked_add(1) else {
                return places;
            };
            first = next;
        }
    }

    /// Does the work of [`Description::unlimited`] for one place.
    fn is_unlimited(&self, place: u16, can_force: &[bool; MAX_UNITS]) -> bool {
        let mut has_unit = false;
        let mut is_unlimited = false;
        for named in self.named.iter().flatten() {
            if named.first <= place && place <= named.last {
                has_unit |= named.unit.is_some();
                is_unlimited |= match named.unit {
                    Some(unit) => can_force.get(usize::from(unit)) != Some(&true),
                    None => true,
                };
            }
        }
        if has_unit {
            return is_unlimited;
        }
        for (unit, can_force) in self.units.iter().flatten().zip(can_force) {
            if unit.takes_rest {
                return is_unlimited || !can_force;
            }
        }
        // Nobody is responsible for this device.
        true
    }

    /// Adds the IOMMU that a block describes, and the devices that it names.
    fn add_unit(&mut self, block: &[u8], bridges: &Bridges) -> Result<(), Problem> {
        let mut new = unit(block)?;
        let mut position: u8 = 0;
        for unit in self.units.iter().flatten() {
            let overlaps = !unit.ends_before(&new) && !new.ends_before(unit);
            if overlaps || unit.takes_rest && new.takes_rest {
                return Err(Unusable::Contradiction.into());
            }
            position = position.saturating_add(1);
        }
        let mut at = 16;
        while let Some(scope) = scope_at(block, at)? {
            let target = scope.follow(bridges)?;
            match (scope.kind, target) {
                (CONTROLLER, Some(target)) => {
                    let controller = (scope.number, target.place);
                    for (number, _) in self.controllers.iter().flatten() {
                        if *number == scope.number {
                            return Err(Unusable::Contradiction.into());
                        }
                    }
                    if !insert(&mut self.controllers, controller) {
                        return Err(Unusable::TooManyControllers.into());
                    }
                }
                (DEVICE | BRIDGE | OTHER_DEVICE, Some(target)) => {
                    self.name(target, Some(position))?;
                    new.hides_devices |= target.is_broken;
                }
                (DEVICE | BRIDGE | OTHER_DEVICE, None) => new.hides_devices = true,
                // An interrupt controller without a place stays out of the list, and
                // `check_controllers` finds that. The kernel lets no timer send messages.
                _ => {}
            }
            at = at.saturating_add(scope.len);
        }
        if insert(&mut self.units, new) {
            Ok(())
        } else {
            Err(Unusable::TooManyUnits.into())
        }
    }

    /// Notes that these places belong to an IOMMU, or have a special property.
    ///
    /// # Errors
    /// `Contradiction` if one of them belongs to another IOMMU, and `TooManyDevices`.
    fn name(&mut self, target: Target, unit: Option<u8>) -> Result<(), Unusable> {
        for (first, last) in target.ranges().into_iter().flatten() {
            let other = self.unit_of(first, last);
            if unit.is_some() && other.is_some() && other != unit {
                return Err(Unusable::Contradiction);
            }
            if !insert(&mut self.named, Named { first, last, unit }) {
                return Err(Unusable::TooManyDevices);
            }
        }
        Ok(())
    }

    /// Adds the area that a block describes, for each device that it names (section 8.4).
    fn add_areas(&mut self, block: &[u8], bridges: &Bridges) -> Result<(), Problem> {
        let short = BootError::TableCutShort;
        let group = u16_at(block, 6).ok_or(short)?;
        let start = u64_at(block, 8).ok_or(short)?;
        // Unlike in most tables, this is the last byte.
        let last = u64_at(block, 16).ok_or(short)?;
        if group != 0 {
            return Err(Unusable::SeveralGroups.into());
        }
        let wrong = Unusable::WrongArea;
        let end = last.checked_add(1).ok_or(wrong)?;
        // Only whole pages are allowed (section 8.4). More would let the device reach what the
        // firmware has not named.
        let has_part = (start | end) & SizeBits::PAGE.bytes().wrapping_sub(1) != 0;
        if has_part || start >= end || end > SizeBits::MAX.bytes() {
            return Err(wrong.into());
        }
        let start = PhysAddr::new(start);
        let mut at = 24;
        while let Some(scope) = scope_at(block, at)? {
            let is_device = matches!(scope.kind, DEVICE | BRIDGE | OTHER_DEVICE);
            // A device that does not exist needs no area.
            if is_device && let Some(target) = scope.follow(bridges)? {
                for (first, last) in target.ranges().into_iter().flatten() {
                    let area = Area {
                        first,
                        last,
                        start,
                        len: end.saturating_sub(start.raw()),
                        // The manual asks for both (section 3.16).
                        read: true,
                        write: true,
                    };
                    if !insert(&mut self.areas, area) {
                        return Err(Unusable::TooManyAreas.into());
                    }
                }
            }
            at = at.saturating_add(scope.len);
        }
        Ok(())
    }

    /// Notes the devices for which nobody may set the bit `SNP`, with which the kernel forces
    /// accesses through the caches.
    fn add_properties(&mut self, block: &[u8], bridges: &Bridges) -> Result<(), Problem> {
        let mut at = 8;
        while let Some(scope) = scope_at(block, at)? {
            // `REQ_WO_PASID_PGSNP_NOTALLOWED` in section 8.3.1.
            if scope.flags & 1 << 2 != 0
                && let Some(target) = scope.follow(bridges)?
            {
                self.name(target, None)?;
            }
            at = at.saturating_add(scope.len);
        }
        Ok(())
    }
}

/// Looks for all PCI devices of the computer, one place after the other. The caller reads the
/// first four bytes of the settings at each place, and those from [`Bridges::KIND_REGISTER`]
/// on. If there is no device, all bits are 1.
///
/// It looks at all 256 buses. So it also finds devices behind bridges, and those on buses to
/// which no bridge leads.
///
/// # Examples
/// ```
/// use kcore::iommu::dmar::Search;
///
/// let mut search = Search::ALL;
/// let mut found = Vec::new();
/// while let Some(place) = search.place() {
///     // 00:03.0 is the only device, and has one function.
///     let name = if place == 0x18 { 0x1001_1af4 } else { u32::MAX };
///     if search.next(name, 0) {
///         found.push(place);
///     }
/// }
/// assert_eq!(found, [0x18]);
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Search {
    /// The next place. `None` at the end.
    place: Option<u16>,
    /// Whether the device there has several functions.
    has_functions: bool,
}

impl Search {
    /// Has not looked at any place yet.
    pub const ALL: Self = Self {
        place: Some(0),
        has_functions: false,
    };

    /// Returns the place to look at, or `None` at the end.
    #[must_use]
    pub const fn place(&self) -> Option<u16> {
        self.place
    }

    /// Goes on to the next place, and reports whether there is a device at this one. `name`
    /// and `kind` are its settings.
    ///
    /// Only the first function of a device says whether there are others, in bit 7 of its
    /// kind. Without the first one, there are none.
    pub fn next(&mut self, name: u32, kind: u32) -> bool {
        let Some(place) = self.place else {
            return false;
        };
        let [maker, more, ..] = name.to_le_bytes();
        let exists = [maker, more] != [u8::MAX; 2];
        if place & 7 == 0 {
            self.has_functions = exists && kind & 1 << 23 != 0;
        }
        self.place = if self.has_functions {
            place.checked_add(1)
        } else {
            (place | 7).checked_add(1)
        };
        exists
    }
}

/// Reads a block about an IOMMU, without the devices behind it (section 8.3).
fn unit(block: &[u8]) -> Result<Unit, Unusable> {
    let short = BootError::TableCutShort;
    let [flags, _] = bytes_at(block, 4).ok_or(short)?;
    let group = u16_at(block, 6).ok_or(short)?;
    if group != 0 {
        return Err(Unusable::SeveralGroups);
    }
    let Block { start, len: size } = kept(block).ok_or(short)?;
    let end = start.checked_add(size);
    let is_possible = start.raw() != 0
        && start.raw().is_multiple_of(size)
        && end.is_some_and(|end| end.raw() <= SizeBits::MAX.bytes());
    if !is_possible {
        return Err(Unusable::WrongUnit);
    }
    Ok(Unit {
        registers: start,
        size,
        takes_rest: flags & 1 != 0,
        hides_devices: false,
    })
}

// The kinds of a scope (section 8.3.1).
/// A PCI device.
const DEVICE: u8 = 1;
/// A PCI bridge, with everything behind it.
const BRIDGE: u8 = 2;
/// An interrupt controller for devices.
const CONTROLLER: u8 = 3;
/// A device that is not on PCI, but has a place for the IOMMU.
const OTHER_DEVICE: u8 = 5;

/// An entry of a block that names a device ("device scope", section 8.3.1).
#[derive(Clone, Copy, Debug)]
struct Scope<'a> {
    /// What it names.
    kind: u8,
    /// Its properties. They mean something only in a block of kind [`PROPERTIES`].
    flags: u8,
    /// For an interrupt controller: its number in the MADT.
    number: u8,
    /// The first bus of the path.
    bus: u8,
    /// The path: two bytes for each step.
    path: &'a [u8],
    /// How many bytes the entry has.
    len: usize,
}

/// What a scope names.
#[derive(Clone, Copy, Debug)]
struct Target {
    /// The place of the device itself.
    place: u16,
    /// The buses behind it, if all that is behind it is named too.
    behind: Option<Buses>,
    /// Whether it is no working bridge, although the table says that it is one.
    is_broken: bool,
}

impl Target {
    /// Returns all places that are named, as the first and the last one of each range.
    const fn ranges(self) -> [Option<(u16, u16)>; 2] {
        let behind = match self.behind {
            Some((first, last)) => Some((
                u16::from_le_bytes([0, first]),
                u16::from_le_bytes([u8::MAX, last]),
            )),
            None => None,
        };
        [Some((self.place, self.place)), behind]
    }
}

/// Returns the scope that starts at `at`, or `None` at the end of the block.
fn scope_at(block: &[u8], at: usize) -> Result<Option<Scope<'_>>, BootError> {
    if at >= block.len() {
        return Ok(None);
    }
    let short = BootError::TableCutShort;
    let rest = block.get(at..).unwrap_or(&[]);
    let [kind, length, flags, _, number, bus] = bytes_at(rest, 0).ok_or(short)?;
    let len = usize::from(length);
    let path = rest.get(6..len).ok_or(short)?;
    // Half a step, or none, makes no sense.
    if path.is_empty() || !path.len().is_multiple_of(2) {
        return Err(short);
    }
    Ok(Some(Scope {
        kind,
        flags,
        number,
        bus,
        path,
        len,
    }))
}

impl Scope<'_> {
    /// Follows the path. Returns `None` if there is no such device.
    ///
    /// # Errors
    /// `Bridge` if the settings of a bridge are needed first.
    fn follow(&self, bridges: &Bridges) -> Result<Option<Target>, Problem> {
        let mut bus = self.bus;
        let mut at = 0;
        while let Some([device, function]) = bytes_at(self.path, at) {
            if device > 31 || function > 7 {
                return Ok(None);
            }
            let place = u16::from_le_bytes([device.wrapping_shl(3) | function, bus]);
            at = at.saturating_add(2);
            if at < self.path.len() {
                let Some((next, _)) = bridges.behind(place)? else {
                    return Ok(None);
                };
                bus = next;
                continue;
            }
            let behind = if self.kind == BRIDGE {
                bridges.behind(place)?
            } else {
                None
            };
            return Ok(Some(Target {
                place,
                behind,
                is_broken: self.kind == BRIDGE && behind.is_none(),
            }));
        }
        Ok(None)
    }
}

/// Reports whether a block is about an area that a device must reach.
pub(super) fn is_area(block: &[u8]) -> bool {
    u16_at(block, 0) == Some(AREA)
}

/// Returns the addresses that a block names, if it names any.
pub(super) fn kept(block: &[u8]) -> Option<Block> {
    let start = u64_at(block, 8)?;
    let len = match u16_at(block, 0)? {
        UNIT => {
            let [size] = bytes_at(block, 5)?;
            // The registers have 2^size Pages. Only the lowest 4 bits count.
            let pages = 1_u64.checked_shl(u32::from(size & 0xf))?;
            pages.saturating_mul(SizeBits::PAGE.bytes())
        }
        // This one names the last byte instead of the length.
        AREA => u64_at(block, 16)?.checked_sub(start)?.saturating_add(1),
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

    /// Builds a DMAR with these blocks.
    fn dmar(blocks: &[&[u8]]) -> Vec<u8> {
        let mut content = std::vec![0; 12];
        // The width of addresses, and that interrupts can be limited.
        (content[0], content[1]) = (38, 1);
        content.extend(blocks.concat());
        table(b"DMAR", &content)
    }

    /// Builds a block about an IOMMU with 2^`size` Pages of registers.
    fn unit(size: u8, registers: u64) -> Vec<u8> {
        let mut block = std::vec![0, 0, 24, 0, 1, size, 0, 0];
        block.extend(registers.to_le_bytes());
        // An I/O APIC with the number 2, at f0:1f.0.
        block.extend([3, 8, 0, 0, 2, 0xf0, 0x1f, 0]);
        block
    }

    /// Builds a block about an area for the device 00:14.0.
    fn area(first: u64, last: u64) -> Vec<u8> {
        let mut block = std::vec![1, 0, 32, 0, 0, 0, 0, 0];
        block.extend(first.to_le_bytes());
        block.extend(last.to_le_bytes());
        block.extend([1, 8, 0, 0, 0, 0, 0x14, 0]);
        block
    }

    fn all_kept(table: &[u8]) -> Vec<(u64, u64)> {
        Kept::new(table)
            .map(|block| (block.start.raw(), block.len))
            .collect()
    }

    #[test]
    fn registers_and_areas_are_kept() {
        let table = dmar(&[
            &unit(0, 0xfed9_0000),
            &unit(0xfa, 0xfed9_1000),
            // A block about ports, which names no addresses.
            &[2, 0, 8, 0, 1, 0, 0, 0],
            &area(0x7b80_0000, 0x7fff_ffff),
            // A kind that does not exist yet.
            &[99, 0, 4, 0],
            &area(0x1000, 0x1fff),
        ]);
        assert!(is_dmar(&table) && !is_dmar(b"IVRS"));
        let expected = [
            (0xfed9_0000, 0x1000),
            (0xfed9_1000, 0x40_0000),
            (0x7b80_0000, 0x480_0000),
            (0x1000, 0x1000),
        ];
        assert_eq!(all_kept(&table), expected);
        // What is wrong ends the list, but what came before it counts.
        let [good, more] = [unit(0, 0x1000), unit(0, 0x2000)];
        for wrong in [&[0, 0, 3, 0][..], &[0, 0, 0, 0], &[0, 0, 200, 0]] {
            let table = dmar(&[&good, wrong, &more]);
            assert_eq!(all_kept(&table), [(0x1000, 0x1000)]);
        }
    }

    #[test]
    fn impossible_ranges_do_no_harm() {
        let table = dmar(&[
            &area(0x2000, 0x1fff),
            &area(0x3000, 0x2000),
            &area(0, u64::MAX),
            &unit(15, u64::MAX - 0xfff),
            // Too short for their kinds.
            &[0, 0, 4, 0],
            &[1, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ]);
        assert_eq!(all_kept(&table), [(0, u64::MAX), (u64::MAX - 0xfff, 0xfff)]);
    }

    #[test]
    fn damaged_tables_name_nothing_or_less() {
        let good = dmar(&[&unit(0, 0xfed9_0000), &area(0x1000, 0x1fff)]);
        for length in 0..good.len() {
            assert_eq!(all_kept(&good[..length]), []);
        }
        let step = if cfg!(miri) { 29 } else { 1 };
        for at in (0..good.len()).step_by(step) {
            for value in (0..=255).step_by(step) {
                let mut bad = good.clone();
                bad[at] = value;
                if bad != good {
                    assert_eq!(all_kept(&bad), []);
                }
                fix_sum(&mut bad);
                assert!(all_kept(&bad).len() <= bad.len() / 4);
            }
        }
    }

    /// Builds a block about an IOMMU with 4 KiB of registers and these scopes.
    fn unit_with(flags: u8, registers: u64, scopes: &[&[u8]]) -> Vec<u8> {
        let mut block = std::vec![0, 0, 0, 0, flags, 0, 0, 0];
        block.extend(registers.to_le_bytes());
        block.extend(scopes.concat());
        with_length(block)
    }

    /// Builds a block about devices with these properties.
    fn properties(scopes: &[&[u8]]) -> Vec<u8> {
        let mut block = std::vec![6, 0, 0, 0, 0, 0, 0, 0];
        block.extend(scopes.concat());
        with_length(block)
    }

    /// Writes the length of a block into it.
    fn with_length(mut block: Vec<u8>) -> Vec<u8> {
        let length = u16::try_from(block.len()).unwrap();
        block[2..4].copy_from_slice(&length.to_le_bytes());
        block
    }

    /// Builds a scope. `number` is that of an interrupt controller.
    fn scope(kind: u8, number: u8, bus: u8, path: &[[u8; 2]]) -> Vec<u8> {
        let length = u8::try_from(6 + 2 * path.len()).unwrap();
        let mut scope = std::vec![kind, length, 0, 0, number, bus];
        scope.extend(path.concat());
        scope
    }

    fn read(blocks: &[&[u8]]) -> Result<Description, Problem> {
        Description::read(&dmar(blocks), &Bridges::NONE)
    }

    /// Returns the reason why the IOMMUs cannot be used.
    fn reason(blocks: &[&[u8]]) -> Unusable {
        match read(blocks) {
            Err(Problem::Unusable(reason)) => reason,
            other => panic!("{other:?}"),
        }
    }

    /// Returns the ranges of places that nobody can connect.
    fn unlimited(description: &Description, can_force: &[bool]) -> Vec<(u16, u16)> {
        let mut all = [false; MAX_UNITS];
        all[..can_force.len()].copy_from_slice(can_force);
        let places = description.unlimited(&all);
        let mut ranges: Vec<(u16, u16)> = Vec::new();
        for place in 0..=u16::MAX {
            if !places.contains(place) {
                continue;
            }
            match ranges.last_mut() {
                Some((_, last)) if last.checked_add(1) == Some(place) => *last = place,
                _ => ranges.push((place, place)),
            }
        }
        ranges
    }

    /// A laptop: one IOMMU for the graphics chip, and one for all other devices.
    fn laptop() -> Vec<Vec<u8>> {
        std::vec![
            unit_with(0, 0xfed9_0000, &[&scope(1, 0, 0, &[[2, 0]])]),
            unit_with(
                1,
                0xfed9_1000,
                &[&scope(3, 2, 0, &[[0x1e, 7]]), &scope(4, 0, 0, &[[0x1e, 6]]),],
            ),
            area(0x3e2_e000, 0x3e4_dfff),
        ]
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "all 65,536 places are too many, and no unsafe code runs"
    )]
    fn a_laptop_is_read_completely() {
        let blocks = laptop();
        let blocks: Vec<&[u8]> = blocks.iter().map(Vec::as_slice).collect();
        let description = read(&blocks).unwrap();
        let unit = |registers, takes_rest| Unit {
            registers: PhysAddr::new(registers),
            size: 4096,
            takes_rest,
            hides_devices: false,
        };
        let units = [
            Some(unit(0xfed9_0000, false)),
            Some(unit(0xfed9_1000, true)),
        ];
        assert_eq!(description.units[..2], units);
        assert_eq!(description.units[2..], [None; 6]);
        assert_eq!(description.controllers[0], Some((2, 0x00f7)));
        assert_eq!(description.controllers[1], None);
        let expected = Area {
            first: 0xa0,
            last: 0xa0,
            start: PhysAddr::new(0x3e2_e000),
            len: 0x2_0000,
            read: true,
            write: true,
        };
        assert_eq!(description.areas[0], Some(expected));
        assert_eq!(description.areas[1], None);
        // The graphics chip is at 00:02.0.
        assert_eq!(unlimited(&description, &[false, true]), [(0x10, 0x10)]);
        assert_eq!(unlimited(&description, &[true, true]), []);
        assert_eq!(unlimited(&description, &[false, false]), [(0, 0xffff)]);
        let rest = [(0, 0x0f), (0x11, 0xffff)];
        assert_eq!(unlimited(&description, &[true, false]), rest);
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "all 65,536 places are too many, and no unsafe code runs"
    )]
    fn a_path_leads_over_bridges() {
        let far = scope(1, 0, 0, &[[0x1c, 0], [0, 0], [3, 1]]);
        let bridge = scope(2, 0, 0, &[[0x1d, 0]]);
        let block = unit_with(0, 0xfed9_0000, &[&far, &bridge]);
        let area = {
            let mut block = area(0x1000, 0x1fff);
            block.truncate(24);
            block.extend(&far);
            block.extend(&bridge);
            with_length(block)
        };
        let table = dmar(&[&block, &area]);
        let mut bridges = Bridges::NONE;
        let read = |bridges: &Bridges| Description::read(&table, bridges);
        // 00:1c.0 leads to bus 3, 03:00.0 to bus 4, and 00:1d.0 to the buses 5 to 7. The
        // second one has several functions.
        for (place, kind, buses) in [
            (0x00e0, 0x0001_0010, 0x0004_0300),
            (0x0300, 0x0081_0000, 0x0004_0403),
            (0x00e8, 0x0001_0000, 0x0007_0500),
        ] {
            assert_eq!(read(&bridges), Err(Problem::Bridge(place)));
            assert!(bridges.add(place, kind, buses));
        }
        let description = read(&bridges).unwrap();
        assert!(!description.units[0].unwrap().hides_devices);
        let places = [(0x0419, 0x0419), (0x00e8, 0x00e8), (0x0500, 0x07ff)];
        let found: Vec<_> = description.areas.iter().flatten().collect();
        assert_eq!(found.len(), 3);
        for (area, (first, last)) in found.into_iter().zip(places) {
            assert_eq!((area.first, area.last), (first, last));
        }
        // Nobody is responsible for the others.
        assert_eq!(unlimited(&description, &[false]), [(0, 0xffff)]);
        let others = [(0, 0xe7), (0xe9, 0x418), (0x41a, 0x4ff), (0x800, 0xffff)];
        assert_eq!(unlimited(&description, &[true]), others);
        for (first, last) in others {
            for place in [first, last] {
                let expected = Err(Unusable::HiddenDevice(place));
                assert_eq!(description.check_device(place), expected);
            }
        }
        for place in [0xe8, 0x419, 0x500, 0x7ff] {
            assert_eq!(description.check_device(place), Ok(()));
        }
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "all 65,536 places are too many, and no unsafe code runs"
    )]
    fn a_bridge_that_does_not_work_leads_nowhere() {
        let far = scope(1, 0, 0, &[[0x1c, 0], [0, 0]]);
        let all = scope(2, 0, 0, &[[0x1c, 0]]);
        let rest = unit_with(1, 0xfed9_1000, &[]);
        for (kind, buses) in [
            // Nothing is there, no bridge, a bridge that nobody has set up, and one that
            // leads back.
            (u32::MAX, u32::MAX),
            (0, 0x0004_0300),
            (0x0001_0000, 0),
            (0x0001_0000, 0x0003_0400),
        ] {
            let mut bridges = Bridges::NONE;
            assert!(bridges.add(0xe0, kind, buses));
            for scope in [&far, &all] {
                let unit = unit_with(0, 0xfed9_0000, &[scope]);
                let table = dmar(&[&unit, &rest]);
                let description = Description::read(&table, &bridges).unwrap();
                assert!(description.units[0].unwrap().hides_devices);
                // Any device could belong to the first one.
                assert_eq!(unlimited(&description, &[false, true]), [(0, 0xffff)]);
                assert_eq!(unlimited(&description, &[true, true]), []);
            }
            // An area for a device that does not exist is for nobody.
            let mut area = area(0x1000, 0x1fff);
            area.truncate(24);
            area.extend(&far);
            let table = dmar(&[&rest, &with_length(area)]);
            let description = Description::read(&table, &bridges).unwrap();
            assert_eq!(description.areas, [None; MAX_AREAS]);
        }
        let mut bridges = Bridges::NONE;
        for place in 0..32 {
            assert!(bridges.add(place, 0, 0));
        }
        assert!(!bridges.add(32, 0, 0) && bridges.add(31, 0, 0));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "all 65,536 places are too many, and no unsafe code runs"
    )]
    fn some_devices_must_not_be_forced_through_the_caches() {
        let mut marked = scope(1, 0, 0, &[[5, 0]]);
        marked[2] = 1 << 2;
        let mut other = scope(1, 0, 0, &[[6, 0]]);
        other[2] = !(1 << 2);
        let description = read(&[
            &unit_with(1, 0xfed9_0000, &[]),
            &properties(&[&marked, &other]),
        ])
        .unwrap();
        assert_eq!(unlimited(&description, &[true]), [(0x28, 0x28)]);
        // The same device can also be named by its IOMMU.
        let device = scope(1, 0, 0, &[[5, 0]]);
        let description = read(&[
            &unit_with(0, 0xfed9_0000, &[&device]),
            &unit_with(1, 0xfed9_1000, &[]),
            &properties(&[&marked]),
        ])
        .unwrap();
        assert_eq!(unlimited(&description, &[true, true]), [(0x28, 0x28)]);
    }

    #[test]
    fn two_iommus_cannot_be_responsible_for_one_device() {
        let device = scope(1, 0, 0, &[[5, 0]]);
        let rest = unit_with(1, 0xfed9_2000, &[&device]);
        let first = unit_with(0, 0xfed9_0000, &[&device, &device]);
        assert!(read(&[&first]).is_ok());
        assert_eq!(reason(&[&first, &rest]), Unusable::Contradiction);
        // The bridge at 00:06.0 leads to bus 2, and the other one names a device there.
        let bridge = unit_with(0, 0xfed9_0000, &[&scope(2, 0, 0, &[[6, 0]])]);
        for (bus, is_contradiction) in [(1, false), (2, true), (3, false)] {
            let behind = unit_with(0, 0xfed9_1000, &[&scope(1, 0, bus, &[[0, 0]])]);
            let mut bridges = Bridges::NONE;
            assert!(bridges.add(0x30, 0x0001_0000, 0x0002_0200));
            for blocks in [[&bridge[..], &behind], [&behind, &bridge]] {
                let result = Description::read(&dmar(&blocks), &bridges);
                let expected = Err(Problem::Unusable(Unusable::Contradiction));
                assert_eq!(result == expected, is_contradiction, "{bus}");
                assert_eq!(result.is_ok(), !is_contradiction);
            }
        }
        // The same controller at two places, and at one place twice.
        for path in [[1, 0], [2, 0]] {
            let one = scope(3, 4, 0, &[[1, 0]]);
            let other = scope(3, 4, 0, &[path]);
            let block = unit_with(1, 0xfed9_0000, &[&one, &other]);
            assert_eq!(reason(&[&block]), Unusable::Contradiction);
        }
        // Registers inside others.
        let mut large = unit_with(0, 0xfed9_0000, &[]);
        large[5] = 2;
        for (start, is_contradiction) in [
            (0xfed8_f000, false),
            (0xfed9_0000, true),
            (0xfed9_3000, true),
            (0xfed9_4000, false),
        ] {
            let small = unit_with(1, start, &[]);
            for blocks in [[&large[..], &small], [&small, &large]] {
                let found = read(&blocks);
                let expected = Err(Problem::Unusable(Unusable::Contradiction));
                assert_eq!(found == expected, is_contradiction, "{start:#x}");
            }
        }
    }

    /// Every place of a computer is looked at once, and the functions of a device only if the
    /// first one says that there are several.
    #[test]
    fn the_search_finds_every_device() {
        // Several functions with a gap, one that says nothing about others, a function without
        // a first one, and the last place of all.
        let devices = [
            (0x0000, 0x0080_0000),
            (0x0002, 0),
            (0x0007, 0),
            (0x0008, 0x0001_0000),
            (0x0009, 0),
            (0x0013, 0x0080_0000),
            (0xfff8, 0x0081_0000),
            (0xffff, 0),
        ];
        let mut search = Search::ALL;
        let mut found = Vec::new();
        let mut looks = 0;
        while let Some(place) = search.place() {
            let device = devices.iter().find(|(other, _)| *other == place);
            let (name, kind) = device.map_or((u32::MAX, u32::MAX), |(_, kind)| (0x1af4, *kind));
            if search.next(name, kind) {
                found.push(place);
            }
            looks += 1;
        }
        assert_eq!(found, [0, 2, 7, 8, 0xfff8, 0xffff]);
        // Two devices have 7 more functions each.
        assert_eq!(looks, 8192 + 14);
        assert!(!search.next(0, 0));
    }

    /// The table of QEMU's computer: one IOMMU that names each device of the first bus.
    #[test]
    #[cfg_attr(
        miri,
        ignore = "all 65,536 places are too many, and no unsafe code runs"
    )]
    fn a_table_can_name_each_device() {
        let named = [(0, 0), (1, 0), (4, 0), (0x1f, 0), (0x1f, 2), (0x1f, 3)];
        let mut scopes = std::vec![scope(3, 0, 0xff, &[[0, 0]])];
        scopes.extend(named.map(|(device, function)| scope(1, 0, 0, &[[device, function]])));
        let scopes: Vec<&[u8]> = scopes.iter().map(Vec::as_slice).collect();
        let description = read(&[&unit_with(0, 0xfed9_0000, &scopes)]).unwrap();
        assert!(!description.has_unit_for_rest());
        let places = named.map(|(device, function)| u16::from(device << 3 | function));
        let refused = description.unlimited(&[true; MAX_UNITS]);
        for place in 0..=u16::MAX {
            let is_named = places.contains(&place);
            assert_eq!(description.check_device(place).is_ok(), is_named);
            assert_eq!(refused.contains(place), !is_named, "{place:#x}");
        }
        assert!(refused.contains(0x100) && refused.contains(0xff00));
        // An IOMMU for the rest is responsible for everything.
        let description = read(&[&unit_with(1, 0xfed9_0000, &[])]).unwrap();
        assert!(description.has_unit_for_rest());
        assert_eq!(description.check_device(0x1234), Ok(()));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "all 65,536 places are too many, and no unsafe code runs"
    )]
    fn too_many_ranges_refuse_more_and_not_less() {
        // Every second function of the first devices.
        let scopes: Vec<_> = (0..40_u8)
            .map(|n| scope(1, 0, 0, &[[n / 4, n % 4 * 2]]))
            .collect();
        let scopes: Vec<&[u8]> = scopes.iter().map(Vec::as_slice).collect();
        let description = read(&[
            &unit_with(0, 0xfed9_0000, &scopes),
            &unit_with(1, 0xfed9_1000, &[]),
        ])
        .unwrap();
        let mut expected: Vec<_> = (0..31).map(|n| (2 * n, 2 * n)).collect();
        expected.push((62, 78));
        assert_eq!(unlimited(&description, &[false, true]), expected);
        // The other way round, the last range is the long one.
        let rest = unlimited(&description, &[true, false]);
        assert_eq!(rest.len(), 32);
        assert_eq!(rest[31], (63, 0xffff));
    }

    #[test]
    fn what_the_kernel_cannot_use_has_a_reason() {
        let good = unit(0, 0xfed9_0000);
        let mut other_group = good.clone();
        other_group[6] = 1;
        let mut area_of_group = area(0x1000, 0x1fff);
        area_of_group[6] = 1;
        let rest = |registers| unit_with(1, registers, &[]);
        for (blocks, expected) in [
            (std::vec![], Unusable::NoUnit),
            (std::vec![area(0x1000, 0x1fff)], Unusable::NoUnit),
            (std::vec![other_group], Unusable::SeveralGroups),
            (
                std::vec![good.clone(), area_of_group],
                Unusable::SeveralGroups,
            ),
            (
                std::vec![good.clone(), good.clone()],
                Unusable::Contradiction,
            ),
            (
                std::vec![rest(0x1000), rest(0x2000)],
                Unusable::Contradiction,
            ),
            (std::vec![unit(0, 0)], Unusable::WrongUnit),
            (std::vec![unit(0, 0xfed9_0800)], Unusable::WrongUnit),
            (std::vec![unit(1, 0xfed9_1000)], Unusable::WrongUnit),
            (std::vec![unit(0, u64::MAX - 0xfff)], Unusable::WrongUnit),
            (
                std::vec![good.clone(), area(0x2000, 0x1fff)],
                Unusable::WrongArea,
            ),
            (
                std::vec![good.clone(), area(0, u64::MAX)],
                Unusable::WrongArea,
            ),
        ] {
            let blocks: Vec<&[u8]> = blocks.iter().map(Vec::as_slice).collect();
            assert_eq!(reason(&blocks), expected);
        }

        let many: Vec<_> = (1..=9).map(|n| unit_with(0, n << 12, &[])).collect();
        let many: Vec<&[u8]> = many.iter().map(Vec::as_slice).collect();
        assert!(read(&many[..8]).is_ok());
        assert_eq!(reason(&many), Unusable::TooManyUnits);
        let areas: Vec<_> = (1..=17).map(|n| area(n << 12, (n << 12) + 0xfff)).collect();
        let mut blocks: Vec<&[u8]> = std::vec![&good];
        blocks.extend(areas.iter().map(Vec::as_slice));
        assert!(read(&blocks[..17]).is_ok());
        assert_eq!(reason(&blocks), Unusable::TooManyAreas);
        let devices = |count: u8| {
            let scopes: Vec<_> = (0..count).map(|n| scope(1, 0, n, &[[1, 0]])).collect();
            let scopes: Vec<&[u8]> = scopes.iter().map(Vec::as_slice).collect();
            unit_with(0, 0x1000, &scopes)
        };
        assert!(read(&[&devices(128)]).is_ok());
        assert_eq!(reason(&[&devices(129)]), Unusable::TooManyDevices);
        let controllers = |count: u8| {
            let scopes: Vec<_> = (0..count).map(|n| scope(3, n, 0, &[[n, 0]])).collect();
            let scopes: Vec<&[u8]> = scopes.iter().map(Vec::as_slice).collect();
            unit_with(0, 0x1000, &scopes)
        };
        assert!(read(&[&controllers(8)]).is_ok());
        assert_eq!(reason(&[&controllers(9)]), Unusable::TooManyControllers);
    }

    #[test]
    fn the_firmware_can_be_against_it() {
        let unit = unit(0, 0xfed9_0000);
        for (flags, expected) in [
            (0b0000, Some(Unusable::NoInterrupts)),
            (0b0001, None),
            // The firmware has kept devices away from RAM until now.
            (0b0101, None),
            (0b0011, Some(Unusable::OptedOut)),
            (0b1001, Some(Unusable::OptedOut)),
        ] {
            let mut table = dmar(&[&unit]);
            table[37] = flags;
            fix_sum(&mut table);
            let description = Description::read(&table, &Bridges::NONE).unwrap();
            let result = description.check_flags().err();
            assert_eq!(result, expected, "{flags:#b}");
        }
    }

    #[test]
    fn an_interrupt_controller_without_a_place_is_missed() {
        let mut content = std::vec![0; 8];
        content.extend([1, 12, 2, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0]);
        let madt = table(b"APIC", &content);
        let controllers = Controllers::new(&madt).unwrap();
        let named = read(&[&unit(0, 0xfed9_0000)]).unwrap();
        assert_eq!(named.controllers[0], Some((2, 0xf0f8)));
        assert_eq!(named.check_controllers(&controllers), Ok(()));
        let hidden = read(&[&unit_with(1, 0xfed9_0000, &[])]).unwrap();
        let expected = Err(Unusable::HiddenController(2));
        assert_eq!(hidden.check_controllers(&controllers), expected);
        // An impossible place does not count.
        let wrong = scope(3, 2, 0xf0, &[[32, 0]]);
        let hidden = read(&[&unit_with(1, 0xfed9_0000, &[&wrong])]).unwrap();
        assert_eq!(hidden.check_controllers(&controllers), expected);
    }

    #[test]
    fn an_area_has_only_whole_pages() {
        let good = unit(0, 0xfed9_0000);
        let description = read(&[&good, &area(0x1000, 0x3fff)]).unwrap();
        let found = description.areas[0].unwrap();
        assert_eq!((found.start.raw(), found.len), (0x1000, 0x3000));
        for (first, last) in [(0x1234, 0x3fff), (0x1000, 0x3000), (0x1800, 0x27ff)] {
            assert_eq!(reason(&[&good, &area(first, last)]), Unusable::WrongArea);
        }
    }

    #[test]
    fn a_damaged_description_does_no_harm() {
        let blocks = laptop();
        let blocks: Vec<&[u8]> = blocks.iter().map(Vec::as_slice).collect();
        let good = dmar(&blocks);
        for length in 0..good.len() {
            let result = Description::read(&good[..length], &Bridges::NONE);
            assert!(matches!(
                result,
                Err(Problem::Unusable(Unusable::Damaged(_)))
            ));
        }
        let step = if cfg!(miri) { 29 } else { 1 };
        for at in (0..good.len()).step_by(step) {
            for value in (0..=255).step_by(step) {
                let mut bad = good.clone();
                bad[at] = value;
                fix_sum(&mut bad);
                if let Ok(description) = Description::read(&bad, &Bridges::NONE) {
                    let _ =
                        description.unlimited(&[false, true, true, true, true, true, true, true]);
                }
            }
        }
    }
}
