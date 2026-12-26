//! Which devices are connected, who may send which message, and what the IOMMUs must be
//! told about it.
//!
//! **A connection** is a capability for a DeviceSpace in a CapTable of the kernel, which no
//! program can name. So it ends like any other capability when the one that it was made
//! from is revoked. Connection `c` has slot `c + 2` there, because slot 1 names the table
//! itself (rule 30 of the invariants).
//!
//! **A list of what the IOMMUs know** stands next to what is true now. [`Core::take_iommu_work`]
//! compares both. So whoever changes something only sets a flag, and nobody has to notice
//! at once that `revoke` has ended a connection.

use abi::Error;

use super::{CONNECTIONS, DeviceEntry, IommuWork, MESSAGES};
use crate::addr::PhysAddr;
use crate::cap::{Cap, Range, Reader, Rights};
use crate::ops::Core;
use crate::paging::LINKS;
use crate::slot::SlotAddr;

/// The slot of connection 0 in the kernel's table.
const FIRST_SLOT: u64 = 2;

/// A connected device: its place, and the top table of its DeviceSpace.
pub(crate) type Connected = Option<(u16, PhysAddr)>;

/// The connected devices, and what the IOMMUs know of them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Connections {
    /// The kernel's CapTable, if it uses the IOMMUs.
    table: Option<PhysAddr>,
    /// The place of each connection. If its slot is empty, it has ended, and
    /// [`Core::forget_ended`] removes the place.
    pub(crate) places: [Option<u16>; CONNECTIONS],
    /// For each number for messages, from 128 on: the connection that it belongs to.
    pub(crate) owners: [Option<u8>; MESSAGES],
    /// What the IOMMUs were told last about each connection.
    pub(crate) told: [Connected; CONNECTIONS],
    /// What they were told last about each number.
    pub(crate) told_owners: [Option<u8>; MESSAGES],
    /// A place that was not connected and must reach nothing from now on. It may have
    /// reached areas of the firmware.
    pub(crate) block: Option<u16>,
}

impl Connections {
    /// No device is connected.
    pub(crate) const fn new(table: Option<PhysAddr>) -> Self {
        Self {
            table,
            places: [None; CONNECTIONS],
            owners: [None; MESSAGES],
            told: [None; CONNECTIONS],
            told_owners: [None; MESSAGES],
            block: None,
        }
    }

    /// Returns the kernel's CapTable for connected devices. `None` if it uses no IOMMU.
    pub(crate) const fn table(&self) -> Option<PhysAddr> {
        self.table
    }

    /// Returns the slot of a connection.
    pub(crate) fn slot(&self, connection: u8) -> Option<SlotAddr> {
        let index = FIRST_SLOT.saturating_add(u64::from(connection));
        Some(SlotAddr::in_container(self.table?, index))
    }

    /// Returns the connection of the device at `place`.
    fn find(&self, place: u16) -> Option<u8> {
        let mut places = (0..).zip(self.places);
        places.find_map(|(connection, other)| (other == Some(place)).then_some(connection))
    }

    /// Returns a number that no connection has. It must also be one that the IOMMUs know
    /// nothing of. Otherwise two devices would have the same domain for a moment, and that
    /// is not allowed if they have different tables.
    fn find_free(&self) -> Option<u8> {
        let mut all = (0..).zip(self.places.into_iter().zip(self.told));
        all.find_map(|(connection, (place, told))| {
            (place.is_none() && told.is_none()).then_some(connection)
        })
    }

    /// Notes where a connection belongs, or that it is free.
    fn set_place(&mut self, connection: u8, place: Option<u16>) {
        if let Some(entry) = self.places.get_mut(usize::from(connection)) {
            *entry = place;
        }
    }

    /// Returns how the IOMMUs get from what they were told to `now`.
    fn compare(&self, now: &[Connected; CONNECTIONS]) -> IommuWork {
        let mut work = IommuWork::NOTHING;
        // One for `block`, and at most one for each connection: a number that has ended is
        // not used again before the IOMMUs know that.
        let mut entries = work.entries.iter_mut();
        let ended = self.told.iter().zip(now);
        let ended = ended.filter_map(|(told, now)| if now.is_none() { *told } else { None });
        for place in self.block.into_iter().chain(ended.map(|(place, _)| place)) {
            if let Some(entry) = entries.next() {
                *entry = Some((place, DeviceEntry::Blocked));
            }
        }
        for (connection, (told, now)) in (0..).zip(self.told.iter().zip(now)) {
            if let Some((place, top)) = *now
                && told != now
                && let Some(entry) = entries.next()
            {
                *entry = Some((place, DeviceEntry::Connected { top, connection }));
            }
        }
        let owners = self.told_owners.into_iter().zip(self.owners);
        for (message, (old, new)) in work.messages.iter_mut().zip(owners) {
            *message = (old != new).then_some((old, new));
        }
        let places = self.told.iter().zip(now).map(|(told, now)| now.or(*told));
        for (bit, (entry, connected)) in (0..).zip(work.places.iter_mut().zip(places)) {
            if let Some((place, _)) = connected {
                *entry = Some(place);
                work.domains |= 1 << bit;
            }
        }
        work
    }
}

/// The calls about devices, and what the kernel must tell the IOMMUs.
impl Core {
    /// Connects the device at `place` with a DeviceSpace, instead of the one that it had
    /// before. It keeps its numbers for messages. Without a DeviceSpace, only ends the
    /// connection. Then the device loses its numbers, and the areas of the firmware if it
    /// had not been connected yet.
    ///
    /// The kernel must do what [`Core::take_iommu_work`] returns before the next call.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `devices` does not hold Devices,
    /// `OutOfRange` if `place` is not in the range, `NoIommu`, `InvalidDevice` for a place
    /// that nobody can connect, `EmptySlot` or `WrongKind` if `space` does not hold a
    /// DeviceSpace, `TooManyDevices` if 64 others are connected.
    ///
    /// # Panics
    /// If `space` is a slot of the kernel's table, which no program can name. Also if the
    /// kernel has not told the IOMMUs about the last change, and both calls end something
    /// at places that were not connected.
    pub fn connect_device(
        &mut self,
        devices: SlotAddr,
        place: u64,
        space: Option<SlotAddr>,
    ) -> Result<(), Error> {
        let place = self.place_in(devices, place)?;
        let iommu = self.machine().iommu.ok_or(Error::NoIommu)?;
        if iommu.refuses(place) {
            return Err(Error::InvalidDevice);
        }
        if let Some(source) = space {
            match self.cap(source) {
                Cap::DeviceSpace { .. } => {}
                Cap::Empty => return Err(Error::EmptySlot),
                _ => return Err(Error::WrongKind),
            }
        }
        self.forget_ended();
        let connections = self.connections();
        let old = connections.find(place);
        match space {
            Some(source) => {
                let connection = old.or_else(|| connections.find_free());
                let connection = connection.ok_or(Error::TooManyDevices)?;
                let target = connections.slot(connection).ok_or(Error::NoIommu)?;
                assert!(source != target, "{source:?} would be copied into itself");
                // This can finish a DeviceSpace, but it empties no other slot. So `source`
                // still holds its capability afterwards.
                self.delete(target);
                self.copy(source, target, Rights::ALL, 0)?;
                self.connections_mut().set_place(connection, Some(place));
            }
            None => self.disconnect(old, place),
        }
        let (_, watched) = self.parts();
        watched.announce(Reader::Iommu);
        Ok(())
    }

    /// Ends a connection, if there is one, and everything else that the device at `place`
    /// could reach.
    fn disconnect(&mut self, connection: Option<u8>, place: u16) {
        let slot = connection.and_then(|connection| self.connections().slot(connection));
        if let Some(slot) = slot {
            self.delete(slot);
        }
        let connections = self.connections_mut();
        let mut told = connections.told.into_iter().flatten();
        if told.any(|(other, _)| other == place) {
            // The IOMMUs learn from the comparison that this one has ended.
            return;
        }
        assert!(
            connections.block.is_none_or(|other| other == place),
            "the IOMMUs were not told about the last change"
        );
        connections.block = Some(place);
    }

    /// Gives an interrupt that is a message to the device at `place`, and returns the
    /// address and the value that the device must write to send it. It belongs to no other
    /// device any more. Without an IOMMU, only returns the numbers.
    ///
    /// The kernel must do what [`Core::take_iommu_work`] returns before the next call.
    ///
    /// # Errors
    /// As [`Core::acknowledge`], but `InvalidInterrupt` if it is not a message. Then
    /// `EmptySlot` or `WrongKind` if `devices` does not hold Devices, `OutOfRange` if
    /// `place` is not in the range, `NotConnected` if the kernel uses an IOMMU and the
    /// device has no connection.
    pub fn message_of(
        &mut self,
        interrupts: SlotAddr,
        number: u64,
        devices: SlotAddr,
        place: u64,
    ) -> Result<(u64, u64), Error> {
        let interrupt = self.interrupt_in(interrupts, number)?;
        let index = interrupt.message().ok_or(Error::InvalidInterrupt)?;
        let place = self.place_in(devices, place)?;
        let machine = self.machine();
        let Some(iommu) = machine.iommu else {
            // `Machine::assert_valid` checked that the sum fits.
            let value = machine.first_vector.saturating_add(interrupt.get());
            return Ok((machine.message_address, value));
        };
        self.forget_ended();
        let connections = self.connections_mut();
        let connection = connections.find(place).ok_or(Error::NotConnected)?;
        let owner = connections.owners.get_mut(usize::from(index));
        if let Some(owner) = owner
            && *owner != Some(connection)
        {
            *owner = Some(connection);
            let (_, watched) = self.parts();
            watched.announce(Reader::Iommu);
        }
        Ok((iommu.message_address(), u64::from(index)))
    }

    /// Returns what the IOMMUs must be told, and forgets that there was something. The
    /// kernel must do all of it before the next call of any method, and before a program
    /// runs. `None` if there is nothing to tell.
    pub fn take_iommu_work(&mut self) -> Option<IommuWork> {
        let (_, watched) = self.parts();
        if !core::mem::take(&mut watched.flush_devices) {
            return None;
        }
        self.forget_ended();
        let now = self.connected_devices();
        let connections = self.connections_mut();
        let work = connections.compare(&now);
        connections.told = now;
        connections.told_owners = connections.owners;
        connections.block = None;
        // This is the only way in which an IOMMU learns about a top table. Its entries for
        // tables were written back one by one, but nobody has done that for the empty ones.
        for (_, entry) in work.entries.iter().flatten() {
            if let DeviceEntry::Connected { top, .. } = entry {
                self.parts().0.write_back(*top, LINKS);
            }
        }
        (work != IommuWork::NOTHING).then_some(work)
    }

    /// Reports whether [`Core::take_iommu_work`] has something to look at.
    pub(crate) const fn has_iommu_work(&self) -> bool {
        self.watched().flush_devices
    }

    /// Returns all connected devices, by the number of their connection.
    pub(crate) fn connected_devices(&self) -> [Connected; CONNECTIONS] {
        let connections = self.connections();
        let mut now = [None; CONNECTIONS];
        for (connection, (entry, place)) in (0..).zip(now.iter_mut().zip(connections.places)) {
            *entry = place.zip(self.space_of(connection));
        }
        now
    }

    /// Returns the top table of the DeviceSpace that a connection leads to, or `None` if
    /// its slot is empty.
    fn space_of(&self, connection: u8) -> Option<PhysAddr> {
        match self.cap(self.connections().slot(connection)?) {
            Cap::DeviceSpace { object } => Some(object),
            _ => None,
        }
    }

    /// Removes the places of all connections that have ended with their capability. Their
    /// numbers belong to nobody from now on.
    fn forget_ended(&mut self) {
        let now = self.connected_devices();
        let connections = self.connections_mut();
        for (place, connected) in connections.places.iter_mut().zip(now) {
            *place = connected.map(|(place, _)| place);
        }
        for owner in &mut connections.owners {
            let connected = owner.and_then(|owner| now.get(usize::from(owner)).copied().flatten());
            if connected.is_none() {
                *owner = None;
            }
        }
    }

    /// Returns `place` if the capability in `slot` includes it.
    ///
    /// # Errors
    /// `EmptySlot`, `WrongKind` or `OutOfRange`.
    fn place_in(&self, slot: SlotAddr, place: u64) -> Result<u16, Error> {
        let range = match self.cap(slot) {
            Cap::Empty => return Err(Error::EmptySlot),
            Cap::Devices { first, count } => Range { first, count },
            _ => return Err(Error::WrongKind),
        };
        let one = Range {
            first: place,
            count: 1,
        };
        if !range.includes(one) {
            return Err(Error::OutOfRange);
        }
        u16::try_from(place).map_err(|_| Error::OutOfRange)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::BTreeMap;
    use std::vec;
    use std::vec::Vec;

    use abi::number;

    use super::*;
    use crate::calls::handle;
    use crate::cap::ObjectType;
    use crate::machine::{Machine, REGISTERS};
    use crate::testing::{
        DEVICES, INTEL, INTERRUPTS, MACHINE, Numbers, PORTS, Program, REFUSED, steps, with_iommu,
        with_program, with_program_on,
    };

    /// The place of a disk, and that of a network card.
    const DISK: u64 = 24;
    const CARD: u64 = 0x100;

    /// The slots of two DeviceSpaces.
    const SPACE: u64 = 10;
    const OTHER: u64 = 11;

    /// Runs `test` with all permissions and two DeviceSpaces, on a computer with an IOMMU.
    fn with_spaces(test: impl FnOnce(Program)) {
        with_iommu(|mut program| {
            program.add_devices();
            program.retype(ObjectType::DeviceSpace, 2, SPACE);
            program.check_rules();
            test(program);
        });
    }

    /// Connects a device with the DeviceSpace in this slot, or ends its connection.
    fn connect(program: &mut Program, place: u64, space: Option<u64>) -> Result<(), Error> {
        let devices = program.slot(DEVICES);
        let space = space.map(|index| program.slot(index));
        let result = program.core.connect_device(devices, place, space);
        program.check_rules();
        result
    }

    /// Gives a number for messages to a device.
    fn give(program: &mut Program, number: u64, place: u64) -> Result<(u64, u64), Error> {
        let (interrupts, devices) = (program.slot(INTERRUPTS), program.slot(DEVICES));
        let result = program.core.message_of(interrupts, number, devices, place);
        program.check_rules();
        result
    }

    /// What a work contains: entries by place, for each number its old and its new owner,
    /// and the place of each connection.
    type Changes = (Vec<(u16, DeviceEntry)>, Vec<Moved>, Vec<(u8, u16)>);

    /// The number of a message minus 128, its old owner and its new one.
    type Moved = (usize, Option<u8>, Option<u8>);

    /// Takes the work, and returns what it contains without the gaps.
    fn take(program: &mut Program) -> Option<Changes> {
        let work = program.core.take_iommu_work()?;
        program.check_rules();
        let messages = work.messages.into_iter().enumerate();
        let messages = messages.filter_map(|(index, change)| change.map(|(a, b)| (index, a, b)));
        let places = (0..).zip(work.places);
        let places: Vec<(u8, u16)> = places.filter_map(|(c, place)| Some((c, place?))).collect();
        let bits = places.iter().fold(0, |bits, (c, _)| bits | 1 << c);
        assert_eq!(work.domains, bits);
        Some((
            work.entries.into_iter().flatten().collect(),
            messages.collect(),
            places,
        ))
    }

    /// The entry of a device that is connected with the DeviceSpace in this slot.
    fn to(program: &Program, space: u64, connection: u8) -> DeviceEntry {
        let top = program.object(space);
        DeviceEntry::Connected { top, connection }
    }

    #[test]
    fn a_connection_begins_changes_and_ends() {
        with_spaces(|mut program| {
            assert_eq!(take(&mut program), None);
            assert_eq!(connect(&mut program, DISK, Some(SPACE)), Ok(()));
            let first = to(&program, SPACE, 0);
            let work = (vec![(24, first)], vec![], vec![(0, 24)]);
            assert_eq!(take(&mut program), Some(work));
            assert_eq!(take(&mut program), None);

            // Another DeviceSpace, without a moment in between.
            assert_eq!(connect(&mut program, DISK, Some(OTHER)), Ok(()));
            let second = to(&program, OTHER, 0);
            let work = (vec![(24, second)], vec![], vec![(0, 24)]);
            assert_eq!(take(&mut program), Some(work));

            // A second device can use the same one.
            assert_eq!(connect(&mut program, CARD, Some(OTHER)), Ok(()));
            let third = to(&program, OTHER, 1);
            let work = (vec![(0x100, third)], vec![], vec![(0, 24), (1, 0x100)]);
            assert_eq!(take(&mut program), Some(work));

            assert_eq!(connect(&mut program, DISK, None), Ok(()));
            let blocked = (vec![(24, DeviceEntry::Blocked)], vec![]);
            let work = (blocked.0, blocked.1, vec![(0, 24), (1, 0x100)]);
            assert_eq!(take(&mut program), Some(work));
        });
    }

    /// "The kernel keeps a copy of the capability for the DeviceSpace, as a child of the
    /// one given. So revoking that one ends the connection, and deleting it does not."
    #[test]
    fn revoking_ends_a_connection_and_deleting_does_not() {
        with_spaces(|mut program| {
            connect(&mut program, DISK, Some(SPACE)).unwrap();
            assert_eq!(give(&mut program, 130, DISK), Ok((0xfee0_0000, 2)));
            take(&mut program).unwrap();
            let slot = program.slot(SPACE);
            let mut budget = steps(100);
            let _ = program.core.revoke(slot, &mut budget).unwrap();
            program.check_rules();
            let work = (
                vec![(24, DeviceEntry::Blocked)],
                vec![(2, Some(0), None)],
                vec![(0, 24)],
            );
            assert_eq!(take(&mut program), Some(work));
            assert_eq!(give(&mut program, 130, DISK), Err(Error::NotConnected));

            connect(&mut program, DISK, Some(SPACE)).unwrap();
            take(&mut program).unwrap();
            let top = program.object(SPACE);
            program.core.delete(slot);
            // Only the flag was set. The device keeps what it has.
            let work = (vec![], vec![], vec![(0, 24)]);
            assert_eq!(take(&mut program), Some(work));
            assert_eq!(program.core.connected_devices()[0], Some((24, top)));
        });
    }

    /// The entries of a DeviceSpace and the connections use the same flag.
    #[test]
    fn a_mapping_reaches_all_connected_devices() {
        with_spaces(|mut program| {
            for place in [DISK, CARD] {
                connect(&mut program, place, Some(SPACE)).unwrap();
            }
            take(&mut program).unwrap();
            program.map_three_tables_in(SPACE, 0x5000, 20);
            let work = (vec![], vec![], vec![(0, 24), (1, 0x100)]);
            assert_eq!(take(&mut program), Some(work));
        });
    }

    #[test]
    fn a_number_belongs_to_one_device() {
        with_spaces(|mut program| {
            connect(&mut program, DISK, Some(SPACE)).unwrap();
            connect(&mut program, CARD, Some(SPACE)).unwrap();
            take(&mut program).unwrap();
            assert_eq!(give(&mut program, 175, DISK), Ok((0xfee0_0000, 47)));
            let places = vec![(0, 24), (1, 0x100)];
            let work = (vec![], vec![(47, None, Some(0))], places.clone());
            assert_eq!(take(&mut program), Some(work));
            // Asking again changes nothing.
            assert_eq!(give(&mut program, 175, DISK), Ok((0xfee0_0000, 47)));
            assert_eq!(take(&mut program), None);
            assert_eq!(give(&mut program, 175, CARD), Ok((0xfee0_0000, 47)));
            let work = (vec![], vec![(47, Some(0), Some(1))], places.clone());
            assert_eq!(take(&mut program), Some(work));
            // A new DeviceSpace changes nothing about the numbers.
            connect(&mut program, CARD, Some(OTHER)).unwrap();
            let entry = to(&program, OTHER, 1);
            let work = (vec![(0x100, entry)], vec![], places);
            assert_eq!(take(&mut program), Some(work));
            assert_eq!(program.core.connections().owners[47], Some(1));
        });
    }

    /// It may have reached areas of the firmware, which the core does not know.
    #[test]
    fn a_device_without_a_connection_can_be_blocked() {
        with_spaces(|mut program| {
            assert_eq!(connect(&mut program, DISK, None), Ok(()));
            let work = (vec![(24, DeviceEntry::Blocked)], vec![], vec![]);
            assert_eq!(take(&mut program), Some(work));
            // Also if it has got a connection that the IOMMUs do not know of yet.
            assert_eq!(connect(&mut program, DISK, Some(SPACE)), Ok(()));
            assert_eq!(connect(&mut program, DISK, None), Ok(()));
            let work = (vec![(24, DeviceEntry::Blocked)], vec![], vec![]);
            assert_eq!(take(&mut program), Some(work));
        });
    }

    #[test]
    #[should_panic(expected = "were not told about the last change")]
    fn two_places_cannot_be_blocked_in_one_round() {
        with_spaces(|mut program| {
            for place in [DISK, CARD] {
                let _ = connect(&mut program, place, None);
            }
        });
    }

    /// Until the IOMMUs have forgotten the old device, no other one can have its number.
    #[test]
    fn a_number_of_a_connection_is_not_used_again_at_once() {
        with_spaces(|mut program| {
            connect(&mut program, DISK, Some(SPACE)).unwrap();
            take(&mut program).unwrap();
            connect(&mut program, DISK, None).unwrap();
            connect(&mut program, CARD, Some(OTHER)).unwrap();
            let entry = to(&program, OTHER, 1);
            let entries = vec![(24, DeviceEntry::Blocked), (0x100, entry)];
            let work = (entries, vec![], vec![(0, 24), (1, 0x100)]);
            assert_eq!(take(&mut program), Some(work));
            connect(&mut program, DISK, Some(SPACE)).unwrap();
            let entry = to(&program, SPACE, 0);
            let work = (vec![(24, entry)], vec![], vec![(0, 24), (1, 0x100)]);
            assert_eq!(take(&mut program), Some(work));
        });
    }

    #[test]
    fn at_most_64_devices_are_connected() {
        with_spaces(|mut program| {
            for place in 0x200..0x240 {
                assert_eq!(connect(&mut program, place, Some(SPACE)), Ok(()));
            }
            let too_many = Err(Error::TooManyDevices);
            assert_eq!(connect(&mut program, DISK, Some(SPACE)), too_many);
            // These need no new connection.
            assert_eq!(connect(&mut program, DISK, None), Ok(()));
            assert_eq!(connect(&mut program, 0x23f, Some(OTHER)), Ok(()));
            let (entries, _, places) = take(&mut program).unwrap();
            assert_eq!((entries.len(), places.len()), (65, 64));
            assert_eq!(entries[0], (24, DeviceEntry::Blocked));
            assert_eq!(entries[64], (0x23f, to(&program, OTHER, 63)));
            assert_eq!(connect(&mut program, 0x210, None), Ok(()));
            take(&mut program).unwrap();
            assert_eq!(connect(&mut program, DISK, Some(SPACE)), Ok(()));
            assert_eq!(program.core.connections().places[0x10], Some(24));
        });
    }

    /// Lets the current Thread make a call, and returns the registers with its results.
    fn call(program: &mut Program, number: u64, arguments: [u64; 4]) -> (u64, [u64; 2]) {
        let format = MACHINE.registers;
        let mut registers = [0x77; REGISTERS];
        registers[format.number] = number;
        for (position, argument) in format.arguments.into_iter().zip(arguments) {
            registers[position] = argument;
        }
        program.core.save_registers(&registers);
        let work = handle(&mut program.core, &mut steps(100));
        assert_eq!(work, None);
        program.check_rules();
        let after = program.core.registers().unwrap();
        let results = [format.badge, format.label].map(|position| after[position]);
        (after[format.number], results)
    }

    /// Both calls check in the order of `docs/spec/syscalls.md`. Each line has all the
    /// mistakes of those after it, as far as that is possible.
    #[test]
    fn the_calls_check_in_the_order_of_the_specification() {
        with_spaces(|mut program| {
            let (all, part) = (program.slot(DEVICES), program.slot(40));
            program.core.narrow(all, part, 0x10, 0x10).unwrap();
            let refused = u64::from(REFUSED);
            for (arguments, error) in [
                ([999, 0, 999, 0], Error::InvalidSlot),
                ([DEVICES, 1 << 16, 999, 0], Error::InvalidSlot),
                ([50, 1 << 16, 0, 0], Error::EmptySlot),
                ([PORTS, 1 << 16, 50, 0], Error::WrongKind),
                ([DEVICES, 1 << 16, 50, 0], Error::OutOfRange),
                ([40, 0x20, 50, 0], Error::OutOfRange),
                ([40, 0xf, 0, 0], Error::OutOfRange),
                ([DEVICES, refused, 50, 0], Error::InvalidDevice),
                ([DEVICES, refused, 0, 0], Error::InvalidDevice),
                ([DEVICES, DISK, 50, 0], Error::EmptySlot),
                ([DEVICES, DISK, 3, 0], Error::WrongKind),
            ] {
                let (result, _) = call(&mut program, number::CONNECT_DEVICE, arguments);
                assert_eq!(result, error.number(), "{arguments:?}");
            }
            for (arguments, error) in [
                ([999, 0, 999, 0], Error::InvalidSlot),
                ([PORTS, 5, 999, 0], Error::InvalidSlot),
                ([PORTS, 5, 50, 0], Error::WrongKind),
                ([INTERRUPTS, 177, 50, 0], Error::OutOfRange),
                ([INTERRUPTS, 5, 50, 0], Error::InvalidInterrupt),
                ([INTERRUPTS, 176, 50, 0], Error::InvalidInterrupt),
                ([INTERRUPTS, 128, 50, 1 << 16], Error::EmptySlot),
                ([INTERRUPTS, 128, PORTS, 1 << 16], Error::WrongKind),
                ([INTERRUPTS, 128, DEVICES, 1 << 16], Error::OutOfRange),
                ([INTERRUPTS, 128, 40, 0x20], Error::OutOfRange),
                ([INTERRUPTS, 128, 40, DISK], Error::NotConnected),
            ] {
                let (result, _) = call(&mut program, number::MESSAGE_OF, arguments);
                assert_eq!(result, error.number(), "{arguments:?}");
            }
            let connected = call(&mut program, number::CONNECT_DEVICE, [40, DISK, SPACE, 0]);
            assert_eq!(connected.0, 0);
            let given = call(
                &mut program,
                number::MESSAGE_OF,
                [INTERRUPTS, 128, 40, DISK],
            );
            assert_eq!(given, (0, [0xfee0_0000, 0]));
            // The permission may go, and the connection stays.
            program.core.delete(part);
            assert!(program.core.connected_devices()[0].is_some());
        });
    }

    #[test]
    fn the_calls_follow_the_kind_of_the_iommus() {
        let machine = Machine {
            iommu: Some(INTEL),
            ..MACHINE
        };
        with_program_on(machine, |mut program| {
            program.add_devices();
            program.retype(ObjectType::DeviceSpace, 1, SPACE);
            for place in [0x100, 0x1ff, u64::from(REFUSED)] {
                for space in [None, Some(SPACE)] {
                    let result = connect(&mut program, place, space);
                    assert_eq!(result, Err(Error::InvalidDevice));
                }
            }
            for (number, place) in [(128, 0xff), (175, 0x200)] {
                assert_eq!(connect(&mut program, place, Some(SPACE)), Ok(()));
                let given = give(&mut program, number, place);
                assert_eq!(given, Ok((0xfee0_0018, number - 128)));
                let _ = take(&mut program);
            }
        });
    }

    /// "Without an IOMMU, `message_of` checks the same permissions, but needs no
    /// connection".
    #[test]
    fn without_an_iommu_nothing_can_be_connected() {
        with_program(|mut program| {
            program.add_devices();
            program.retype(ObjectType::DeviceSpace, 1, SPACE);
            for space in [Some(SPACE), Some(50), None] {
                let result = connect(&mut program, DISK, space);
                assert_eq!(result, Err(Error::NoIommu));
            }
            let ports = program.slot(PORTS);
            let result = program.core.connect_device(ports, DISK, None);
            assert_eq!(result, Err(Error::WrongKind));
            assert_eq!(give(&mut program, 130, DISK), Ok((0xfee0_3000, 194)));
            assert_eq!(give(&mut program, 130, 1 << 16), Err(Error::OutOfRange));
            assert_eq!(program.core.take_iommu_work(), None);
        });
    }

    /// What the IOMMUs would know if they did what each work says, and nothing else.
    #[derive(Default)]
    struct Told {
        /// The connected devices: their place, top table and connection.
        devices: BTreeMap<u16, (PhysAddr, u8)>,
        /// The connection that can send each message.
        messages: BTreeMap<usize, u8>,
    }

    impl Told {
        /// Does what a work says, and checks that every step makes sense.
        fn learn(&mut self, work: &IommuWork) {
            for (index, change) in work.messages.iter().enumerate() {
                if let Some((old, new)) = *change {
                    let before = match new {
                        Some(new) => self.messages.insert(index, new),
                        None => self.messages.remove(&index),
                    };
                    assert_eq!(before, old);
                }
            }
            for (place, entry) in work.entries.into_iter().flatten() {
                match entry {
                    DeviceEntry::Blocked => {
                        self.devices.remove(&place);
                    }
                    DeviceEntry::Connected { top, connection } => {
                        assert_eq!(work.places[usize::from(connection)], Some(place));
                        self.devices.insert(place, (top, connection));
                    }
                }
            }
            for connection in self.devices.values().map(|(_, connection)| connection) {
                assert!(work.domains >> connection & 1 == 1);
            }
        }
    }

    /// Whatever happens, the IOMMUs know the same as the core after each work, and the core
    /// the same as a list that only looks at the calls.
    #[test]
    #[cfg_attr(miri, ignore = "it only moves numbers around, and Miri is slow")]
    fn random_calls_tell_the_iommus_everything() {
        let mut ends = [0; 4];
        for seed in 1..=60 {
            with_spaces(|mut program| {
                let mut numbers = Numbers(0x9e37_79b9_7f4a_7c15 ^ seed);
                let mut told = Told::default();
                for _ in 0..80 {
                    let place = DISK + numbers.below(5);
                    let space = SPACE + numbers.below(2);
                    match numbers.below(8) {
                        0..=2 => {
                            ends[0] += u32::from(connect(&mut program, place, Some(space)).is_ok())
                        }
                        3 => {
                            connect(&mut program, place, None).unwrap();
                            ends[1] += 1;
                        }
                        4..=5 => {
                            let number = 128 + numbers.below(3);
                            ends[2] += u32::from(give(&mut program, number, place).is_ok());
                        }
                        6 => {
                            let slot = program.slot(space);
                            let _ = program.core.revoke(slot, &mut steps(100)).unwrap();
                            ends[3] += 1;
                        }
                        // Several changes can come in one round, but at most one of them
                        // may end something without a connection.
                        _ => {
                            let _ = connect(&mut program, place, Some(space));
                            let _ = give(&mut program, 129, place);
                            let slot = program.slot(space);
                            let _ = program.core.revoke(slot, &mut steps(1)).unwrap();
                            let _ = connect(&mut program, place + 1, Some(OTHER));
                        }
                    }
                    if let Some(work) = program.core.take_iommu_work() {
                        told.learn(&work);
                    }
                    program.check_rules();
                    let now = program.core.connected_devices();
                    let now = (0..)
                        .zip(now)
                        .filter_map(|(c, now)| now.map(|(p, t)| (p, (t, c))));
                    assert_eq!(told.devices, now.collect());
                    let owners = program.core.connections().owners.into_iter().enumerate();
                    let owners = owners.filter_map(|(index, owner)| Some((index, owner?)));
                    assert_eq!(told.messages, owners.collect());
                    for connection in told.messages.values() {
                        let mut all = told.devices.values();
                        assert!(all.any(|(_, other)| other == connection));
                    }
                }
            });
        }
        assert!(ends.iter().all(|count| *count > 100), "{ends:?}");
    }
}
