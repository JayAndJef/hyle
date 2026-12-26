//! What the program does before it offers its service, and with which code it ends.

use block_server::{Disk, Signals};
use runtime::root::RootCalls;

use crate::driver::Nvme;
use crate::hardware::Hardware;
use crate::settings::Settings;
use crate::trouble::Verdict;

/// What comes next. The log has the reason of a failure already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The disk has a partition for Hyle. The program offers its service.
    Serve,
    /// The program has done what it should.
    Done,
    /// The disk has not answered in time, or nobody could read its table.
    NoAnswer,
    /// The disk has nothing for Hyle, or this driver cannot use it. It is reset.
    Unusable,
    /// The computer does not give the server what it needs.
    CannotStart,
}

impl Outcome {
    /// Returns the code for the end of the program, as `docs/spec/disk.md` lists them. `None` if
    /// it does not end.
    #[must_use]
    pub const fn code(self) -> Option<u64> {
        match self {
            Self::Serve => None,
            Self::Done => Some(0),
            Self::NoAnswer => Some(1),
            Self::Unusable => Some(2),
            Self::CannotStart => Some(3),
        }
    }
}

/// Resets the disk, looks for the partition, or gets the disk ready, as the settings say. They are
/// the same that the driver has.
pub fn start<H: Hardware, S: Signals, C: RootCalls>(
    disk: &mut Disk<Nvme<H, C>, S, C>,
    settings: &Settings,
) -> Outcome {
    if settings.reset {
        // Whatever has kept it from the reset, the disk can still write.
        return after_reset(disk, Outcome::Done);
    }
    match disk.ready() {
        Ok(_) if settings.look => after_reset(disk, Outcome::Done),
        Ok(_) => Outcome::Serve,
        Err(trouble) => match trouble.verdict() {
            Verdict::Unusable => after_reset(disk, Outcome::Unusable),
            Verdict::CannotStart => Outcome::CannotStart,
            Verdict::Unknown => Outcome::NoAnswer,
        },
    }
}

/// Resets the disk, and returns this outcome if that works.
fn after_reset<H: Hardware, S: Signals, C: RootCalls>(
    disk: &mut Disk<Nvme<H, C>, S, C>,
    outcome: Outcome,
) -> Outcome {
    disk.reset().map_or(Outcome::NoAnswer, |()| outcome)
}
