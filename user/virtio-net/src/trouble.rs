//! What can go wrong with the card.

use core::fmt;

use protocol::Failure;
use protocol::pci::NO_MESSAGES;
use runtime::buffer::OutsideBuffer;
use virtio::Trouble as Common;

use crate::outcome::End;

/// Why the program ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// What can go wrong with any virtio device before it is ready.
    Common(Common),
    /// The root program gives the driver no RAM for the card.
    NoMemory(Failure),
    /// The card does not say its number (no `VIRTIO_NET_F_MAC`), or no card can have that number.
    NoNumber,
    /// The network takes only packets that are smaller than those of every network must be. This is
    /// their size without the 14 bytes at the front.
    SmallPackets(u32),
    /// The card has no queue to receive, or none to send.
    NoQueue,
    /// The card has not finished a reset in time.
    NoReset,
    /// The card asks for a reset, has forgotten everything, or is gone.
    Stopped,
    /// The card has written something into RAM that no working card writes.
    Nonsense,
    /// The card has not sent anything for too long.
    Stuck,
}

impl Trouble {
    /// Returns how the program ends because of this.
    pub const fn end(self) -> End {
        match self {
            Self::Common(common) => match common {
                Common::NotSwitchedOn(Failure::Error(NO_MESSAGES)) => End::Unusable,
                Common::NoSettings | Common::NotSwitchedOn(_) => End::CannotStart,
                Common::Restless => End::Broken,
                Common::WrongDevice
                | Common::NoRegisters
                | Common::Outside
                | Common::TooOld
                | Common::Refused
                | Common::GoesAround
                | Common::NoInterrupt => End::Unusable,
            },
            Self::NoMemory(_) => End::CannotStart,
            Self::NoNumber | Self::SmallPackets(_) | Self::NoQueue => End::Unusable,
            Self::NoReset | Self::Stopped | Self::Nonsense | Self::Stuck => End::Broken,
        }
    }
}

impl From<Common> for Trouble {
    fn from(trouble: Common) -> Self {
        Self::Common(trouble)
    }
}

/// The driver itself has computed a wrong place, which cannot happen.
impl From<OutsideBuffer> for Trouble {
    fn from(OutsideBuffer: OutsideBuffer) -> Self {
        Self::Nonsense
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Common(common) => match common {
                Common::NoSettings => "`pci` does not show the settings of the card",
                Common::WrongDevice => "the device is no virtio network card",
                Common::NoRegisters => "the card does not say where its registers are",
                Common::Outside => {
                    "the registers of the card lie where this program may not use them"
                }
                Common::NotSwitchedOn(failure) => {
                    return write!(f, "`pci` does not switch the card on: {failure:?}");
                }
                Common::TooOld => "the card does not know version 1 of virtio (VIRTIO_F_VERSION_1)",
                Common::Refused => "the card does not work with this driver",
                Common::GoesAround => {
                    "the card goes around the IOMMU (no VIRTIO_F_ACCESS_PLATFORM)"
                }
                Common::NoInterrupt => "the card does not take its interrupt",
                Common::Restless => "the settings of the card change all the time",
            },
            Self::NoMemory(failure) => {
                return write!(f, "there is no RAM for the card: {failure:?}");
            }
            Self::NoNumber => "the card has no number (VIRTIO_NET_F_MAC) that a card can have",
            Self::SmallPackets(size) => {
                return write!(
                    f,
                    "the network takes only {size} bytes in a packet, not 576"
                );
            }
            Self::NoQueue => "the card cannot both receive and send",
            Self::NoReset => "the card has not finished its reset within 5 seconds",
            Self::Stopped => "the card cannot go on without a reset",
            Self::Nonsense => "the card has written something that makes no sense",
            Self::Stuck => "the card has not sent anything for 5 seconds",
        })
    }
}
