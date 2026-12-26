//! What the library for FAT sees of a stick.

use core::cell::{Cell, RefCell};
use core::fmt;

use lamfat::{Date, DateTime, IoBase, IoError, Read, Seek, SeekFrom, TimeProvider, Write};

use crate::disk::Failed;
use crate::line::Line;
use crate::number::wide;
use crate::sectors::Volume;

/// The library must stop. [`Volume::failure`] says why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stopped;

impl From<Failed> for Stopped {
    fn from(_: Failed) -> Self {
        Self
    }
}

impl IoError for Stopped {
    fn is_interrupted(&self) -> bool {
        // The library would try again.
        false
    }

    fn new_unexpected_eof_error() -> Self {
        Self
    }

    fn new_write_zero_error() -> Self {
        Self
    }
}

/// A file system as one long row of bytes.
pub(crate) struct Storage<'v, L> {
    /// The file system. The library keeps this storage, so others need a way to it too.
    volume: &'v RefCell<Volume<L>>,
    /// Where the library reads or writes next.
    position: u64,
}

impl<'v, L> Storage<'v, L> {
    /// Begins at the first byte.
    pub(crate) const fn new(volume: &'v RefCell<Volume<L>>) -> Self {
        Self {
            volume,
            position: 0,
        }
    }

    /// Moves the position behind bytes that were read or written.
    fn advance(&mut self, bytes: usize) {
        self.position = self.position.saturating_add(wide(bytes));
    }
}

impl<L: Line> IoBase for Storage<'_, L> {
    type Error = Stopped;
}

impl<L: Line> Read for Storage<'_, L> {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Stopped> {
        let count = self.volume.borrow_mut().read(self.position, buffer)?;
        self.advance(count);
        Ok(count)
    }
}

impl<L: Line> Write for Storage<'_, L> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, Stopped> {
        self.volume.borrow_mut().write(self.position, bytes)?;
        self.advance(bytes.len());
        Ok(bytes.len())
    }

    /// Does nothing. The library calls this far more often than something has to be stored. The
    /// server calls [`Volume::store`] at the end of each job.
    fn flush(&mut self) -> Result<(), Stopped> {
        Ok(())
    }
}

impl<L: Line> Seek for Storage<'_, L> {
    fn seek(&mut self, position: SeekFrom) -> Result<u64, Stopped> {
        let position = match position {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(offset) => self.volume.borrow().size().checked_add_signed(offset),
        };
        self.position = position.ok_or(Stopped)?;
        Ok(self.position)
    }
}

/// Tells the library the time. The server sets it before each job, so the library never has to
/// ask anybody.
#[derive(Clone, Copy)]
pub(crate) struct Now<'v>(pub(crate) &'v Cell<DateTime>);

impl fmt::Debug for Now<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Now({:?})", self.0.get())
    }
}

impl TimeProvider for Now<'_> {
    fn get_current_date(&self) -> Date {
        self.0.get().date
    }

    fn get_current_date_time(&self) -> DateTime {
        self.0.get()
    }
}
