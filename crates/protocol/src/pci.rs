//! Protocol 12: finds the PCI devices, and lets drivers use them. The server `pci` serves it.
//!
//! `docs/spec/pci.md` specifies it.

use core::fmt;
use core::num::{NonZeroU16, NonZeroU64};

use crate::badge::ProgramNumber;
use crate::common::{DESCRIBE, Description};
use crate::error::{Argument, Error, Failure, own_error};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(12).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(2).unwrap();

/// The name of the service.
pub const SERVICE: &str = "pci";

/// The number of [`Request::NextDevice`].
pub const NEXT_DEVICE: u16 = 16;

/// The number of [`Request::Area`].
pub const AREA: u16 = 17;

/// The number of [`Request::HandOver`].
pub const HAND_OVER: u16 = 18;

/// The number of [`Request::TakeBack`].
pub const TAKE_BACK: u16 = 19;

/// The number of [`Request::ReadSetting`].
pub const READ_SETTING: u16 = 20;

/// The number of [`Request::SwitchOn`].
pub const SWITCH_ON: u16 = 21;

/// The device cannot send interrupts as messages in the way that the driver has asked for.
pub const NO_MESSAGES: Error = own_error(100);

/// How many bytes of settings a device has.
pub const SETTINGS_SIZE: u64 = 4_096;

/// How many areas with registers a device can have.
pub const AREAS: u8 = 6;

/// The most devices that can be handed over at once.
pub const MAX_HANDED_OVER: usize = 32;

/// Where a device is: bus × 256 + device × 8 + function.
///
/// # Examples
/// ```
/// use protocol::pci::Place;
///
/// let place = Place(0x0318);
/// assert_eq!((place.bus(), place.device(), place.function()), (3, 3, 0));
/// assert_eq!(place.to_string(), "03:03.0");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place(pub u16);

impl Place {
    /// Returns the number of its bus.
    #[must_use]
    pub const fn bus(self) -> u8 {
        let [bus, _] = self.0.to_be_bytes();
        bus
    }

    /// Returns its number on the bus, from 0 to 31.
    #[must_use]
    pub const fn device(self) -> u8 {
        let [_, rest] = self.0.to_be_bytes();
        rest >> 3
    }

    /// Returns which part of the device it is, from 0 to 7.
    #[must_use]
    pub const fn function(self) -> u8 {
        let [_, rest] = self.0.to_be_bytes();
        rest & 7
    }

    /// Takes the place from a word of a message. Returns `None` above 65,535.
    #[must_use]
    pub fn new(word: u64) -> Option<Self> {
        u16::try_from(word).ok().map(Self)
    }

    /// Takes the place from word 1 of a request.
    fn from_word(word: u64) -> Result<Self, Error> {
        Self::new(word).ok_or(Error::InvalidArgument(Argument::Word1))
    }
}

impl fmt::Display for Place {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (bus, device, function) = (self.bus(), self.device(), self.function());
        write!(formatter, "{bus:02x}:{device:02x}.{function}")
    }
}

/// How many bytes `read_setting` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Width {
    /// 1 byte.
    One,
    /// 2 bytes.
    Two,
    /// 4 bytes.
    Four,
}

impl Width {
    /// Returns the number of bytes.
    #[must_use]
    pub const fn bytes(self) -> u16 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Four => 4,
        }
    }
}

/// Which bytes of the settings `read_setting` reads.
///
/// # Examples
/// ```
/// use protocol::pci::{Setting, Width};
///
/// let setting = Setting::new(0x2c, Width::Two).unwrap();
/// assert_eq!((setting.first(), setting.width()), (0x2c, Width::Two));
/// assert_eq!(Setting::new(0x2d, Width::Two), None);
/// assert_eq!(Setting::new(4_096, Width::One), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Setting {
    /// The first byte, a multiple of the width and below 4,096.
    first: u16,
    /// How many there are.
    width: Width,
}

impl Setting {
    /// Returns `None` if `first` is no multiple of the width, or is [`SETTINGS_SIZE`] or more.
    #[must_use]
    pub fn new(first: u16, width: Width) -> Option<Self> {
        let is_valid = u64::from(first) < SETTINGS_SIZE && first.is_multiple_of(width.bytes());
        is_valid.then_some(Self { first, width })
    }

    /// Returns the first byte.
    #[must_use]
    pub const fn first(self) -> u16 {
        self.first
    }

    /// Returns how many there are.
    #[must_use]
    pub const fn width(self) -> Width {
        self.width
    }

    /// Takes the setting from the words of a request.
    fn from_words(first: u64, width: u64) -> Result<Self, Error> {
        let wrong_first = Error::InvalidArgument(Argument::Word1);
        if first >= SETTINGS_SIZE {
            return Err(wrong_first);
        }
        let width = match width {
            1 => Width::One,
            2 => Width::Two,
            4 => Width::Four,
            _ => return Err(Error::InvalidArgument(Argument::Word2)),
        };
        let first = u16::try_from(first).map_err(|_| wrong_first)?;
        Self::new(first, width).ok_or(wrong_first)
    }
}

/// A device in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    /// Where it is.
    pub place: Place,
    /// Who has made it.
    pub maker: u16,
    /// Which model of this maker it is.
    pub model: u16,
    /// What kind of device it is, in 24 bits.
    pub class: u32,
}

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use protocol::pci::{Place, Request};
/// use protocol::{Argument, Error, TypedRequest};
///
/// let mut message = Request::Area { place: Place(0x18), number: 4 }.encode();
/// assert_eq!((message.label, message.words), (0xc_0011, [0x18, 4, 0, 0]));
///
/// message.words[1] = 6;
/// assert_eq!(
///     Request::decode(&message),
///     Err(Error::InvalidArgument(Argument::Word2)),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the first device from a place on.
    NextDevice {
        /// The first place to look at.
        from: Place,
    },
    /// Asks where registers of a device are.
    Area {
        /// The place of the device.
        place: Place,
        /// The number of the area, below [`AREAS`].
        number: u8,
    },
    /// Gives a device to a driver.
    HandOver {
        /// The place of the device.
        place: Place,
        /// The driver, which is never `init`.
        program: ProgramNumber,
    },
    /// Switches a device off, and takes it from its driver.
    TakeBack {
        /// The place of the device.
        place: Place,
    },
    /// Reads the settings of the caller's device.
    ReadSetting(Setting),
    /// Lets the caller's device work, and send its interrupts as messages.
    SwitchOn {
        /// The address of the one message that the server writes into the settings (MSI). It is
        /// a multiple of 4. With 0, the driver writes its messages into a table among the
        /// registers of the device instead (MSI-X).
        address: u64,
        /// The value of the message. It is 0 if `address` is.
        value: u16,
    },
}

/// What the server answers on success, with one variant for each [`Request`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
    /// The next device, or `None` if there is none from this place on.
    NextDevice(Option<Device>),
    /// Where the registers are.
    Area {
        /// The physical address of the first one.
        address: u64,
        /// How many bytes there are. 0 if there is no such area.
        size: u64,
    },
    /// The driver has the device.
    HandOver,
    /// The device is off.
    TakeBack,
    /// The value of the setting.
    ReadSetting {
        /// The value, with the first byte lowest.
        value: u32,
    },
    /// The device can work.
    SwitchOn,
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 2]),
            Self::NextDevice { from } => (NEXT_DEVICE, [from.0.into(), 0]),
            Self::Area { place, number } => (AREA, [place.0.into(), number.into()]),
            Self::HandOver { place, program } => (HAND_OVER, [place.0.into(), program.get()]),
            Self::TakeBack { place } => (TAKE_BACK, [place.0.into(), 0]),
            Self::ReadSetting(setting) => {
                let width = setting.width.bytes();
                (READ_SETTING, [setting.first.into(), width.into()])
            }
            Self::SwitchOn { address, value } => (SWITCH_ON, [address, value.into()]),
        };
        let [first, second] = words;
        Message::request(NUMBER, operation, [first, second, 0, 0])
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let wrong = Error::InvalidArgument(Argument::Word2);
        Ok(match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Self::Describe
            }
            NEXT_DEVICE => {
                let [from] = message.arguments()?;
                let from = Place::from_word(from)?;
                Self::NextDevice { from }
            }
            AREA => {
                let [place, number] = message.arguments()?;
                let place = Place::from_word(place)?;
                let number = u8::try_from(number).ok().filter(|number| *number < AREAS);
                let number = number.ok_or(wrong)?;
                Self::Area { place, number }
            }
            HAND_OVER => {
                let [place, program] = message.arguments()?;
                let place = Place::from_word(place)?;
                let program = ProgramNumber::new(program);
                let program = program.filter(|program| *program != ProgramNumber::INIT);
                let program = program.ok_or(wrong)?;
                Self::HandOver { place, program }
            }
            TAKE_BACK => {
                let [place] = message.arguments()?;
                let place = Place::from_word(place)?;
                Self::TakeBack { place }
            }
            READ_SETTING => {
                let [first, width] = message.arguments()?;
                Self::ReadSetting(Setting::from_words(first, width)?)
            }
            SWITCH_ON => {
                let [address, value] = message.arguments()?;
                if !address.is_multiple_of(4) {
                    return Err(Error::InvalidArgument(Argument::Word1));
                }
                let value = u16::try_from(value).ok();
                let value = value.filter(|value| address != 0 || *value == 0);
                let value = value.ok_or(wrong)?;
                Self::SwitchOn { address, value }
            }
            _ => return Err(Error::UnknownOperation),
        })
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match *self {
            Self::Describe { version } => Description {
                protocol: NUMBER,
                version,
            }
            .encode(),
            Self::NextDevice(None) | Self::HandOver | Self::TakeBack | Self::SwitchOn => {
                Message::success([0; 4])
            }
            Self::NextDevice(Some(device)) => {
                let kind = u64::from(device.maker) | u64::from(device.model) << 16;
                Message::success([1, device.place.0.into(), kind, device.class.into()])
            }
            Self::Area { address, size } => Message::success([address, size, 0, 0]),
            Self::ReadSetting { value } => Message::success([value.into(), 0, 0, 0]),
        }
    }

    /// A device before the place that the client has asked for is [`Failure::Malformed`], and so
    /// is a value that does not fit into the setting.
    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        let done = |answer| message.results().map(|[]| answer);
        match *request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::NextDevice { from } => {
                let device = match message.results()? {
                    [0, 0, 0, 0] => return Ok(Self::NextDevice(None)),
                    [1, place, kind, class] => device(place, kind, class),
                    _ => None,
                };
                let device = device.filter(|device| device.place >= from);
                let device = device.ok_or(Failure::Malformed)?;
                Ok(Self::NextDevice(Some(device)))
            }
            Request::Area { .. } => {
                let [address, size] = message.results()?;
                Ok(Self::Area { address, size })
            }
            Request::HandOver { .. } => done(Self::HandOver),
            Request::TakeBack { .. } => done(Self::TakeBack),
            Request::ReadSetting(setting) => {
                let [value] = message.results()?;
                let is_right = match setting.width {
                    Width::One => value <= u8::MAX.into(),
                    Width::Two => value <= u16::MAX.into(),
                    Width::Four => true,
                };
                let value = u32::try_from(value).ok().filter(|_| is_right);
                let value = value.ok_or(Failure::Malformed)?;
                Ok(Self::ReadSetting { value })
            }
            Request::SwitchOn { .. } => done(Self::SwitchOn),
        }
    }
}

/// Takes a device from the words of an answer. Returns `None` if one is too large.
fn device(place: u64, kind: u64, class: u64) -> Option<Device> {
    let kind = u32::try_from(kind).ok()?;
    let [low, high, model_low, model_high] = kind.to_le_bytes();
    let class = u32::try_from(class).ok()?;
    (class < 1 << 24).then_some(Device {
        place: Place(u16::try_from(place).ok()?),
        maker: u16::from_le_bytes([low, high]),
        model: u16::from_le_bytes([model_low, model_high]),
        class,
    })
}
