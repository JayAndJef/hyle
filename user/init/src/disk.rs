//! Finding the disk and starting its driver, also after a crash. `docs/spec/init.md` says how.
//!
//! **RAM that a device has used is dangerous.** The device can still write into it when its
//! driver has ended. So the root program keeps it, until `init` has seen that a reset has worked
//! and says that the device is off. With an IOMMU, the root program takes this RAM from the
//! device. Then the reset is only for the next driver, which must not get old answers. `init`
//! still says it, also after a failed reset, so that the root program can forget the driver.

use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use protocol::memory::{DeviceAddress, DeviceRange, PAGE_SIZE};
use protocol::pci::{AREAS, Answer, Device, Place, Request};
use protocol::programs::Ending;
use protocol::{Failure, ProgramNumber};
use runtime::root::RootCalls;

use crate::plan::Program;
use crate::{DISK_PATIENCE, Init, Problem, System};

/// The maker of all virtio devices.
const MAKER: u16 = 0x1af4;

/// The models that are disks. The second one can also speak the older form of virtio.
const MODELS: [u16; 2] = [0x1042, 0x1001];

/// The disk of the computer.
#[derive(Debug)]
struct Found {
    /// Where it is.
    place: Place,
    /// The memory with its registers.
    areas: Vec<DeviceRange>,
}

/// What `init` knows about the disk.
#[derive(Debug, Default)]
pub(crate) struct Disk {
    /// The device, as soon as `pci` has named it.
    found: Option<Found>,
    /// All drivers whose RAM the root program still keeps, with the present one.
    drivers: Vec<ProgramNumber>,
    /// Whether the device can reach only the RAM of its driver, as soon as it had one.
    pub(crate) is_limited: Option<bool>,
}

impl<S: System, C: RootCalls> Init<'_, S, C> {
    /// Starts the driver of the disk. If there was one before, the disk is reset first. Without
    /// a disk, it only notes that.
    pub(crate) fn start_disk(&mut self) -> Result<(), Problem> {
        let place = match &self.disk.found {
            Some(found) => found.place,
            None => {
                let Some(found) = self.find_disk()? else {
                    self.note("there is no virtio disk, so files are in RAM and will be lost");
                    self.give_up(Program::Disk);
                    return Ok(());
                };
                self.disk.found.insert(found).place
            }
        };
        if !self.disk.drivers.is_empty() {
            self.reset_disk(place)?;
        }
        self.start(Program::Disk)?;
        // `files` connects at once, or never.
        self.wait_for(Program::Disk, DISK_PATIENCE);
        Ok(())
    }

    /// Asks `pci` for the first virtio disk.
    fn find_disk(&self) -> Result<Option<Found>, Failure> {
        let mut from = Place(0);
        while let Some(device) = self.next_device(from)? {
            if device.maker == MAKER && MODELS.contains(&device.model) {
                let place = device.place;
                let areas = self.areas(place)?;
                return Ok(Some(Found { place, areas }));
            }
            let Some(next) = device.place.0.checked_add(1) else {
                break;
            };
            from = Place(next);
        }
        Ok(None)
    }

    /// Returns the first device from this place on.
    fn next_device(&self, from: Place) -> Result<Option<Device>, Failure> {
        match self.ask_pci(&Request::NextDevice { from })? {
            Answer::NextDevice(device) => Ok(device),
            _ => Err(Failure::Malformed),
        }
    }

    /// Returns the Pages with the registers of a device, in the order of their addresses. No two
    /// ranges have a Page in common.
    fn areas(&self, place: Place) -> Result<Vec<DeviceRange>, Failure> {
        let mut parts = Vec::new();
        for number in 0..AREAS {
            let Answer::Area { address, size } = self.ask_pci(&Request::Area { place, number })?
            else {
                return Err(Failure::Malformed);
            };
            if size > 0 {
                let end = address.checked_add(size).ok_or(Failure::Malformed)?;
                parts.push((address / PAGE_SIZE, end.div_ceil(PAGE_SIZE)));
            }
        }
        parts.sort_unstable();
        // Small areas can lie in one Page. The root program permits each Page only once.
        let mut joined: Vec<(u64, u64)> = Vec::new();
        for (first, end) in parts {
            match joined.last_mut() {
                Some((_, last)) if first < *last => *last = end.max(*last),
                _ => joined.push((first, end)),
            }
        }
        let range = |(first, end): (u64, u64)| {
            let address = DeviceAddress::new(first.checked_mul(PAGE_SIZE)?)?;
            DeviceRange::new(address, end.saturating_sub(first))
        };
        let ranges: Option<Vec<_>> = joined.into_iter().map(range).collect();
        ranges.ok_or(Failure::Malformed)
    }

    /// Resets the disk, so that the RAM of all its former drivers is free again. If the disk is
    /// limited, it has been free since their end. Then the root program only forgets them,
    /// whether or not the reset has worked. It knows at most 16 drivers at once.
    fn reset_disk(&mut self, place: Place) -> Result<(), Problem> {
        self.take_back_disk(place)?;
        let number = self.launch(Program::Disk, &[String::from("reset=yes")])?;
        // `wait` alone would do. But in a test, programs run only here.
        self.settle_for(Program::Disk);
        let ending = self.root.wait(number)?;
        // Only now, because until here everything can be tried again.
        let drivers = mem::take(&mut self.disk.drivers);
        let is_reset = ending == (Ending::Exited { code: 0 });
        let is_limited = self.disk.is_limited == Some(true);
        if is_reset || is_limited {
            for driver in drivers {
                // It fails only if the driver never had the device.
                let _ = self.root.device_is_off(driver);
            }
        }
        if !is_reset {
            self.note(if is_limited {
                "ERROR the disk cannot be reset"
            } else {
                "ERROR the disk cannot be reset, so the RAM of its last driver stays unused"
            });
        }
        self.take_back_disk(place)?;
        Ok(())
    }

    /// Has the disk switched off.
    fn take_back_disk(&self, place: Place) -> Result<(), Failure> {
        self.ask_pci(&Request::TakeBack { place }).map(drop)
    }

    /// Gives the disk to a new driver.
    pub(crate) fn hand_over_disk(&mut self, driver: ProgramNumber) -> Result<(), Failure> {
        let found = self.disk.found.as_ref().ok_or(Failure::Malformed)?;
        let place = found.place;
        for area in &found.areas {
            self.root.give_memory(driver, *area)?;
        }
        let is_limited = self.root.give_device(driver, place)?;
        self.disk.drivers.push(driver);
        // Once is enough, because this never changes.
        if self.disk.is_limited.replace(is_limited).is_none() && !is_limited {
            self.note("WARN the disk can write to all RAM, so trust its driver like the kernel");
        }
        let request = Request::HandOver {
            place,
            program: driver,
        };
        self.ask_pci(&request).map(drop)
    }

    /// Sends a request to `pci`.
    fn ask_pci(&self, request: &Request) -> Result<Answer, Failure> {
        self.link(Program::Pci)?.ask(request)
    }
}
