//! The life of a stick, from the first command to the last one.
//!
//! Everything here is written as if there were nobody else: it waits for the device, and calls the
//! library, which waits too. Meanwhile, [`Host`] and [`Line`](crate::line::Line) answer the clients.

use core::cell::{Cell, RefCell};
use core::fmt;

use lamfat::{DateTime, FsOptions};
use protocol::Error;
use protocol::files::DISK_FAILED;

use crate::boot::Shape;
use crate::borders::{Borders, NotFound};
use crate::disk::{Disk, Failed};
use crate::host::{Device, Host, Release, Work};
use crate::jobs::Files;
use crate::line::Lost;
use crate::names::{Fat, FatError};
use crate::sectors::Volume;
use crate::storage::{Now, Storage};
use crate::time::to_date;
use crate::trouble::Trouble;

/// How long after the last change the file system is marked as clean, in thousandths of a second.
const CLEAN_AFTER: u32 = 1_000;

/// How often a card may change without one job that works. After that, the device is given up.
const MOST_CHANGES: u32 = 10;

/// Why the work with a stick has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// The device is not there any more.
    Lost(Lost),
    /// The device or what is on it cannot be used.
    Broken(Trouble),
    /// Somebody has changed the card.
    Changed,
}

impl End {
    /// Returns whether a failure ends everything. `None` if it only concerns one job.
    const fn of(failed: Failed) -> Option<Self> {
        match failed {
            Failed::Lost(lost) => Some(Self::Lost(lost)),
            Failed::Broken(trouble) => Some(Self::Broken(trouble)),
            Failed::Changed | Failed::NoCard => Some(Self::Changed),
            Failed::Protected | Failed::NotReady | Failed::Unknown | Failed::Command => None,
        }
    }

    /// The same for a failure before the file system can be used. Then nothing goes on.
    const fn at_start(failed: Failed) -> Self {
        match Self::of(failed) {
            Some(end) => end,
            None if matches!(failed, Failed::NotReady) => Self::Broken(Trouble::NotReady),
            None => Self::Broken(Trouble::Unreadable),
        }
    }
}

/// What the work with a stick has reached.
#[derive(Clone, Copy, Debug, Default)]
struct Progress {
    /// Whether `files` has heard of it.
    is_open: bool,
    /// Whether a job has worked.
    has_served: bool,
}

/// Uses one device after the other. Returns only if the server cannot receive anything any more.
pub fn work(host: &mut impl Host) -> abi::Error {
    loop {
        let device = match host.next_device() {
            Ok(device) => device,
            Err(Lost::Stopped(error)) => return error,
            Err(_) => continue,
        };
        let mut changes = 0_u32;
        loop {
            let mut progress = Progress::default();
            let end = use_device(host, device, &mut progress);
            if let End::Lost(Lost::Stopped(error)) = end {
                return error;
            }
            changes = if progress.has_served {
                0
            } else {
                changes.saturating_add(1)
            };
            let end = match end {
                End::Changed if changes > MOST_CHANGES => End::Broken(Trouble::Changes),
                end => end,
            };
            report(host, device, end, progress.is_open);
            if end == End::Changed {
                host.close_stick(Release::Keep);
            } else {
                host.close_stick(Release::Forget);
                break;
            }
        }
    }
}

/// Writes to the log why the work has ended.
fn report(host: &mut impl Host, device: Device, end: End, is_open: bool) {
    let trouble = match end {
        End::Lost(Lost::Silent) => Trouble::Driver,
        End::Lost(Lost::Late) => Trouble::Late,
        End::Broken(trouble) => trouble,
        End::Lost(Lost::Gone | Lost::Stopped(_)) | End::Changed => {
            if is_open {
                host.log(format_args!("stick: /usb is gone"));
            }
            return;
        }
    };
    if is_open {
        host.log(format_args!("WARN stick: given up: {trouble}"));
    } else {
        host.log(format_args!(
            "WARN stick: Hyle cannot use the stick {device}: {trouble}"
        ));
    }
}

/// Uses a device until that ends.
fn use_device<H: Host>(host: &mut H, device: Device, progress: &mut Progress) -> End {
    let (Ok(end) | Err(end)) = try_device(host, device, progress);
    end
}

/// Does the work of [`use_device`]. Success and failure mean the same.
fn try_device<H: Host>(host: &mut H, device: Device, progress: &mut Progress) -> Result<End, End> {
    let mut disk = Disk::begin(&mut *host).map_err(End::at_start)?;
    let (borders, shape) = Borders::find(&mut disk).map_err(|error| match error {
        NotFound::Failed(failed) => End::at_start(failed),
        NotFound::Trouble(trouble) => End::Broken(trouble),
    })?;
    let volume = RefCell::new(Volume::new(disk, borders, shape.kind.mark()).map_err(End::Broken)?);
    let date = Cell::new(to_date(None, 0));
    let stick = Stick {
        volume: &volume,
        date: &date,
        device,
        shape,
    };
    loop {
        stick.mount(progress)?;
    }
}

/// A stick with a file system.
struct Stick<'v, H> {
    /// The bytes of the file system.
    volume: &'v RefCell<Volume<H>>,
    /// The time for everything that changes.
    date: &'v Cell<DateTime>,
    /// What the stick says it is.
    device: Device,
    /// What the file system is like.
    shape: Shape,
}

/// Why the jobs have ended.
enum Pause {
    /// Nothing has changed for a while.
    Quiet,
    /// The library may have wrong numbers in RAM, because a write has failed. It must not write any
    /// more, and has to begin anew.
    Doubt,
    /// The stick cannot be used any more.
    End(End),
}

impl<H: Host> Stick<'_, H> {
    /// Gives the file system to the library, and carries out jobs until nothing has changed for a
    /// while. Then the file system gets marked as clean. Before that, the library has to write the
    /// number of free clusters, which it does only when it is finished with the file system. So the
    /// caller begins anew after success.
    fn mount(&self, progress: &mut Progress) -> Result<(), End> {
        let begun = self.volume.borrow_mut().begin();
        begun.map_err(End::at_start)?;
        let options = FsOptions::new().strict(false).time_provider(Now(self.date));
        let fat = Fat::new(Storage::new(self.volume), options);
        let fat = fat.map_err(|error| self.end_of(&error))?;
        if !progress.is_open {
            let flags = fat.read_status_flags();
            let flags = flags.map_err(|error| self.end_of(&error))?;
            progress.is_open = true;
            self.announce(flags.dirty() || flags.io_error());
        }

        let pause = self.carry_out_jobs(&fat, progress);
        match pause {
            Pause::Quiet => {
                // If this fails, the library tries it once more. So the failure stays until then.
                let _ = fat.unmount();
                let mut volume = self.volume.borrow_mut();
                // The same goes here: the volume keeps the failure.
                let _ = volume.mark_as_clean();
                let end = volume.failure().and_then(End::of);
                if volume.failure() == Some(Failed::Protected) {
                    volume.line().protect_stick();
                }
                volume.forget_failure();
                end.map_or(Ok(()), Err)
            }
            // While the library lets go, the failure keeps it from writing.
            Pause::Doubt => {
                drop(fat);
                self.volume.borrow_mut().forget_failure();
                Ok(())
            }
            Pause::End(end) => Err(end),
        }
    }

    /// Returns why the library could not read the file system.
    fn end_of(&self, _: &FatError) -> End {
        // Without a failure of the stick, it is what is on it.
        let failure = self.volume.borrow().failure();
        failure.map_or(End::Broken(Trouble::Damaged), End::at_start)
    }

    /// Lets `files` use the stick, and writes that to the log.
    fn announce(&self, was_used: bool) {
        let mut volume = self.volume.borrow_mut();
        let is_writable = volume.is_writable();
        let host = volume.line();
        let (kind, size) = (self.shape.kind.name(), Thousands(self.shape.bytes >> 20));
        let device = self.device;
        let limit = if is_writable {
            ""
        } else {
            ", only for reading"
        };
        host.log(format_args!(
            "stick: /usb is a stick with {kind}, {size} MiB, {device}{limit}"
        ));
        if was_used {
            host.log(format_args!(
                "WARN stick: it was not left cleanly. Check it on another computer"
            ));
        }
        host.open_stick(is_writable);
    }

    /// Carries out one job after the other.
    fn carry_out_jobs(&self, fat: &Fat<'_, H>, progress: &mut Progress) -> Pause {
        let mut files = Files::new(fat);
        let mut has_changed = false;
        loop {
            let wait = has_changed.then_some(CLEAN_AFTER);
            let next = self.volume.borrow_mut().line().next_job(wait);
            let Work { job, mut data } = match next {
                Ok(Some(work)) => work,
                Ok(None) => return Pause::Quiet,
                Err(lost) => {
                    self.volume.borrow_mut().fail(Failed::Lost(lost));
                    return Pause::End(End::Lost(lost));
                }
            };
            let (seconds, zone) = self.volume.borrow_mut().line().date();
            let now = to_date(seconds, zone);
            self.date.set(now);
            let is_writable = self.volume.borrow().is_writable();
            let mut result = files.carry_out(&job, &mut data, now, zone, is_writable);

            let mut volume = self.volume.borrow_mut();
            // Also after an error. A part can have changed, such as when there is no more room.
            if volume.has_written() {
                // The volume keeps a failure.
                let _ = volume.store();
            }
            let has_written = volume.has_written();
            has_changed |= has_written;
            let failure = volume.failure();
            if let Some(failed) = failure {
                let is_protected = failed == Failed::Protected;
                result = Err(if is_protected {
                    Error::NotAllowed
                } else {
                    DISK_FAILED
                });
                if is_protected {
                    volume.line().protect_stick();
                }
            }
            progress.has_served |= result.is_ok();
            volume.line().finish_job(result, data);
            if let Some(end) = failure.and_then(End::of) {
                return Pause::End(end);
            }
            if failure.is_some() && has_written {
                return Pause::Doubt;
            }
            volume.forget_failure();
        }
    }
}

/// A number with a `,` after each three digits, as in "14,900".
struct Thousands(u64);

impl fmt::Display for Thousands {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut unit = 1_u64;
        while self.0.checked_div(unit).is_some_and(|rest| rest >= 1_000) {
            unit = unit.saturating_mul(1_000);
        }
        let mut is_first = true;
        while unit > 0 {
            let part = self.0.checked_div(unit).and_then(|n| n.checked_rem(1_000));
            let part = part.unwrap_or(0);
            if is_first {
                write!(formatter, "{part}")?;
            } else {
                write!(formatter, ",{part:03}")?;
            }
            is_first = false;
            unit = unit.checked_div(1_000).unwrap_or(0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn large_numbers_are_easy_to_read() {
        for (number, text) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1,000"),
            (14_900, "14,900"),
            (2_097_151, "2,097,151"),
        ] {
            assert_eq!(Thousands(number).to_string(), text);
        }
    }
}
