//! What can go wrong with the disk.

use core::fmt;

use block_server::Trouble as Common;
use partitions::Reason;
use protocol::Failure;

/// The disk has not returned a sector of the table. The log gets the reason itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// Why something with the disk has failed. A client only hears `DiskFailed`, and the log the
/// rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// `pci` does not let the server read the settings of the device.
    NoSettings,
    /// The device is no NVMe disk.
    WrongDevice,
    /// The firmware has given the registers no address.
    NoRegisters,
    /// The registers lie where this program may not use them.
    Outside,
    /// `pci` does not switch the device on.
    NotSwitchedOn(Failure),
    /// The root program gives the server no RAM for the device.
    NoMemory(Failure),
    /// All bits of a register are ones: the device is not there any more, or sleeps.
    Gone,
    /// The device has no interrupts that are messages (MSI-X).
    NoMessages,
    /// It does not know the commands for blocks.
    NoCommandSet,
    /// It needs memory in pieces larger than 4,096 bytes.
    LargePages,
    /// Its queues are too short for a single command.
    NoQueue,
    /// It is a controller without blocks.
    NoDisk,
    /// The entries of its queues have other sizes than 64 and 16 bytes.
    OtherEntries,
    /// It has no active namespace.
    NoNamespace,
    /// Its sectors have neither 512 nor 4,096 bytes, or carry additional bytes.
    WrongFormat,
    /// The settings name neither a partition nor a disk.
    NothingNamed,
    /// A setting that should name a partition or a disk is no number of this kind.
    WrongNumber,
    /// Hyle may use no partition of the disk.
    NoPartition(Reason<Unreadable>),
    /// The partition, or the disk under it, is not the same any more since a reset. The disk is
    /// given up.
    Changed,
    /// The disk has reported an error for a command.
    Error {
        /// The type of the status (section 4.6.1 of NVMe 1.4).
        kind: u8,
        /// Its number within this type.
        code: u8,
    },
    /// The disk has not answered in time.
    TimeOut,
    /// The disk has reported a fatal error, or has forgotten that it was in use.
    Stopped,
    /// The disk has answered something that no working disk answers.
    Nonsense,
    /// The driver has refused a command that would have left the partition. The driver is wrong
    /// then.
    Crossed,
    /// A reset has come between a write and its `flush`.
    CacheLost,
    /// The disk has not finished its reset in time. It is given up.
    NoReset,
    /// The disk has another size since a reset. It is given up.
    OtherSize,
}

/// What a trouble says about the disk. `docs/spec/disk.md` has a code for the end of the program
/// for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The disk has nothing for Hyle, or this driver cannot use it. Another attempt would find the
    /// same.
    Unusable,
    /// The computer does not give the driver what it needs. The disk may be in order.
    CannotStart,
    /// Nobody knows what is on the disk.
    Unknown,
}

impl Trouble {
    /// Returns what this says about the disk.
    pub(crate) const fn verdict(self) -> Verdict {
        match self {
            Self::NoMessages
            | Self::NoCommandSet
            | Self::LargePages
            | Self::NoQueue
            | Self::NoDisk
            | Self::OtherEntries
            | Self::NoNamespace
            | Self::WrongFormat
            | Self::NothingNamed
            | Self::WrongNumber
            | Self::NoPartition(_)
            | Self::Changed
            | Self::OtherSize => Verdict::Unusable,
            Self::NoSettings
            | Self::WrongDevice
            | Self::NoRegisters
            | Self::Outside
            | Self::NotSwitchedOn(_)
            | Self::NoMemory(_) => Verdict::CannotStart,
            Self::Gone
            | Self::Error { .. }
            | Self::TimeOut
            | Self::Stopped
            | Self::Nonsense
            | Self::Crossed
            | Self::CacheLost
            | Self::NoReset => Verdict::Unknown,
        }
    }
}

impl From<Common> for Trouble {
    fn from(trouble: Common) -> Self {
        match trouble {
            Common::TimeOut => Self::TimeOut,
            Common::CacheLost => Self::CacheLost,
            Common::NoReset => Self::NoReset,
            Common::OtherSize => Self::OtherSize,
            Common::NoMemory(failure) => Self::NoMemory(failure),
        }
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoSettings => "`pci` does not show the settings of the disk",
            Self::WrongDevice => "the device is no NVMe disk",
            Self::NoRegisters => "the firmware has given the registers of the disk no address",
            Self::Outside => "the registers of the disk lie where this program may not use them",
            Self::NotSwitchedOn(failure) => {
                return write!(f, "`pci` does not switch the disk on: {failure:?}");
            }
            Self::NoMemory(failure) => {
                return write!(f, "there is no RAM for the disk: {failure:?}");
            }
            Self::Gone => "the disk does not react any more, as if it had been pulled out",
            Self::NoMessages => "the disk has no interrupts that are messages (MSI-X)",
            Self::NoCommandSet => "the disk does not know the commands for blocks",
            Self::LargePages => "the disk needs memory in pieces larger than 4096 bytes",
            Self::NoQueue => "the queues of the disk are too short",
            Self::NoDisk => "the device only manages other disks",
            Self::OtherEntries => "the queues of the disk have entries of another size",
            Self::NoNamespace => "the disk has no active namespace",
            Self::WrongFormat => {
                "the sectors of the disk have neither 512 nor 4096 bytes, or additional ones"
            }
            Self::NothingNamed => "no setting says which partition to use",
            Self::WrongNumber => "the setting for the partition or the disk is no such number",
            Self::NoPartition(reason) => {
                return write!(f, "Hyle uses no partition of the disk: {reason}");
            }
            Self::Changed => {
                "the disk has another table of partitions now, and is not used any more"
            }
            Self::Error { kind, code } => {
                return write!(f, "the disk reports error {code:#04x} of type {kind}");
            }
            Self::TimeOut => "the disk has not answered in time",
            Self::Stopped => "the disk has stopped with a fatal error",
            Self::Nonsense => "the disk has given an answer that makes no sense",
            Self::Crossed => "the driver has refused a command outside of the partition",
            Self::CacheLost => "the disk was reset before it had stored everything",
            Self::NoReset => {
                "the disk has not finished its reset in time, and is not used any more"
            }
            Self::OtherSize => "the disk has changed since a reset, and is not used any more",
        })
    }
}
