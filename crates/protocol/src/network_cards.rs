//! Protocol 18: the driver of a network card hands over packets in both directions. The server
//! `net` serves it, and the driver is its client.
//!
//! `docs/spec/network-cards.md` specifies it. The buffer has [`PLACES`] places with
//! [`PLACE_SIZE`] bytes each. The driver writes to those before [`FIRST_TO_SEND`], and the server
//! to the others.

use core::fmt;
use core::num::{NonZeroU16, NonZeroU64};

use abi::SlotName;

use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(18).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::MIN;

/// The name of the service.
pub const SERVICE: &str = "network-cards";

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 16;

/// The number of [`Request::Arrived`].
pub const ARRIVED: u16 = 17;

/// The number of [`Request::Gone`].
pub const GONE: u16 = 18;

/// The number of [`Request::Cable`].
pub const CABLE: u16 = 19;

/// The number of [`Request::Exchange`].
pub const EXCHANGE: u16 = 20;

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = 64;

/// How many places the buffer has: [`MOST_PACKETS`] for each direction.
pub const PLACES: u64 = 128;

/// The first place with a packet to send. The first packet that has arrived is at place 0.
pub const FIRST_TO_SEND: u64 = 64;

/// The most packets for each direction in one [`Request::Exchange`].
pub const MOST_PACKETS: u64 = 64;

/// How many bytes a place has.
pub const PLACE_SIZE: u64 = 2_048;

/// Where the packet begins in its place. The length is in the first 2 bytes of the place, with
/// the lower one first.
pub const PACKET_START: u64 = 16;

/// How many bytes a packet has at least.
pub const MIN_PACKET: usize = 14;

/// How many bytes a packet has at most.
pub const MAX_PACKET: usize = 1_514;

/// The lowest size that a network can name for its largest packet. The highest one is
/// [`MAX_PACKET`].
pub const MIN_LARGEST: u64 = 590;

/// The highest size of that kind.
const MAX_LARGEST: u64 = 1_514;

/// How many drivers can be clients at once.
pub const MAX_CLIENTS: usize = 4;

/// The number that the maker of a card has given it: 6 bytes, of which the first one is the
/// highest. It is not 0, and no number for groups.
///
/// # Examples
/// ```
/// use protocol::network_cards::CardNumber;
///
/// let card = CardNumber::new(0x5254_0012_3456).unwrap();
/// assert_eq!(card.bytes(), [0x52, 0x54, 0, 0x12, 0x34, 0x56]);
/// assert_eq!(CardNumber::from_bytes(card.bytes()), Some(card));
/// assert_eq!(card.to_string(), "52:54:00:12:34:56");
///
/// // The lowest bit of the first byte is for groups.
/// assert_eq!(CardNumber::new(0x5354_0012_3456), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CardNumber(u64);

impl CardNumber {
    /// Returns `None` if no card can have this number.
    #[must_use]
    pub const fn new(number: u64) -> Option<Self> {
        let is_group = number & (1 << 40) != 0;
        if number == 0 || number >= 1 << 48 || is_group {
            None
        } else {
            Some(Self(number))
        }
    }

    /// Returns the number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Reads the number from its bytes, as they are in a packet. Returns `None` if no card can
    /// have it.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 6]) -> Option<Self> {
        let [first, second, third, fourth, fifth, sixth] = bytes;
        let bytes = [0, 0, first, second, third, fourth, fifth, sixth];
        Self::new(u64::from_be_bytes(bytes))
    }

    /// Returns its bytes, as they are in a packet.
    #[must_use]
    pub const fn bytes(self) -> [u8; 6] {
        let [_, _, bytes @ ..] = self.0.to_be_bytes();
        bytes
    }
}

impl fmt::Display for CardNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [first, second, third, fourth, fifth, sixth] = self.bytes();
        write!(
            f,
            "{first:02x}:{second:02x}:{third:02x}:{fourth:02x}:{fifth:02x}:{sixth:02x}"
        )
    }
}

/// Everything that a driver can ask.
///
/// # Examples
/// ```
/// use protocol::TypedRequest;
/// use protocol::network_cards::{CardNumber, Request};
///
/// // Steps 1 and 4 of the example in the specification.
/// let card = CardNumber::new(0x5254_0012_3456).unwrap();
/// let arrived = Request::Arrived { card, has_cable: true, largest: 1514 };
/// let message = arrived.encode();
/// assert_eq!((message.label, message.words), (0x12_0011, [0x5254_0012_3456, 1, 1514, 0]));
///
/// let message = Request::Exchange { arrived: 1, room: 64 }.encode();
/// assert_eq!((message.label, message.words), (0x12_0014, [1, 64, 0, 0]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer of the caller.
    Buffer,
    /// Asks for a signal when there are packets to send.
    Listen {
        /// The slot of a capability for a Notification with the Write right.
        notification: SlotName,
    },
    /// Offers a card.
    Arrived {
        /// The number of the card.
        card: CardNumber,
        /// Whether the cable is plugged in.
        has_cable: bool,
        /// The size of the largest packet that this network takes, from [`MIN_LARGEST`] to
        /// [`MAX_PACKET`].
        largest: u64,
    },
    /// Says that the card is not there any more.
    Gone,
    /// Says whether the cable is plugged in.
    Cable {
        /// Whether it is.
        has_cable: bool,
    },
    /// Hands over packets in both directions.
    Exchange {
        /// How many packets have arrived, up to [`MOST_PACKETS`]. They are at the places from 0
        /// on.
        arrived: u64,
        /// How many packets the driver can send now, up to [`MOST_PACKETS`].
        room: u64,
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
    /// The buffer of the caller.
    Buffer(Buffer),
    /// The caller hears of packets to send.
    Listen,
    /// The server has looked at the card.
    Arrived {
        /// Whether the server wants it. If not, the driver can offer it again after a second.
        is_wanted: bool,
    },
    /// The server has forgotten the card.
    Gone,
    /// The server knows it.
    Cable,
    /// The server has copied the packets that have arrived.
    Exchange {
        /// How many packets there are to send, and not more than there is room for. They are at
        /// the places from [`FIRST_TO_SEND`] on, until the next [`Request::Exchange`].
        count: u64,
        /// Whether there are more.
        has_more: bool,
    },
}

/// Reads a word that is 1 for yes and 0 for no.
const fn flag(word: u64) -> Option<bool> {
    match word {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Listen { notification } => {
                return Message::request(NUMBER, LISTEN, [0; 4]).with_capability(notification);
            }
            Self::Arrived {
                card,
                has_cable,
                largest,
            } => (ARRIVED, [card.get(), u64::from(has_cable), largest, 0]),
            Self::Gone => (GONE, [0; 4]),
            Self::Cable { has_cable } => (CABLE, [u64::from(has_cable), 0, 0, 0]),
            Self::Exchange { arrived, room } => (EXCHANGE, [arrived, room, 0, 0]),
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let none = |request| message.arguments().map(|[]| request);
        let wrong = Error::InvalidArgument;
        match message.operation(NUMBER)? {
            DESCRIBE => none(Self::Describe),
            BUFFER => none(Self::Buffer),
            LISTEN => {
                let [] = message.arguments()?;
                let notification = message.capability;
                let notification = notification.ok_or(wrong(Argument::Capability))?;
                Ok(Self::Listen { notification })
            }
            ARRIVED => {
                let [card, has_cable, largest] = message.arguments()?;
                let card = CardNumber::new(card).ok_or(wrong(Argument::Word1))?;
                let has_cable = flag(has_cable).ok_or(wrong(Argument::Word2))?;
                if !(MIN_LARGEST..=MAX_LARGEST).contains(&largest) {
                    return Err(wrong(Argument::Word3));
                }
                Ok(Self::Arrived {
                    card,
                    has_cable,
                    largest,
                })
            }
            GONE => none(Self::Gone),
            CABLE => {
                let [has_cable] = message.arguments()?;
                let has_cable = flag(has_cable).ok_or(wrong(Argument::Word1))?;
                Ok(Self::Cable { has_cable })
            }
            EXCHANGE => {
                let [arrived, room] = message.arguments()?;
                if arrived > MOST_PACKETS {
                    return Err(wrong(Argument::Word1));
                }
                if room > MOST_PACKETS {
                    return Err(wrong(Argument::Word2));
                }
                Ok(Self::Exchange { arrived, room })
            }
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        let words = match *self {
            Self::Describe { version } => {
                return Description {
                    protocol: NUMBER,
                    version,
                }
                .encode();
            }
            Self::Buffer(buffer) => return buffer.encode(),
            Self::Arrived { is_wanted } => [u64::from(is_wanted), 0, 0, 0],
            Self::Exchange { count, has_more } => [count, u64::from(has_more), 0, 0],
            Self::Listen | Self::Gone | Self::Cable => [0; 4],
        };
        Message::success(words)
    }

    /// An answer with more packets than the driver has room for is [`Failure::Malformed`].
    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        let done = |answer| message.results().map(|[]| answer);
        match *request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Listen { .. } => done(Self::Listen),
            Request::Arrived { .. } => {
                let [is_wanted] = message.results()?;
                let is_wanted = flag(is_wanted).ok_or(Failure::Malformed)?;
                Ok(Self::Arrived { is_wanted })
            }
            Request::Gone => done(Self::Gone),
            Request::Cable { .. } => done(Self::Cable),
            Request::Exchange { room, .. } => {
                let [count, has_more] = message.results()?;
                let has_more = flag(has_more).ok_or(Failure::Malformed)?;
                let is_right = count <= room;
                is_right
                    .then_some(Self::Exchange { count, has_more })
                    .ok_or(Failure::Malformed)
            }
        }
    }
}
