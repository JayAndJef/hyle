//! Finding the registers of the device, from the settings that every PCI device has.
//!
//! The registers of NVMe begin at the start of the first area (sections 2.1.10 and 2.1.11 of
//! NVMe 1.4). A capability says where the table for interrupts is (MSI-X, section 2.4).

use protocol::pci::{AREAS, Setting, Width};

use crate::hardware::Hardware;
use crate::trouble::Trouble;

/// Where the settings have the class, with the revision in the lowest 8 bits.
const CLASS: u16 = 0x08;
/// The class of an NVMe disk: storage, not volatile, NVM Express (section 2.1.5).
const NVME: u32 = 0x01_0802;
/// Where the settings say whether there is a list of capabilities.
const STATUS: u16 = 0x06;
/// The bit for that.
const HAS_CAPABILITIES: u32 = 1 << 4;
/// Where the first of the registers with addresses is.
const FIRST_AREA: u16 = 0x10;
/// Where the list of capabilities starts.
const FIRST_CAPABILITY: u16 = 0x34;
/// The first byte where a capability can be.
const FIRST_PLACE: u16 = 0x40;
/// The first byte behind all capabilities.
const END: u16 = 0x100;
/// How many capabilities fit in between. A longer list goes round in a circle.
const MOST_CAPABILITIES: u16 = (END - FIRST_PLACE) / 4;
/// The kind of the capability for interrupts as messages (MSI-X).
const MESSAGES: u32 = 0x11;

/// The size of an entry of the table for messages.
pub(crate) const MESSAGE_SIZE: u64 = 16;

/// Where the device says that its registers are. Nothing of this has been tried yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    /// The physical address of the first register.
    pub(crate) controller: u64,
    /// The first entry of the table for messages. Everything that the driver uses interrupts with
    /// this one.
    pub(crate) message: Option<u64>,
}

impl Layout {
    /// Reads the settings of the device.
    ///
    /// # Errors
    /// [`Trouble::NoSettings`], [`Trouble::WrongDevice`], and [`Trouble::NoRegisters`] if the
    /// firmware has given the registers no address.
    pub(crate) fn find(hardware: &mut impl Hardware) -> Result<Self, Trouble> {
        let mut settings = Settings(hardware);
        if settings.read(CLASS, Width::Four)? >> 8 != NVME {
            return Err(Trouble::WrongDevice);
        }
        let controller = settings.address(0, 0)?.ok_or(Trouble::NoRegisters)?;
        let mut layout = Self {
            controller,
            message: None,
        };
        if settings.read(STATUS, Width::Two)? & HAS_CAPABILITIES == 0 {
            return Ok(layout);
        }
        let mut place = settings.next(FIRST_CAPABILITY)?;
        for _ in 0..MOST_CAPABILITIES {
            if place < FIRST_PLACE {
                break;
            }
            if settings.read(place, Width::One)? == MESSAGES {
                layout.message = settings.message(place)?;
                break;
            }
            place = settings.next(place + 1)?;
        }
        Ok(layout)
    }
}

/// The settings of the device.
struct Settings<'a, H>(&'a mut H);

impl<H: Hardware> Settings<'_, H> {
    /// Reads a setting. `first` is a multiple of the width, and below 4,096.
    ///
    /// # Errors
    /// [`Trouble::NoSettings`].
    fn read(&mut self, first: u16, width: Width) -> Result<u32, Trouble> {
        let setting = Setting::new(first, width);
        let value = setting.and_then(|setting| self.0.setting(setting));
        value.ok_or(Trouble::NoSettings)
    }

    /// Reads where the next capability starts, a multiple of 4 below 256.
    ///
    /// # Errors
    /// [`Trouble::NoSettings`].
    fn next(&mut self, place: u16) -> Result<u16, Trouble> {
        let [next, ..] = self.read(place, Width::One)?.to_le_bytes();
        // The lowest two bits mean nothing.
        Ok(u16::from(next & !0b11))
    }

    /// Reads where the first entry of the table for messages is (section 2.4.3).
    ///
    /// # Errors
    /// [`Trouble::NoSettings`].
    fn message(&mut self, place: u16) -> Result<Option<u64>, Trouble> {
        if place + 12 > END {
            return Ok(None);
        }
        let table = self.read(place + 4, Width::Four)?;
        // The lowest three bits are the number of the area.
        self.address(table & 0b111, table & !0b111)
    }

    /// Returns the physical address of a byte in an area. `None` if there is no such area, or if
    /// it consists of ports.
    ///
    /// # Errors
    /// [`Trouble::NoSettings`].
    fn address(&mut self, area: u32, offset: u32) -> Result<Option<u64>, Trouble> {
        // From the first one on, because an area can take two registers. The second one is no
        // area of its own, whatever it looks like.
        let mut current = 0;
        while current < u32::from(AREAS) {
            let low = self.area_register(current)?;
            let is_long = low & 0b111 == 0b100;
            if current != area {
                current += if is_long { 2 } else { 1 };
                continue;
            }
            let high = match low & 0b111 {
                0b000 | 0b010 => 0,
                0b100 if current + 1 < u32::from(AREAS) => self.area_register(current + 1)?,
                _ => return Ok(None),
            };
            let start = u64::from(high) << 32 | u64::from(low & !0xf);
            // The firmware has given this area no address.
            if start == 0 {
                return Ok(None);
            }
            return Ok(start.checked_add(offset.into()));
        }
        Ok(None)
    }

    /// Reads one of the six registers with addresses.
    ///
    /// # Errors
    /// [`Trouble::NoSettings`].
    fn area_register(&mut self, number: u32) -> Result<u32, Trouble> {
        let number = u16::try_from(number).map_err(|_| Trouble::NoSettings)?;
        self.read(FIRST_AREA + 4 * number, Width::Four)
    }
}
