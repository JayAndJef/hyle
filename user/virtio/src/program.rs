//! The parts of [`Hardware`](crate::Hardware) that are the same in every program: asking `pci`, and
//! reaching real registers.

use protocol::Failure;
use protocol::memory::{DeviceAccess, DeviceAddress, DeviceRange};
use protocol::pci::{Answer, Request, Setting, Width};
use runtime::links::Link;
use runtime::root::{DeviceMapping, Root};

use crate::hardware::Page;

/// Does what [`Hardware::setting`](crate::Hardware::setting) wants.
#[must_use]
pub fn setting(pci: &Link, setting: Setting) -> Option<u32> {
    match pci.ask(&Request::ReadSetting(setting)) {
        Ok(Answer::ReadSetting { value }) => Some(value),
        _ => None,
    }
}

/// Does what [`Hardware::switch_on`](crate::Hardware::switch_on) wants.
///
/// # Errors
/// Those of `pci`.
pub fn switch_on(pci: &Link) -> Result<(), Failure> {
    // Its messages are in the table of the device, so there is none for the settings.
    let request = Request::SwitchOn {
        address: 0,
        value: 0,
    };
    pci.ask(&request).map(drop)
}

/// A Page of real registers.
#[derive(Debug)]
pub struct Mapped(DeviceMapping);

impl Mapped {
    /// Does what [`Hardware::map`](crate::Hardware::map) wants.
    #[must_use]
    pub fn new(root: &Root, address: DeviceAddress) -> Option<Self> {
        let range = DeviceRange::new(address, 1)?;
        let mapping = root.map_device(range, DeviceAccess::Registers);
        mapping.ok().map(Self)
    }
}

impl Page for Mapped {
    fn read(&self, place: u16, width: Width) -> u32 {
        let place = place.into();
        let value = match width {
            Width::One => self.0.read_register::<u8>(place).map(u32::from),
            Width::Two => self.0.read_register::<u16>(place).map(u32::from),
            Width::Four => self.0.read_register::<u32>(place),
        };
        // A driver names only places that exist.
        value.unwrap_or(u32::MAX)
    }

    fn write(&self, place: u16, width: Width, value: u32) {
        let place = place.into();
        let [a, b, ..] = value.to_le_bytes();
        // As above.
        let _ = match width {
            Width::One => self.0.write_register(place, a),
            Width::Two => self.0.write_register(place, u16::from_le_bytes([a, b])),
            Width::Four => self.0.write_register(place, value),
        };
    }
}
