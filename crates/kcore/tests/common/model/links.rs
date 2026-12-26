//! Which devices are connected with a DeviceSpace, and who may send which message. See
//! `docs/spec/device-spaces.md`, and rules 22, 30 and 31 in `docs/spec/invariants.md`.
//!
//! The kernel's list is a CapTable like others. So nothing here says that a connection ends
//! when somebody revokes its DeviceSpace: that follows.

use std::collections::BTreeMap;

use abi::Error;
use kcore::cap::Rights;

use super::{Kind, Model, SLOT};

/// How many devices can be connected.
const MOST: u64 = 64;

/// What the IOMMUs know, as far as the kernel has told them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Told {
    /// For each connected place: the top table, and the number of the connection.
    pub devices: BTreeMap<u16, (u64, u8)>,
    /// For each number for messages, from 128 on: the place that can send it.
    pub messages: BTreeMap<u64, u16>,
}

/// What the kernel knows about connected devices besides their capabilities.
#[derive(Clone, Debug, Default)]
pub(super) struct Links {
    /// The address of the kernel's table. `None` without an IOMMU.
    pub(super) table: Option<u64>,
    /// The places that nobody can connect.
    pub(super) refused: Vec<u16>,
    /// The number of the connection of each place.
    numbers: BTreeMap<u16, u64>,
    /// The place that each number for messages belongs to.
    owners: BTreeMap<u64, u16>,
    /// What the IOMMUs were told last.
    told: Told,
}

impl Model {
    /// Returns the kernel's table for devices, which no program can name.
    pub fn link_table(&self) -> Option<u64> {
        self.links.table
    }

    /// "Slot 1 of the list holds the capability for its table", and the others follow.
    fn link_slot(&self, number: u64) -> Option<u64> {
        Some(self.links.table? + (number + 2) * SLOT)
    }

    /// Returns the slot of the connection of a device, if it has one.
    pub fn link_of(&self, place: u16) -> Option<u64> {
        let slot = self.link_slot(*self.links.numbers.get(&place)?)?;
        self.cap(slot).map(|_| slot)
    }

    /// Returns the places of all connected devices.
    pub fn linked(&self) -> Vec<u16> {
        let places = self.links.numbers.keys().copied();
        places
            .filter(|place| self.link_of(*place).is_some())
            .collect()
    }

    /// "If the slot was emptied, the entry is removed before a program runs, and its
    /// numbers belong to nobody."
    fn end_links(&mut self) {
        let live = self.linked();
        for place in self.links.numbers.keys() {
            if !live.contains(place) {
                self.events
                    .push("a device loses its DeviceSpace".to_owned());
            }
        }
        self.links.numbers.retain(|place, _| live.contains(place));
        let before = self.links.owners.len();
        self.links.owners.retain(|_, place| live.contains(place));
        if self.links.owners.len() < before {
            self.happened("a device loses a number".to_owned());
        }
    }

    /// What the IOMMUs should know now.
    fn truth(&self) -> Told {
        let top = |place| self.cap(self.link_of(place).unwrap()).unwrap().address;
        let numbers = self.links.numbers.iter();
        Told {
            devices: numbers
                .map(|(place, number)| (*place, (top(*place), u8::try_from(*number).unwrap())))
                .collect(),
            messages: self.links.owners.clone(),
        }
    }

    /// The kernel tells the IOMMUs what has changed, if the flag says that something has.
    pub(super) fn tell_iommus(&mut self) {
        if std::mem::take(&mut self.flush_devices) {
            self.end_links();
            self.links.told = self.truth();
        }
    }

    /// Returns what the IOMMUs were told.
    pub fn told(&self) -> &Told {
        &self.links.told
    }

    /// Checks that `slot` holds Devices and includes this place.
    fn usable_place(&self, slot: u64, place: u64) -> Result<u16, Error> {
        let (first, count) = self.cap_of(slot, Kind::Devices)?.range.unwrap();
        if !(first..first + count).contains(&place) {
            return Err(Error::OutOfRange);
        }
        Ok(u16::try_from(place).unwrap())
    }

    /// connect_device(devices, place, space)
    pub(super) fn connect_device(
        &mut self,
        devices: u64,
        place: u64,
        space: Option<u64>,
    ) -> Result<(), Error> {
        let place = self.usable_place(devices, place)?;
        if !self.has_iommus {
            return Err(Error::NoIommu);
        }
        if self.links.refused.contains(&place) {
            return Err(Error::InvalidDevice);
        }
        if let Some(space) = space {
            self.cap_of(space, Kind::DeviceSpace)?;
        }
        self.end_links();
        let old = self.link_of(place);
        let what = match (old, space) {
            (None, Some(_)) => "makes a connection",
            (Some(_), Some(_)) => "replaces a DeviceSpace",
            (Some(_), None) => "ends a connection",
            (None, None) => "finds no connection",
        };
        if let Some(space) = space {
            let numbers = &mut self.links.numbers;
            let used: Vec<u64> = numbers.values().copied().collect();
            let free = (0..MOST).find(|number| !used.contains(number));
            if old.is_none() {
                numbers.insert(place, free.ok_or(Error::TooManyDevices)?);
            }
            let slot = self.link_slot(self.links.numbers[&place]).unwrap();
            self.delete(slot);
            // "The kernel keeps a copy of the capability, as a child of the one given."
            self.copy(space, slot, Rights::ALL, 0).unwrap();
        } else if let Some(slot) = old {
            self.delete(slot);
        }
        self.happened(format!("connect_device {what}"));
        self.announce_to_iommus();
        Ok(())
    }

    /// The part of message_of(interrupts, number, devices, place) after the checks of the
    /// first two. Returns whether an IOMMU limits the device.
    pub(super) fn give_number(
        &mut self,
        number: u64,
        devices: u64,
        place: u64,
    ) -> Result<bool, Error> {
        let place = self.usable_place(devices, place)?;
        if !self.has_iommus {
            return Ok(false);
        }
        self.end_links();
        self.link_of(place).ok_or(Error::NotConnected)?;
        let what = match self.links.owners.insert(number, place) {
            None => "gives a number",
            Some(old) if old == place => "gives a number again",
            Some(_) => "takes a number away",
        };
        self.happened(format!("message_of {what}"));
        if self.links.told.messages.get(&number) != Some(&place) {
            self.announce_to_iommus();
        }
        Ok(true)
    }

    /// Checks rule 30 about the list, and rules 22 and 31: the IOMMUs know the truth, or the
    /// flag is set.
    pub(super) fn check_links(&self) -> Result<(), String> {
        let broken = |rule: u8, what: &str| Err(format!("rule {rule} is broken: {what}"));
        let Some(table) = self.links.table else {
            let is_empty = self.links.numbers.is_empty() && self.links.owners.is_empty();
            return if is_empty {
                Ok(())
            } else {
                broken(30, "a list without an IOMMU")
            };
        };
        for index in 1..128 {
            let cap = self.cap(table + index * SLOT);
            let number = index.checked_sub(2);
            let has_place = self
                .links
                .numbers
                .values()
                .any(|other| Some(*other) == number);
            let is_right = match cap {
                Some(cap) if index == 1 => cap.kind == Kind::CapTable && cap.address == table,
                Some(cap) => cap.kind == Kind::DeviceSpace && has_place,
                // It may have been emptied a moment ago.
                None => index != 1 && (!has_place || self.flush_devices),
            };
            if !is_right {
                return broken(30, "a slot of the list");
            }
        }
        let names = self.caps().filter(|(_, cap)| cap.kind == Kind::CapTable);
        if names.filter(|(_, cap)| cap.address == table).count() != 1 {
            return broken(30, "somebody else names the list");
        }
        for place in self.links.owners.values() {
            if !self.links.numbers.contains_key(place) {
                return broken(30, "a number belongs to nobody in the list");
            }
        }
        if !self.flush_devices && self.links.told != self.truth() {
            return broken(22, "the IOMMUs do not know the truth");
        }
        Ok(())
    }

    /// Lets a device keep the numbers that `before` had given it.
    pub(super) fn restore_owners(&mut self, before: &Self) {
        self.links.owners.clone_from(&before.links.owners);
    }

    /// Lets the IOMMUs know only what they knew before.
    pub(super) fn restore_told(&mut self, before: &Self) {
        self.links.told = before.links.told.clone();
    }

    /// Takes all numbers away from a device.
    pub(super) fn drop_numbers_of(&mut self, place: u16) {
        self.links.owners.retain(|_, owner| *owner != place);
    }
}
