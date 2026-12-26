//! What can go wrong with any virtio device.

use protocol::Failure;

/// Why a device does not get ready. Each driver has a list of its own, with these and others, and
/// says them in its own words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// `pci` does not let the program read the settings of the device.
    NoSettings,
    /// The device is of another kind.
    WrongDevice,
    /// The settings do not say where some registers are, or say something impossible.
    NoRegisters,
    /// The registers lie where this program may not use them.
    Outside,
    /// `pci` does not switch the device on.
    NotSwitchedOn(Failure),
    /// The device knows only the virtio from before version 1.
    TooOld,
    /// The device does not work with the features that the driver needs.
    Refused,
    /// There is an IOMMU, but the device goes around it. It would take the addresses of the driver
    /// as physical ones, and write into the RAM of somebody else.
    GoesAround,
    /// The device does not take the interrupt.
    NoInterrupt,
    /// The settings of the device change all the time.
    Restless,
}
