//! What the server needs from the computer. The program has the real things, and a test
//! imitations, which can lie.

use core::fmt;

use protocol::Failure;
use protocol::memory::DeviceAddress;
use protocol::pci::{Setting, Width};

use crate::trouble::Trouble;

/// The device: its settings, its registers, and its interrupt.
///
/// RAM that the device can use is not here. The server gets it with
/// [`device_pages`](runtime::root::Root::device_pages), and an imitation finds it with the
/// function of the same name of the stand-in for the root program.
pub trait Hardware {
    /// A Page of registers that is mapped.
    type Page: Page + fmt::Debug;

    /// Reads the settings of the device, as [`pci`](protocol::pci::Request::ReadSetting) does.
    /// Returns `None` if `pci` does not answer or refuses.
    fn setting(&mut self, setting: Setting) -> Option<u32>;

    /// Lets the device use RAM and send interrupts, as
    /// [`pci`](protocol::pci::Request::SwitchOn) does.
    ///
    /// # Errors
    /// Those of `pci`.
    fn switch_on(&mut self) -> Result<(), Failure>;

    /// Maps one Page of registers at this physical address. Returns `None` if the server may not
    /// use it. The server never asks for the same Page twice, after it has got it.
    fn map(&mut self, address: DeviceAddress) -> Option<Self::Page>;

    /// Returns to which address the device must write which value to send its interrupt.
    fn message(&mut self) -> (u64, u32);

    /// Returns whether an IOMMU translates every address that the device uses. Otherwise they are
    /// physical.
    fn is_limited(&self) -> bool;

    /// Tells the user that something is wrong. The same trouble comes only once in a row.
    fn report(&mut self, trouble: Trouble);
}

/// One Page of registers.
///
/// Each function is one access of exactly this width. `place` counts bytes from the start of the
/// Page, is a multiple of the width, and is below 4,096.
pub trait Page {
    /// Reads a register. Where no device answers, all bits are ones.
    fn read(&self, place: u16, width: Width) -> u32;

    /// Writes the lowest bytes of `value` to a register.
    fn write(&self, place: u16, width: Width, value: u32);
}
