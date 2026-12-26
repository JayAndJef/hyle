//! RAM that devices can read and write.
//!
//! **If nothing limits a device,** it can go on writing after its driver has ended. So this keeps
//! the chunks of each driver until somebody has promised that the device is off. Until then,
//! nobody else gets them.
//!
//! **With an IOMMU,** the kernel takes a Page from the device as soon as it takes it from the
//! driver. So its chunk is free at once.

use protocol::memory::{MAX_DEVICE_PAGES_RANGES, PAGE_SIZE};
use protocol::pci;
use protocol::programs::MAX_DEVICE_PROGRAMS;
use protocol::{Error, ProgramNumber};

use crate::frames::FRAMES_PER_CHUNK;
use crate::machine::{Chunk, DeviceCopy, Frame, Place};

/// How many chunks each program can have, one for each range.
const CHUNKS: usize = MAX_DEVICE_PAGES_RANGES as usize;

/// The chunks of a program. The index is the number of the range.
pub(crate) type Chunks = [Option<Chunk>; CHUNKS];

/// The address of the first range for a limited device. All ranges lie behind it, below 1 MiB
/// more, so one PageTable of each level is enough.
pub(crate) const DEVICE_START: u64 = 0x1000_0000;

/// How many PageTables that takes.
pub(crate) const DEVICE_TABLES: usize = 3;

/// What the kernel has for a limited device.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// The block with the DeviceSpace.
    pub(crate) space: Frame,
    /// Those with its PageTables, from the highest level to the lowest.
    pub(crate) tables: [Frame; DEVICE_TABLES],
    /// The table with the second capabilities for the Pages.
    pub(crate) copies: Chunk,
}

/// Where a Page is for a limited device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DevicePlace {
    /// Its address there.
    pub(crate) address: u64,
    /// The slot for the capability.
    pub(crate) copy: DeviceCopy,
}

impl Limits {
    /// Returns where a Page of a range is, or `None` if there are not so many.
    pub(crate) fn place(&self, range: usize, page: u32) -> Option<DevicePlace> {
        let first = u32::try_from(range).ok()?.checked_mul(FRAMES_PER_CHUNK)?;
        let index = first.checked_add(page)?;
        let offset = u64::from(index).checked_mul(PAGE_SIZE)?;
        Some(DevicePlace {
            address: DEVICE_START.checked_add(offset)?,
            copy: DeviceCopy {
                table: self.copies,
                index: u8::try_from(index).ok()?,
            },
        })
    }
}

/// What was there for the device of a program that ends.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Released {
    /// Where the device is.
    pub(crate) device: pci::Place,
    /// What limits it.
    pub(crate) limits: Option<Limits>,
}

/// A program with a device.
#[derive(Clone, Copy, Debug)]
struct Driver {
    /// Its number, by which it is still known after its end.
    number: ProgramNumber,
    /// Where it is, or `None` if it has ended with everything that belongs to it.
    place: Option<Place>,
    /// Where its device is.
    device: pci::Place,
    /// Whether the device still counts towards the limit of the program.
    counts: bool,
    /// Whether the kernel limits the device, or did until the program ended.
    is_limited: bool,
    /// How it does that, as long as the device counts.
    limits: Option<Limits>,
    /// The chunks that its device can use. If it is not limited, those of ranges that are gone
    /// are among them.
    chunks: Chunks,
    /// How many Pages others can get only after `device_is_off`.
    pages: u64,
}

/// Space for what the memory server knows about one program with a device.
#[derive(Clone, Copy, Debug)]
pub struct DriverNote(Option<Driver>);

impl DriverNote {
    /// A value to fill new space with: no program.
    pub const EMPTY: Self = Self(None);
}

/// Everything that devices can use.
#[derive(Debug)]
pub(crate) struct Lent<'a> {
    /// The programs with a device, until their devices are off.
    drivers: &'a mut [DriverNote],
}

impl<'a> Lent<'a> {
    /// Starts without any program. Returns `None` if there is not space for
    /// [`MAX_DEVICE_PROGRAMS`].
    pub(crate) fn new(drivers: &'a mut [DriverNote]) -> Option<Self> {
        if drivers.len() != MAX_DEVICE_PROGRAMS {
            return None;
        }
        drivers.fill(DriverNote::EMPTY);
        Some(Self { drivers })
    }

    /// Returns whether a program can become the driver of a device. `is_ending` says of the number
    /// of a program whether something is left of it, although its memory may be gone.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if it has one already, or if another program has this one that
    ///   has not ended completely.
    /// - [`Error::LimitReached`] if there is no room for another program.
    pub(crate) fn check_new(
        &self,
        place: Place,
        device: pci::Place,
        is_ending: impl Fn(u64) -> bool,
    ) -> Result<(), Error> {
        let mut drivers = self.drivers.iter().filter_map(|note| note.0.as_ref());
        let is_in_use = drivers.any(|driver| {
            let is_there = driver.place.is_some() || is_ending(driver.number.get());
            driver.place == Some(place) || (driver.device == device && is_there)
        });
        if is_in_use {
            return Err(Error::AlreadyExists);
        }
        if self.drivers.iter().all(|note| note.0.is_some()) {
            return Err(Error::LimitReached);
        }
        Ok(())
    }

    /// Makes a program the driver of a device. Returns `None` if there is no room.
    pub(crate) fn add_driver(
        &mut self,
        place: Place,
        number: ProgramNumber,
        device: pci::Place,
        limits: Option<Limits>,
    ) -> Option<()> {
        let free = self.drivers.iter_mut().find(|note| note.0.is_none());
        free?.0 = Some(Driver {
            number,
            place: Some(place),
            device,
            counts: true,
            is_limited: limits.is_some(),
            limits,
            chunks: [None; CHUNKS],
            pages: 0,
        });
        Some(())
    }

    /// Returns the device of a program, if it has one.
    pub(crate) fn device(&self, place: Place) -> Option<pci::Place> {
        Some(self.driver(place)?.device)
    }

    /// Returns what limits the device of a program, if something does.
    pub(crate) fn limits(&self, place: Place) -> Option<Limits> {
        self.driver(place)?.limits
    }

    /// Notes that the device of a program that ends does not count any more, and that nothing is
    /// left of its limits. Returns what there was, or `None` if this was called before.
    pub(crate) fn release(&mut self, place: Place) -> Option<Released> {
        let driver = self.driver_mut(place)?;
        let counted = core::mem::replace(&mut driver.counts, false);
        let released = Released {
            device: driver.device,
            limits: driver.limits.take(),
        };
        counted.then_some(released)
    }

    /// Returns whether the device of a program counts towards its limit.
    #[cfg(feature = "fake")]
    pub(crate) fn counts(&self, place: Place) -> bool {
        self.driver(place).is_some_and(|driver| driver.counts)
    }

    /// Returns whether the device of this program can get another chunk.
    ///
    /// # Errors
    /// - [`Error::NotAllowed`] if the program has no device.
    /// - [`Error::LimitReached`] if it has the most that one can have.
    pub(crate) fn check(&self, place: Place) -> Result<(), Error> {
        let driver = self.driver(place).ok_or(Error::NotAllowed)?;
        if driver.chunks.contains(&None) {
            Ok(())
        } else {
            Err(Error::LimitReached)
        }
    }

    /// Notes that the device of this program can use a chunk, for so many Pages. Returns the
    /// number of the range, which is the lowest free one, or `None` if [`check`](Self::check)
    /// forbids it.
    pub(crate) fn add(&mut self, place: Place, chunk: Chunk, pages: u64) -> Option<usize> {
        let driver = self.driver_mut(place)?;
        let number = driver.chunks.iter().position(Option::is_none)?;
        *driver.chunks.get_mut(number)? = Some(chunk);
        if !driver.is_limited {
            driver.pages = driver.pages.saturating_add(pages);
        }
        Some(number)
    }

    /// Takes back a chunk whose range is gone. Returns whether it is free now. It is not if the
    /// device can still write to it.
    pub(crate) fn remove(&mut self, place: Place, chunk: Chunk) -> bool {
        let Some(driver) = self.driver_mut(place).filter(|driver| driver.is_limited) else {
            return false;
        };
        let mut chunks = driver.chunks.iter_mut();
        let found = chunks.find(|one| **one == Some(chunk));
        found.is_some_and(|one| one.take().is_some())
    }

    /// Notes that nothing is left of the program at a place. Its chunks stay.
    pub(crate) fn end(&mut self, place: Place) {
        if let Some(driver) = self.driver_mut(place) {
            driver.place = None;
        }
    }

    /// Returns whether the program with this number has or had a device that is not off
    /// yet.
    pub(crate) fn has(&self, number: u64) -> bool {
        let mut drivers = self.drivers.iter().filter_map(|note| note.0.as_ref());
        drivers.any(|driver| driver.number.get() == number)
    }

    /// Forgets a program whose device is off. Returns the chunks that are free now, and how many
    /// Pages the program had asked for in them. If the device was limited, there are none.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if no such program had a device, or if it was forgotten before.
    /// - [`Error::NotAllowed`] if something is left of the program itself.
    pub(crate) fn forget(&mut self, number: u64) -> Result<(Chunks, u64), Error> {
        let mut notes = self.drivers.iter_mut();
        let has_number = |driver: Driver| driver.number.get() == number;
        let note = notes.find(|note| note.0.is_some_and(has_number));
        let note = note.ok_or(Error::NotFound)?;
        let driver = note.0.ok_or(Error::NotFound)?;
        if driver.place.is_some() {
            return Err(Error::NotAllowed);
        }
        note.0 = None;
        Ok((driver.chunks, driver.pages))
    }

    /// Returns the program at a place, if it has a device.
    fn driver(&self, place: Place) -> Option<&Driver> {
        let mut drivers = self.drivers.iter().filter_map(|note| note.0.as_ref());
        drivers.find(|driver| driver.place == Some(place))
    }

    /// The same as [`driver`](Self::driver), to change it.
    fn driver_mut(&mut self, place: Place) -> Option<&mut Driver> {
        let mut drivers = self.drivers.iter_mut().filter_map(|note| note.0.as_mut());
        drivers.find(|driver| driver.place == Some(place))
    }

    /// Returns each chunk that a device can use, with the place of the program if it still has
    /// one.
    #[cfg(feature = "fake")]
    pub(crate) fn chunks(&self) -> impl Iterator<Item = (Option<Place>, Chunk)> + '_ {
        let drivers = self.drivers.iter().filter_map(|note| note.0.as_ref());
        drivers.flat_map(|driver| {
            let chunks = driver.chunks.iter().flatten();
            chunks.map(|chunk| (driver.place, *chunk))
        })
    }

    /// Returns each limited device with what limits it, and the chunks of its driver.
    #[cfg(feature = "fake")]
    pub(crate) fn limited(&self) -> impl Iterator<Item = (pci::Place, Limits, &Chunks)> + '_ {
        let drivers = self.drivers.iter().filter_map(|note| note.0.as_ref());
        drivers.filter_map(|driver| Some((driver.device, driver.limits?, &driver.chunks)))
    }
}
