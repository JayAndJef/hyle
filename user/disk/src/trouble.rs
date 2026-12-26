//! What can go wrong with the disk.

use core::fmt;

use block_server::Trouble as Common;
use protocol::Failure;

/// Why a request to the disk has failed. The client only hears `DiskFailed`, and the log the
/// rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// `pci` does not let the server read the settings of the device.
    NoSettings,
    /// The device is no virtio disk.
    WrongDevice,
    /// The settings do not say where some registers are, or say something impossible.
    NoRegisters,
    /// The registers lie where this program may not use them.
    Outside,
    /// `pci` does not switch the device on.
    NotSwitchedOn(Failure),
    /// The root program gives the server no RAM for the device.
    NoMemory(Failure),
    /// The device knows only the virtio from before version 1.
    TooOld,
    /// The device does not work with the features that the driver needs.
    Refused,
    /// There is an IOMMU, but the device goes around it. It would take the addresses of the driver
    /// as physical ones, and write into the RAM of somebody else.
    GoesAround,
    /// The device does not take the interrupt.
    NoInterrupt,
    /// The device has no queue for requests, or not one for a whole block.
    NoQueue,
    /// The settings of the disk change all the time.
    Restless,
    /// The disk has reported an error for a request.
    Error,
    /// The disk has not answered in time.
    TimeOut,
    /// The disk has said that it cannot go on, or has forgotten that it was in use.
    Stopped,
    /// The disk has answered something that no working disk answers.
    Nonsense,
    /// A reset has come between a write and its `flush`.
    CacheLost,
    /// The disk has not finished its reset in time. It is given up.
    NoReset,
    /// The disk has another size since a reset. It is given up.
    OtherSize,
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

impl From<virtio::Trouble> for Trouble {
    fn from(trouble: virtio::Trouble) -> Self {
        use virtio::Trouble as Of;
        match trouble {
            Of::NoSettings => Self::NoSettings,
            Of::WrongDevice => Self::WrongDevice,
            Of::NoRegisters => Self::NoRegisters,
            Of::Outside => Self::Outside,
            Of::NotSwitchedOn(failure) => Self::NotSwitchedOn(failure),
            Of::TooOld => Self::TooOld,
            Of::Refused => Self::Refused,
            Of::GoesAround => Self::GoesAround,
            Of::NoInterrupt => Self::NoInterrupt,
            Of::Restless => Self::Restless,
        }
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoSettings => "`pci` does not show the settings of the disk",
            Self::WrongDevice => "the device is no virtio disk",
            Self::NoRegisters => "the disk does not say where its registers are",
            Self::Outside => "the registers of the disk lie where this program may not use them",
            Self::NotSwitchedOn(failure) => {
                return write!(f, "`pci` does not switch the disk on: {failure:?}");
            }
            Self::NoMemory(failure) => {
                return write!(f, "there is no RAM for the disk: {failure:?}");
            }
            Self::TooOld => "the disk does not know version 1 of virtio (VIRTIO_F_VERSION_1)",
            Self::Refused => "the disk does not work with this driver",
            Self::GoesAround => "the disk goes around the IOMMU (no VIRTIO_F_ACCESS_PLATFORM)",
            Self::NoInterrupt => "the disk does not take its interrupt",
            Self::NoQueue => "the disk cannot take a request for a whole block",
            Self::Restless => "the size of the disk changes all the time",
            Self::Error => "the disk reports an error",
            Self::TimeOut => "the disk has not answered within 5 seconds",
            Self::Stopped => "the disk cannot go on without a reset",
            Self::Nonsense => "the disk has given an answer that makes no sense",
            Self::CacheLost => "the disk was reset before it had stored everything",
            Self::NoReset => {
                "the disk has not finished its reset within 5 seconds, and is not used any more"
            }
            Self::OtherSize => "the disk has another size now, and is not used any more",
        })
    }
}
