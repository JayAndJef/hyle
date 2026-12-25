//! RAM that devices can read and write.
//!
//! A device can go on writing after its driver has ended. So this keeps the chunks of each
//! driver until somebody has promised that the device is off. Until then, nobody else gets them.

use protocol::memory::MAX_DEVICE_PAGES_RANGES;
use protocol::programs::MAX_DEVICE_PROGRAMS;
use protocol::{Error, ProgramNumber};

use super::list::List;
use crate::machine::{Chunk, Place};

/// How many chunks each program can have, one for each range.
const CHUNKS: usize = MAX_DEVICE_PAGES_RANGES as usize;

/// A program with the permission.
#[derive(Clone, Copy, Debug)]
struct Driver {
    /// Its number, by which it is still known after its end.
    number: ProgramNumber,
    /// Where it is, or `None` if it has ended with everything that belongs to it.
    place: Option<Place>,
    /// The chunks that its device can use, also those of ranges that are gone.
    chunks: List<Chunk, CHUNKS>,
    /// How many Pages the program has asked for in all.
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
    /// The programs with the permission, until their devices are off.
    drivers: &'a mut [DriverNote],
}

impl<'a> Lent<'a> {
    /// Starts without any program. Returns `None` if there is not space for 16.
    pub(crate) fn new(drivers: &'a mut [DriverNote]) -> Option<Self> {
        if drivers.len() != MAX_DEVICE_PROGRAMS {
            return None;
        }
        drivers.fill(DriverNote::EMPTY);
        Some(Self { drivers })
    }

    /// Gives a program the permission. Twice is the same as once.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if there is no room for another one.
    pub(crate) fn allow(&mut self, place: Place, number: ProgramNumber) -> Result<(), Error> {
        if self.driver(place).is_some() {
            return Ok(());
        }
        let free = self.drivers.iter_mut().find(|note| note.0.is_none());
        free.ok_or(Error::LimitReached)?.0 = Some(Driver {
            number,
            place: Some(place),
            chunks: List::new(Chunk(0)),
            pages: 0,
        });
        Ok(())
    }

    /// Returns whether the device of this program can get another chunk.
    ///
    /// # Errors
    /// - [`Error::NotAllowed`] if the program has no permission.
    /// - [`Error::LimitReached`] if it has the most that one can have.
    pub(crate) fn check(&self, place: Place) -> Result<(), Error> {
        let driver = self.driver(place).ok_or(Error::NotAllowed)?;
        if driver.chunks.is_full() {
            Err(Error::LimitReached)
        } else {
            Ok(())
        }
    }

    /// Notes that the device of this program can use a chunk, for so many Pages. Returns `None`
    /// if [`check`](Self::check) forbids it.
    pub(crate) fn add(&mut self, place: Place, chunk: Chunk, pages: u64) -> Option<()> {
        let mut drivers = self.drivers.iter_mut().filter_map(|note| note.0.as_mut());
        let driver = drivers.find(|driver| driver.place == Some(place))?;
        driver
            .chunks
            .insert(driver.chunks.as_slice().len(), chunk)?;
        driver.pages = driver.pages.saturating_add(pages);
        Some(())
    }

    /// Notes that nothing is left of the program at a place. Its chunks stay.
    pub(crate) fn end(&mut self, place: Place) {
        for driver in self.drivers.iter_mut().filter_map(|note| note.0.as_mut()) {
            if driver.place == Some(place) {
                driver.place = None;
            }
        }
    }

    /// Returns whether the program with this number has or had the permission, and its device is
    /// not off yet.
    pub(crate) fn has(&self, number: u64) -> bool {
        let mut drivers = self.drivers.iter().filter_map(|note| note.0.as_ref());
        drivers.any(|driver| driver.number.get() == number)
    }

    /// Forgets a program whose device is off, and returns its chunks and how many Pages it had
    /// asked for.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if no such program had the permission, or if it was forgotten
    ///   before.
    /// - [`Error::NotAllowed`] if something is left of the program itself.
    pub(crate) fn forget(&mut self, number: u64) -> Result<(List<Chunk, CHUNKS>, u64), Error> {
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

    /// Returns the program at a place, if it has the permission.
    fn driver(&self, place: Place) -> Option<&Driver> {
        let mut drivers = self.drivers.iter().filter_map(|note| note.0.as_ref());
        drivers.find(|driver| driver.place == Some(place))
    }

    /// Returns each chunk that a device can use, with the place of the program if it still has
    /// one.
    #[cfg(feature = "fake")]
    pub(crate) fn chunks(&self) -> impl Iterator<Item = (Option<Place>, Chunk)> + '_ {
        let drivers = self.drivers.iter().filter_map(|note| note.0.as_ref());
        drivers.flat_map(|driver| {
            let chunks = driver.chunks.as_slice().iter();
            chunks.map(|chunk| (driver.place, *chunk))
        })
    }
}
