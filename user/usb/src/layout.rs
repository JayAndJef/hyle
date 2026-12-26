//! Finding the registers of the controller, from the settings that every PCI device has (section
//! 5.2 of xHCI 1.2).
//!
//! The registers begin at the start of the first area (section 5.2.1). Two capabilities say how
//! the controller can send interrupts as messages (section 5.2.8).

use protocol::pci::{AREAS, Setting, Width};

use crate::hardware::Hardware;
use crate::trouble::Trouble;

/// Where the settings have the numbers of the maker and the model.
const NAMES: u16 = 0x00;
/// Four models of ASMedia that say they take addresses with 64 bits, and do not. The model is in
/// the higher 16 bits.
const SHORT_SIGHTED: [u32; 4] = [0x1042_1b21, 0x1142_1b21, 0x2142_1b21, 0x3242_1b21];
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
/// The kind of the capability for one message in the settings (MSI, section 5.2.8.1).
const ONE_MESSAGE: u32 = 0x05;
/// The kind of the capability for a table with messages (MSI-X, section 5.2.8.2).
const MESSAGE_TABLE: u32 = 0x11;

/// The size of an entry of the table for messages.
pub(crate) const MESSAGE_SIZE: u64 = 16;

/// What the settings say. Nothing of this has been tried yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    /// The physical address of the first register.
    pub(crate) registers: u64,
    /// The first entry of the table for messages (MSI-X). Interrupter 0 uses it.
    pub(crate) table: Option<u64>,
    /// Whether the settings have room for one message (MSI).
    pub(crate) has_message: bool,
    /// Whether the controller takes no address with 64 bits, whatever it says.
    pub(crate) is_short_sighted: bool,
}

impl Layout {
    /// Reads the settings of the controller.
    ///
    /// # Errors
    /// [`Trouble::NoSettings`], and [`Trouble::NoRegisters`] if the firmware has given the
    /// registers no address.
    pub(crate) fn find(hardware: &mut impl Hardware) -> Result<Self, Trouble> {
        let mut settings = Settings(hardware);
        let names = settings.read(NAMES, Width::Four)?;
        let registers = settings.address(0, 0)?.ok_or(Trouble::NoRegisters)?;
        let mut layout = Self {
            registers,
            table: None,
            has_message: false,
            is_short_sighted: SHORT_SIGHTED.contains(&names),
        };
        if settings.read(STATUS, Width::Two)? & HAS_CAPABILITIES == 0 {
            return Ok(layout);
        }
        let mut place = settings.next(FIRST_CAPABILITY)?;
        for _ in 0..MOST_CAPABILITIES {
            if place < FIRST_PLACE {
                break;
            }
            match settings.read(place, Width::One)? {
                ONE_MESSAGE => layout.has_message = true,
                MESSAGE_TABLE => layout.table = settings.table(place)?,
                _ => {}
            }
            place = settings.next(place + 1)?;
        }
        Ok(layout)
    }
}

/// The settings of the controller.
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

    /// Reads where the first entry of the table for messages is (section 5.2.8.2).
    ///
    /// # Errors
    /// [`Trouble::NoSettings`].
    fn table(&mut self, place: u16) -> Result<Option<u64>, Trouble> {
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
