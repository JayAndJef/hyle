//! What programs can find out about the computer and about each other.

use crate::badge::ProgramNumber;
use crate::memory::{DEVICE_END, DeviceAddress, DeviceRange, PAGE_SIZE};

use super::{Amount, PortRange};

/// Which bits of a pixel hold one colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Colour {
    /// The position of the lowest one.
    pub shift: u8,
    /// How many there are.
    pub size: u8,
}

/// Where the memory of the screen is, and how its pixels look.
///
/// # Examples
/// ```
/// use protocol::programs::{Colour, Screen};
///
/// let screen = Screen {
///     address: 0x8000_0000,
///     width: 1_280,
///     height: 800,
///     row_size: 5_120,
///     bits_per_pixel: 32,
///     red: Colour { shift: 16, size: 8 },
///     green: Colour { shift: 8, size: 8 },
///     blue: Colour { shift: 0, size: 8 },
/// };
/// let words = [0x8000_0000, 0x0320_0000_0500, 0x0020_0000_1400, 0x0800_0808_0810];
/// assert_eq!(screen.words(), words);
/// assert_eq!(Screen::from_words(words), Some(screen));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Screen {
    /// The physical address of the first pixel, at the top left. It need not be at the start
    /// of a Page.
    pub address: u64,
    /// How many pixels there are in a row.
    pub width: u32,
    /// How many rows there are.
    pub height: u32,
    /// How many bytes there are from the start of one row to the start of the next.
    pub row_size: u32,
    /// The size of a pixel.
    pub bits_per_pixel: u32,
    /// Where red is.
    pub red: Colour,
    /// Where green is.
    pub green: Colour,
    /// Where blue is.
    pub blue: Colour,
}

/// Puts two numbers into one word, the first one into the lower half.
fn join(low: u32, high: u32) -> u64 {
    u64::from(low) | (u64::from(high) << 32)
}

/// Undoes [`join`].
fn split(word: u64) -> Option<(u32, u32)> {
    let low = u32::try_from(word & 0xffff_ffff).ok()?;
    Some((low, u32::try_from(word >> 32).ok()?))
}

impl Screen {
    /// Reads what the kernel says. Returns `None` if there is no screen, or if a number does
    /// not fit into the answer.
    #[must_use]
    pub fn from_boot(screen: &abi::Screen) -> Option<Self> {
        let colour = |shift, size| {
            Some(Colour {
                shift: u8::try_from(shift).ok()?,
                size: u8::try_from(size).ok()?,
            })
        };
        let screen = Self {
            address: screen.address,
            width: u32::try_from(screen.width).ok()?,
            height: u32::try_from(screen.height).ok()?,
            row_size: u32::try_from(screen.row_size).ok()?,
            bits_per_pixel: u32::try_from(screen.bits_per_pixel).ok()?,
            red: colour(screen.red_shift, screen.red_size)?,
            green: colour(screen.green_shift, screen.green_size)?,
            blue: colour(screen.blue_shift, screen.blue_size)?,
        };
        screen.has_pixels().then_some(screen)
    }

    /// Returns the Pages in which the pixels lie. `None` if they would end behind the last
    /// address that a device can have.
    ///
    /// # Examples
    /// ```
    /// use protocol::programs::Screen;
    ///
    /// // 1,280 × 800 pixels with 4 bytes each, not at the start of a Page.
    /// let words = [0x8000_0100, 0x0320_0000_0500, 0x0020_0000_1400, 0x0800_0808_0810];
    /// let memory = Screen::from_words(words).unwrap().memory().unwrap();
    /// assert_eq!((memory.address().get(), memory.pages()), (0x8000_0000, 1_001));
    /// ```
    #[must_use]
    pub fn memory(&self) -> Option<DeviceRange> {
        let offset = self.address % PAGE_SIZE;
        let address = DeviceAddress::new(self.address.checked_sub(offset)?)?;
        let size = u64::from(self.row_size).checked_mul(u64::from(self.height))?;
        DeviceRange::new(address, size.checked_add(offset)?.div_ceil(PAGE_SIZE))
    }

    /// Reports whether there is anything to see.
    const fn has_pixels(&self) -> bool {
        self.width > 0 && self.height > 0
    }

    /// Returns the four words that hold all of it.
    #[must_use]
    pub fn words(&self) -> [u64; 4] {
        let Self {
            red, green, blue, ..
        } = self;
        let colours = [
            red.shift,
            red.size,
            green.shift,
            green.size,
            blue.shift,
            blue.size,
            0,
            0,
        ];
        [
            self.address,
            join(self.width, self.height),
            join(self.row_size, self.bits_per_pixel),
            u64::from_le_bytes(colours),
        ]
    }

    /// Undoes [`Screen::words`]. Returns `None` if there is not a single pixel, or if a byte
    /// is not 0 that must be.
    #[must_use]
    pub fn from_words([address, size, rows, colours]: [u64; 4]) -> Option<Self> {
        let (width, height) = split(size)?;
        let (row_size, bits_per_pixel) = split(rows)?;
        let [red, red_size, green, green_size, blue, blue_size, 0, 0] = colours.to_le_bytes()
        else {
            return None;
        };
        let colour = |shift, size| Colour { shift, size };
        let screen = Self {
            address,
            width,
            height,
            row_size,
            bits_per_pixel,
            red: colour(red, red_size),
            green: colour(green, green_size),
            blue: colour(blue, blue_size),
        };
        screen.has_pixels().then_some(screen)
    }
}

/// How far a program is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProgramState {
    /// It exists, but does not run yet.
    New,
    /// It runs.
    Running,
    /// It does not run any more, and is being cleaned up.
    Ending,
    /// Only its result is left.
    Ended,
}

impl ProgramState {
    /// Returns the number that goes into a message.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::New => 1,
            Self::Running => 2,
            Self::Ending => 3,
            Self::Ended => 4,
        }
    }

    /// Undoes [`ProgramState::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        Some(match number {
            1 => Self::New,
            2 => Self::Running,
            3 => Self::Ending,
            4 => Self::Ended,
            _ => return None,
        })
    }
}

/// What a list of programs shows about one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProgramNote {
    /// Its number.
    pub program: ProgramNumber,
    /// How far it is.
    pub state: ProgramState,
    /// How many Pages count for it.
    pub pages: u64,
    /// Who has created it. `None` for `init`.
    pub creator: Option<ProgramNumber>,
}

impl ProgramNote {
    /// Returns the four words of the answer.
    pub(super) fn words(&self) -> [u64; 4] {
        let creator = self.creator.map_or(0, ProgramNumber::get);
        [self.program.get(), self.state.number(), self.pages, creator]
    }

    /// Undoes [`ProgramNote::words`]. Only `init` can be without a creator.
    pub(super) fn from_words([program, state, pages, creator]: [u64; 4]) -> Option<Self> {
        let program = ProgramNumber::new(program)?;
        let creator = match creator {
            0 => None,
            _ => Some(ProgramNumber::new(creator)?),
        };
        if creator.is_none() != (program == ProgramNumber::INIT) {
            return None;
        }
        Some(Self {
            program,
            state: ProgramState::from_number(state)?,
            pages,
            creator,
        })
    }
}

/// How much RAM there is, and how many programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Overview {
    /// How many Pages the kernel has given to the root program.
    pub pages: u64,
    /// How many of them are free.
    pub free: u64,
    /// How many programs there are, in all states.
    pub programs: u64,
    /// How many there can be.
    pub places: u64,
}

impl Overview {
    /// Returns the four words of the answer.
    pub(super) const fn words(&self) -> [u64; 4] {
        [self.pages, self.free, self.programs, self.places]
    }

    /// Undoes [`Overview::words`]. Returns `None` if more is free or in use than there is.
    pub(super) fn from_words([pages, free, programs, places]: [u64; 4]) -> Option<Self> {
        (free <= pages && programs <= places).then_some(Self {
            pages,
            free,
            programs,
            places,
        })
    }
}

/// The share of the processor's time that a program uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimeNote {
    /// The program that has got the share: the one that was asked for, or one above it.
    pub owner: ProgramNumber,
    /// How much of the time the share has.
    pub amount: Amount,
    /// How long all programs with this share have run since it was given, in nanoseconds.
    pub nanoseconds: u64,
}

impl TimeNote {
    /// Returns the four words of the answer.
    pub(super) const fn words(&self) -> [u64; 4] {
        [self.owner.get(), self.amount.get(), self.nanoseconds, 0]
    }

    /// Undoes [`TimeNote::words`]. The last word is 0.
    pub(super) const fn from_words([owner, amount, nanoseconds]: [u64; 3]) -> Option<Self> {
        match (ProgramNumber::new(owner), Amount::new(amount)) {
            (Some(owner), Some(amount)) => Some(Self {
                owner,
                amount,
                nanoseconds,
            }),
            _ => None,
        }
    }
}

/// How fast the processor's counter runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClockRate {
    /// How often it counts in one second. Never 0.
    pub per_second: u64,
    /// Whether it always runs at this speed.
    pub is_steady: bool,
}

/// Where the settings of all PCI devices are: 1 MiB for each bus, one after the other.
///
/// # Examples
/// ```
/// use protocol::programs::PciArea;
///
/// let area = PciArea::from_words([0xb000_0000, 0, 256]).unwrap();
/// assert_eq!((area.address.get(), area.first_bus, area.bus_count), (0xb000_0000, 0, 256));
/// assert_eq!(area.words(), [0xb000_0000, 0, 256, 0]);
/// assert_eq!(PciArea::from_words([0xb000_0000, 1, 256]), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PciArea {
    /// The physical address of the settings of the first bus, a multiple of 1 MiB.
    pub address: DeviceAddress,
    /// The number of the first bus.
    pub first_bus: u8,
    /// How many buses there are, 1 to 256.
    pub bus_count: u16,
}

impl PciArea {
    /// How many bytes the settings of one bus take.
    pub const BUS_SIZE: u64 = 1 << 20;

    /// Reads an area as the kernel and the root program pass it on. Returns `None` if there can
    /// be no such area.
    #[must_use]
    pub fn from_words([address, first_bus, bus_count]: [u64; 3]) -> Option<Self> {
        let is_possible = address != 0
            && address.is_multiple_of(Self::BUS_SIZE)
            && (1..=256).contains(&bus_count)
            && first_bus.checked_add(bus_count)? <= 256
            && address.checked_add(bus_count.checked_mul(Self::BUS_SIZE)?)? <= DEVICE_END;
        if !is_possible {
            return None;
        }
        Some(Self {
            address: DeviceAddress::new(address)?,
            first_bus: u8::try_from(first_bus).ok()?,
            bus_count: u16::try_from(bus_count).ok()?,
        })
    }

    /// Undoes [`PciArea::from_words`]. The last word is 0.
    #[must_use]
    pub fn words(self) -> [u64; 4] {
        let [first, count] = [u64::from(self.first_bus), u64::from(self.bus_count)];
        [self.address.get(), first, count, 0]
    }
}

/// How to switch the computer off: which ports there are for that, and what to write there.
///
/// # Examples
/// The numbers of QEMU.
/// ```
/// use protocol::programs::PowerOff;
///
/// let power_off = PowerOff::from_words([0x604, 0, 0x2_00b2, 0]).unwrap();
/// assert_eq!((power_off.control_a, power_off.kind_a), (0x604, 0));
/// // There is no second port.
/// assert_eq!((power_off.control_b, power_off.kind_b), (0, 0));
/// assert_eq!((power_off.command, power_off.enable), (0xb2, 2));
/// assert_eq!(power_off.words(), [0x604, 0, 0x2_00b2, 0]);
///
/// // Without a first port.
/// assert_eq!(PowerOff::from_words([0, 0, 0x2_00b2, 0]), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PowerOff {
    /// The first port. It has 16 bits, so this is never the last port of the computer.
    pub control_a: u16,
    /// The number that means "off" there, 0 to 7.
    pub kind_a: u8,
    /// The second port, or 0 if there is none.
    pub control_b: u16,
    /// The number that means "off" there. 0 if there is no such port.
    pub kind_b: u8,
    /// The port that hands the others over from the firmware to the system, or 0 if nothing needs
    /// to be handed over. It has 8 bits.
    pub command: u16,
    /// The number to write there for that. 0 if there is no such port.
    pub enable: u8,
}

/// Puts a port and a number for it into one word.
fn join_port(port: u16, number: u8) -> u64 {
    u64::from(port) | (u64::from(number) << u16::BITS)
}

/// Undoes [`join_port`].
fn split_port(word: u64) -> Option<(u16, u8)> {
    let port = u16::try_from(word & 0xffff).ok()?;
    Some((port, u8::try_from(word >> u16::BITS).ok()?))
}

impl PowerOff {
    /// The highest number that can mean "off".
    const MAX_KIND: u8 = 7;

    /// Reads what the kernel says. Returns `None` if it does not know how, or if the numbers
    /// cannot be right.
    #[must_use]
    pub fn from_boot(power_off: &abi::PowerOff) -> Option<Self> {
        let port = |port| u16::try_from(port).ok();
        let number = |number| u8::try_from(number).ok();
        Self {
            control_a: port(power_off.control_a)?,
            kind_a: number(power_off.kind_a)?,
            control_b: port(power_off.control_b)?,
            kind_b: number(power_off.kind_b)?,
            command: port(power_off.command)?,
            enable: number(power_off.enable)?,
        }
        .checked()
    }

    /// Returns the four words of the answer. The first three are also the settings `off_a`,
    /// `off_b` and `command` of the power server.
    #[must_use]
    pub fn words(self) -> [u64; 4] {
        [
            join_port(self.control_a, self.kind_a),
            join_port(self.control_b, self.kind_b),
            join_port(self.command, self.enable),
            0,
        ]
    }

    /// Undoes [`PowerOff::words`]. Returns `None` if there is no first port, or if the numbers
    /// cannot be right.
    #[must_use]
    pub fn from_words([first, second, third, fourth]: [u64; 4]) -> Option<Self> {
        let (control_a, kind_a) = split_port(first)?;
        let (control_b, kind_b) = split_port(second)?;
        let (command, enable) = split_port(third)?;
        let power_off = Self {
            control_a,
            kind_a,
            control_b,
            kind_b,
            command,
            enable,
        };
        power_off.checked().filter(|_| fourth == 0)
    }

    /// Returns the ports that whoever switches the computer off needs, in the order in which
    /// `init` hands them over: the first port and the second one with 2 bytes each, and the
    /// command port. Those that do not exist are left out.
    ///
    /// # Examples
    /// ```
    /// use protocol::programs::{PortRange, PowerOff};
    ///
    /// let power_off = PowerOff::from_words([0x604, 0, 0x2_00b2, 0]).unwrap();
    /// let ports = [(0x604, 2), (0xb2, 1)];
    /// let ports = ports.map(|(first, count)| PortRange::new(first, count).unwrap());
    /// assert!(power_off.ports().eq(ports));
    /// ```
    pub fn ports(self) -> impl Iterator<Item = PortRange> {
        let ports = [(self.control_a, 2), (self.control_b, 2), (self.command, 1)];
        let ports = ports.into_iter().filter(|(first, _)| *first != 0);
        ports.filter_map(|(first, count)| PortRange::new(first.into(), count))
    }

    /// Returns it if the first port exists, both have room for 16 bits, and the numbers are in
    /// their range. A port that does not exist has the number 0.
    fn checked(self) -> Option<Self> {
        let is_possible = self.control_a != 0
            && self.control_a != u16::MAX
            && self.control_b != u16::MAX
            && self.kind_a <= Self::MAX_KIND
            && self.kind_b <= Self::MAX_KIND
            && (self.control_b != 0 || self.kind_b == 0)
            && (self.command != 0 || self.enable == 0);
        is_possible.then_some(self)
    }
}
