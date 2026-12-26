//! Finding the registers of the device.
//!
//! The settings of a PCI device have a list of capabilities. A virtio device has one there for
//! each of its structures of registers, which says in which area the structure is, and where
//! (sections 4.1.4 to 4.1.4.9 of the specification). Another one says where the table for
//! interrupts is (MSI-X).

use protocol::pci::{AREAS, Setting, Width};

use crate::hardware::Hardware;
use crate::trouble::Trouble;

/// The maker of all virtio devices.
const MAKER: u32 = 0x1af4;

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

/// The kind of a capability of the maker, which virtio uses.
const OF_MAKER: u32 = 0x09;
/// The kind of the capability for interrupts as messages (MSI-X).
const MESSAGES: u32 = 0x11;

/// The structure for the whole device.
const COMMON: u32 = 1;
/// The registers for notifying the device.
const NOTIFY: u32 = 2;
/// The structure of this kind of device.
const OF_DEVICE: u32 = 4;

/// How much of the common structure the driver uses.
pub const COMMON_SIZE: u64 = 56;
/// The size of an entry of the table for messages.
pub const MESSAGE_SIZE: u64 = 16;

/// A kind of virtio device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    /// The numbers of its models: the modern one, and one that is also older.
    pub models: [u32; 2],
    /// How many bytes of the structure of its own must be there.
    pub smallest: u64,
}

/// Some registers in a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Structure {
    /// The physical address of the first one.
    pub address: u64,
    /// How many bytes there are.
    pub size: u64,
}

/// Where the device says that its registers are. Nothing of this has been tried yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// The structure for the whole device, with at least [`COMMON_SIZE`] bytes.
    pub common: Option<Structure>,
    /// The registers for notifying.
    pub notify: Option<Structure>,
    /// How many bytes lie between two of them.
    pub multiplier: u32,
    /// The structure of this kind of device, with at least [`Kind::smallest`] bytes.
    pub own: Option<Structure>,
    /// The first entry of the table for messages.
    pub message: Option<u64>,
}

impl Layout {
    /// Reads the settings of the device. If there are several structures of a kind, it takes the
    /// first one that can be right.
    ///
    /// # Errors
    /// [`Trouble::NoSettings`] and [`Trouble::WrongDevice`]. What is missing is `None` in the
    /// result.
    pub fn find(hardware: &mut impl Hardware, kind: &Kind) -> Result<Self, Trouble> {
        let mut settings = Settings(hardware);
        let maker = settings.read(0, Width::Two)?;
        let model = settings.read(2, Width::Two)?;
        if maker != MAKER || !kind.models.contains(&model) {
            return Err(Trouble::WrongDevice);
        }
        let mut layout = Self::default();
        if settings.read(STATUS, Width::Two)? & HAS_CAPABILITIES == 0 {
            return Ok(layout);
        }
        let mut place = settings.next(FIRST_CAPABILITY)?;
        for _ in 0..MOST_CAPABILITIES {
            if place < FIRST_PLACE {
                break;
            }
            match settings.read(place, Width::One)? {
                OF_MAKER => layout.take_structure(&mut settings, place, kind.smallest)?,
                MESSAGES if layout.message.is_none() => {
                    layout.message = settings.message(place)?;
                }
                _ => {}
            }
            place = settings.next(place + 1)?;
        }
        Ok(layout)
    }

    /// Reads a capability of virtio, and keeps what it says if that is new and can be right.
    ///
    /// # Errors
    /// [`Trouble::NoSettings`].
    fn take_structure<H: Hardware>(
        &mut self,
        settings: &mut Settings<'_, H>,
        place: u16,
        smallest: u64,
    ) -> Result<(), Trouble> {
        let kind = settings.read(place + 3, Width::One)?;
        // The size of the capability itself, the least size of its structure, and the number of
        // which the address must be a multiple.
        let (own_size, least, step) = match kind {
            COMMON if self.common.is_none() => (16, COMMON_SIZE, 4),
            NOTIFY if self.notify.is_none() => (20, 2, 2),
            OF_DEVICE if self.own.is_none() => (16, smallest, 4),
            _ => return Ok(()),
        };
        if place + own_size > END || settings.read(place + 2, Width::One)? < own_size.into() {
            return Ok(());
        }
        let area = settings.read(place + 4, Width::One)?;
        let offset = settings.read(place + 8, Width::Four)?;
        let size = u64::from(settings.read(place + 12, Width::Four)?);
        let address = settings.address(area, offset)?;
        let address = address.filter(|address| address.is_multiple_of(step));
        let structure = match address {
            Some(address) if size >= least => Some(Structure { address, size }),
            _ => return Ok(()),
        };
        match kind {
            COMMON => self.common = structure,
            NOTIFY => {
                self.multiplier = settings.read(place + 16, Width::Four)?;
                self.notify = structure;
            }
            _ => self.own = structure,
        }
        Ok(())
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

    /// Reads where the first entry of the table for messages is.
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
