//! What the work with a stick needs from the server around it.

use alloc::vec::Vec;
use core::fmt;

use protocol::Error;
use stick_common::{Device, Line, Lost};

use crate::jobs::{Finding, Job};

/// How long the driver may take for one order, in thousandths of a second. Sticks can be busy for
/// that long while they tidy up.
pub const ORDER_LIMIT: u32 = 30_000;

/// A job, and the memory for its bytes.
#[derive(Debug)]
pub struct Work {
    /// What to do.
    pub job: Job,
    /// The bytes to write. After the job, those that go to byte 8,192 of the buffer.
    pub data: Vec<u8>,
}

/// What becomes of a device that is not used any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// It stays in use. Only the stick in it is gone, because somebody has changed the card.
    Keep,
    /// The driver shall ignore it until somebody pulls it out. If it is gone already, or its driver
    /// does not answer, nothing has to be done.
    Forget,
}

/// The server around the work: it has the clients, the time and the log.
pub trait Host: Line {
    /// Waits for a device. The time for the first look at it begins with that.
    ///
    /// # Errors
    /// [`Lost::Stopped`].
    fn next_device(&mut self) -> Result<Device, Lost>;

    /// Says that there is a stick from now on. It gets a new number.
    fn open_stick(&mut self, is_writable: bool);

    /// Says that the stick can only be read from now on.
    fn protect_stick(&mut self);

    /// Says that there is no stick any more, and what becomes of the device. A job that nobody has
    /// taken yet fails.
    fn close_stick(&mut self, release: Release);

    /// Waits for a job, whose time begins with that. `None` if none has come within so many
    /// thousandths of a second, or if there is no clock that could measure them. The time for
    /// tidying up begins then.
    ///
    /// # Errors
    /// [`Lost::Gone`] and [`Lost::Stopped`].
    fn next_job(&mut self, milliseconds: Option<u32>) -> Result<Option<Work>, Lost>;

    /// Passes on how a job has ended. `data` is the memory from [`Work::data`].
    fn finish_job(&mut self, result: Result<Finding, Error>, data: Vec<u8>);

    /// Returns the seconds since 1970, if there is a clock, and how many minutes local time is
    /// ahead.
    fn date(&mut self) -> (Option<u64>, i16);

    /// Writes a line to the log.
    fn log(&mut self, line: fmt::Arguments<'_>);
}

/// Passes everything on.
impl<H: Host> Host for &mut H {
    fn next_device(&mut self) -> Result<Device, Lost> {
        H::next_device(self)
    }

    fn open_stick(&mut self, is_writable: bool) {
        H::open_stick(self, is_writable);
    }

    fn protect_stick(&mut self) {
        H::protect_stick(self);
    }

    fn close_stick(&mut self, release: Release) {
        H::close_stick(self, release);
    }

    fn next_job(&mut self, milliseconds: Option<u32>) -> Result<Option<Work>, Lost> {
        H::next_job(self, milliseconds)
    }

    fn finish_job(&mut self, result: Result<Finding, Error>, data: Vec<u8>) {
        H::finish_job(self, result, data);
    }

    fn date(&mut self) -> (Option<u64>, i16) {
        H::date(self)
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        H::log(self, line);
    }
}
