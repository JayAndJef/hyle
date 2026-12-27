//! What the driver writes to the log, and how much of it.
//!
//! A device can come and go without end. So only so many lines count within a minute.

use core::fmt;

use crate::hardware::Hardware;
use crate::path::Path;

/// How many lines may come within a minute.
const MOST: usize = 20;
/// A minute, in millionths of a second.
const MINUTE: u64 = 60_000_000;

/// The log of one driver.
#[derive(Debug)]
pub(crate) struct Log {
    /// The number of the driver.
    number: u8,
    /// When the last lines came. The oldest one is next to be replaced.
    times: [Option<u64>; MOST],
    /// Which one is the oldest.
    oldest: usize,
    /// When it has said that it leaves out lines.
    left_out: Option<u64>,
}

impl Log {
    /// Makes one for the driver with this number.
    pub(crate) const fn new(number: u8) -> Self {
        Self {
            number,
            times: [None; MOST],
            oldest: 0,
            left_out: None,
        }
    }

    /// Writes what keeps the driver from calling `looked`. The driver does that only once, so these
    /// lines always count.
    pub(crate) fn doubt(
        &self,
        hardware: &mut impl Hardware,
        path: Path,
        reason: impl fmt::Display,
    ) {
        hardware.log(format_args!(
            "WARN usb/{}: port {path}: keeps Hyle from choosing a stick, because {reason}",
            self.number
        ));
    }

    /// Writes a line about the device at a port, if there were not too many. Returns whether it did.
    pub(crate) fn device(
        &mut self,
        hardware: &mut impl Hardware,
        is_warning: bool,
        path: Path,
        text: fmt::Arguments<'_>,
    ) -> bool {
        let number = self.number;
        let warning = if is_warning { "WARN " } else { "" };
        let now = hardware.now();
        let is_free = |time: Option<u64>| time.is_none_or(|time| now >= time + MINUTE);
        if let Some(time) = self.times.get_mut(self.oldest)
            && is_free(*time)
        {
            *time = Some(now);
            self.oldest = (self.oldest + 1) % MOST;
            hardware.log(format_args!("{warning}usb/{number}: port {path}: {text}"));
            return true;
        }
        if is_free(self.left_out) {
            self.left_out = Some(now);
            hardware.log(format_args!(
                "WARN usb/{number}: too many lines within a minute, so it leaves out some"
            ));
        }
        false
    }

    /// Writes why the program ends. This line always counts.
    pub(crate) fn error(&self, hardware: &mut impl Hardware, reason: impl fmt::Display) {
        hardware.log(format_args!("ERROR usb/{}: {reason}", self.number));
    }
}
