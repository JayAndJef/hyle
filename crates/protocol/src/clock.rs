//! Protocol 10: date and time, and pauses. The clock server serves it.
//!
//! `docs/spec/clock.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

use abi::SlotName;

use crate::common::{DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(10).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(2).unwrap();

/// The name of the service.
pub const SERVICE: &str = "clock";

/// The number of [`Request::Now`].
pub const NOW: u16 = 16;

/// The number of [`Request::Sleep`].
pub const SLEEP: u16 = 17;

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 18;

/// The number of [`Request::Alarm`].
pub const ALARM: u16 = 19;

/// The number of [`Request::Zone`].
pub const ZONE: u16 = 20;

/// The number of [`Request::SetZone`].
pub const SET_ZONE: u16 = 21;

/// The most programs that can sleep at once.
pub const MAX_SLEEPING: usize = 30;

/// The most programs that can listen at once.
pub const MAX_LISTENING: usize = 64;

/// The first port that the server needs.
pub const FIRST_PORT: u64 = 0x70;

/// How many ports it needs from there on.
pub const PORT_COUNT: u64 = 2;

/// The interrupt that it needs: the timer of the kernel.
pub const INTERRUPT: u64 = 176;

/// How many billionths a second has.
const BILLION: u64 = 1_000_000_000;

/// A moment, in UTC.
///
/// # Examples
/// ```
/// use protocol::clock::Moment;
///
/// let moment = Moment::new(1_782_604_800, 250_000_000).unwrap();
/// assert_eq!((moment.seconds(), moment.nanoseconds()), (1_782_604_800, 250_000_000));
/// assert_eq!(Moment::new(0, 1_000_000_000), None);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Moment {
    /// Whole seconds since 1970.
    seconds: u64,
    /// What comes on top of them.
    nanoseconds: u32,
}

impl Moment {
    /// Returns `None` if `nanoseconds` is a whole second or more.
    #[must_use]
    pub fn new(seconds: u64, nanoseconds: u64) -> Option<Self> {
        let nanoseconds = u32::try_from(nanoseconds).ok()?;
        (u64::from(nanoseconds) < BILLION).then_some(Self {
            seconds,
            nanoseconds,
        })
    }

    /// Returns the whole seconds since the start of 1970, without leap seconds.
    #[must_use]
    pub const fn seconds(self) -> u64 {
        self.seconds
    }

    /// Returns the billionths of a second on top of them.
    #[must_use]
    pub const fn nanoseconds(self) -> u32 {
        self.nanoseconds
    }
}

/// The difference between the time of the user and UTC.
///
/// # Examples
/// ```
/// use protocol::clock::Zone;
///
/// let zone = Zone::new(60).unwrap();
/// assert_eq!(zone.minutes(), 60);
/// assert_eq!(Zone::new(-721), None);
/// assert_eq!(Zone::default().minutes(), 0);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Zone(i16);

impl Zone {
    /// What is added to the minutes in a message, so that the number is never negative.
    const ADDED: i16 = 1_440;

    /// Returns `None` if `minutes` is not from -12 to 14 hours.
    #[must_use]
    pub const fn new(minutes: i16) -> Option<Self> {
        match minutes {
            -720..=840 => Some(Self(minutes)),
            _ => None,
        }
    }

    /// Returns the minutes that the user is ahead of UTC.
    #[must_use]
    pub const fn minutes(self) -> i16 {
        self.0
    }

    /// Returns the number that goes into a message.
    fn word(self) -> u64 {
        self.0.saturating_add(Self::ADDED).unsigned_abs().into()
    }

    /// Undoes [`Zone::word`].
    fn from_word(word: u64) -> Option<Self> {
        Self::new(i16::try_from(word).ok()?.checked_sub(Self::ADDED)?)
    }
}

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use protocol::clock::Request;
/// use protocol::{Argument, Error, TypedRequest};
///
/// let mut message = Request::Sleep { milliseconds: 1_500 }.encode();
/// assert_eq!((message.label, message.words), (0xa_0011, [1_500, 0, 0, 0]));
///
/// message.words[0] = 1 << 32;
/// assert_eq!(
///     Request::decode(&message),
///     Err(Error::InvalidArgument(Argument::Word1)),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for date and time.
    Now,
    /// Waits.
    Sleep {
        /// How long.
        milliseconds: u32,
    },
    /// Says where the caller hears of its alarm.
    Listen {
        /// The slot of a capability for a Notification with the Write right.
        notification: SlotName,
    },
    /// Asks for a signal later.
    Alarm {
        /// When. 0 ends the alarm.
        milliseconds: u32,
    },
    /// Asks for the time zone.
    Zone,
    /// Changes the time zone.
    SetZone(Zone),
}

/// What the server answers on success, with one variant for each [`Request`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
    /// Date and time.
    Now(Moment),
    /// The time is over.
    Sleep,
    /// The caller hears of its alarm.
    Listen,
    /// The alarm is set, or gone.
    Alarm,
    /// The time zone.
    Zone(Zone),
    /// The new time zone counts.
    SetZone,
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, word) = match *self {
            Self::Describe => (DESCRIBE, 0),
            Self::Now => (NOW, 0),
            Self::Sleep { milliseconds } => (SLEEP, milliseconds.into()),
            Self::Listen { notification } => {
                return Message::request(NUMBER, LISTEN, [0; 4]).with_capability(notification);
            }
            Self::Alarm { milliseconds } => (ALARM, milliseconds.into()),
            Self::Zone => (ZONE, 0),
            Self::SetZone(zone) => (SET_ZONE, zone.word()),
        };
        Message::request(NUMBER, operation, [word, 0, 0, 0])
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let pause = || {
            let [milliseconds] = message.arguments()?;
            u32::try_from(milliseconds).map_err(|_| Error::InvalidArgument(Argument::Word1))
        };
        Ok(match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Self::Describe
            }
            NOW => {
                let [] = message.arguments()?;
                Self::Now
            }
            SLEEP => Self::Sleep {
                milliseconds: pause()?,
            },
            LISTEN => {
                let [] = message.arguments()?;
                let notification = message.capability;
                let notification =
                    notification.ok_or(Error::InvalidArgument(Argument::Capability))?;
                Self::Listen { notification }
            }
            ALARM => Self::Alarm {
                milliseconds: pause()?,
            },
            ZONE => {
                let [] = message.arguments()?;
                Self::Zone
            }
            SET_ZONE => {
                let [zone] = message.arguments()?;
                let zone = Zone::from_word(zone);
                Self::SetZone(zone.ok_or(Error::InvalidArgument(Argument::Word1))?)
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
            Self::Now(moment) => {
                let nanoseconds = u64::from(moment.nanoseconds);
                Message::success([moment.seconds, nanoseconds, 0, 0])
            }
            Self::Zone(zone) => Message::success([zone.word(), 0, 0, 0]),
            Self::Sleep | Self::Listen | Self::Alarm | Self::SetZone => Message::success([0; 4]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        let done = |answer| message.results().map(|[]| answer);
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Now => {
                let [seconds, nanoseconds] = message.results()?;
                let moment = Moment::new(seconds, nanoseconds).ok_or(Failure::Malformed)?;
                Ok(Self::Now(moment))
            }
            Request::Sleep { .. } => done(Self::Sleep),
            Request::Listen { .. } => done(Self::Listen),
            Request::Alarm { .. } => done(Self::Alarm),
            Request::Zone => {
                let [zone] = message.results()?;
                let zone = Zone::from_word(zone).ok_or(Failure::Malformed)?;
                Ok(Self::Zone(zone))
            }
            Request::SetZone(_) => done(Self::SetZone),
        }
    }
}
