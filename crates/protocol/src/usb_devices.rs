//! Protocol 15: a driver for USB hands a device to another program, which gives it orders. The
//! server for [sticks](crate::stick) serves it, and so does the one for a stick with `/home`. The
//! drivers `usb` are the clients of both.
//!
//! `docs/spec/usb-devices.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

use abi::SlotName;

use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(15).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(2).unwrap();

/// The name of the service for `/usb`.
pub const SERVICE: &str = "usb-devices";

/// The name of the service that looks for a stick with `/home`.
pub const DISKS_SERVICE: &str = "usb-disks";

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 16;

/// The number of [`Request::Arrived`].
pub const ARRIVED: u16 = 17;

/// The number of [`Request::Gone`].
pub const GONE: u16 = 18;

/// The number of [`Request::Next`].
pub const NEXT: u16 = 19;

/// The number of [`Request::Done`].
pub const DONE: u16 = 20;

/// The number of [`Request::Looked`].
pub const LOOKED: u16 = 21;

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = 16;

/// The most bytes that one order moves. They fill the buffer.
pub const MAX_BYTES: u64 = 65_536;

/// The highest number that a driver can give to a device.
pub const MAX_DEVICE: u64 = (1 << 48) - 1;

/// How many drivers can be clients at once.
pub const MAX_CLIENTS: usize = 8;

/// How many bits of word 3 in the answer to [`Request::Next`] hold the kind of the order.
const KIND_BITS: u32 = 8;

/// What `usb` does for an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Task {
    /// Sends the bytes at the start of the buffer to the device.
    Send {
        /// How many, from 1 to [`MAX_BYTES`].
        bytes: u64,
    },
    /// Receives bytes, and puts them at the start of the buffer. There can be fewer.
    Receive {
        /// How many at most, from 1 to [`MAX_BYTES`].
        bytes: u64,
    },
    /// Resets the part of the device that carries out commands, and clears both endpoints.
    Reset,
    /// Clears the endpoint for sending.
    ClearSending,
    /// Clears the endpoint for receiving.
    ClearReceiving,
    /// Ignores the device until somebody pulls it out. This order needs no
    /// [`Request::Done`].
    Forget,
    /// Gets the device ready anew, and offers it to [`SERVICE`]. From that service itself, it means
    /// the same as [`Task::Forget`]. It needs no [`Request::Done`] either.
    PassOn,
}

impl Task {
    /// Returns how many bytes may move.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        match self {
            Self::Send { bytes } | Self::Receive { bytes } => bytes,
            Self::Reset
            | Self::ClearSending
            | Self::ClearReceiving
            | Self::Forget
            | Self::PassOn => 0,
        }
    }

    /// Returns the number that goes into a message: the kind, and the bytes above it.
    #[must_use]
    pub const fn number(self) -> u64 {
        let kind = match self {
            Self::Send { .. } => 1,
            Self::Receive { .. } => 2,
            Self::Reset => 3,
            Self::ClearSending => 4,
            Self::ClearReceiving => 5,
            Self::Forget => 6,
            Self::PassOn => 7,
        };
        kind | (self.bytes() << KIND_BITS)
    }

    /// Undoes [`Task::number`]. Returns `None` for every number that the protocol forbids.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        let bytes = number >> KIND_BITS;
        let has_bytes = bytes >= 1 && bytes <= MAX_BYTES;
        match number & ((1 << KIND_BITS) - 1) {
            1 if has_bytes => Some(Self::Send { bytes }),
            2 if has_bytes => Some(Self::Receive { bytes }),
            3 if bytes == 0 => Some(Self::Reset),
            4 if bytes == 0 => Some(Self::ClearSending),
            5 if bytes == 0 => Some(Self::ClearReceiving),
            6 if bytes == 0 => Some(Self::Forget),
            7 if bytes == 0 => Some(Self::PassOn),
            _ => None,
        }
    }
}

/// One order of the server for `usb`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Order {
    /// Its number. The numbers grow.
    pub number: NonZeroU64,
    /// The device, by the number that the driver has given it.
    pub device: u64,
    /// What to do.
    pub task: Task,
    /// How many thousandths of a second it may take.
    pub milliseconds: u32,
}

/// How an order has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ending {
    /// It has worked.
    Worked,
    /// The device has refused it. The endpoint stands still.
    Refused,
    /// There were errors on the line. The endpoint stands still.
    LineFailed,
    /// It has taken too long, and `usb` has given it up. The endpoint stands still.
    TookTooLong,
}

impl Ending {
    /// Returns the number that goes into a message.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::Worked => 0,
            Self::Refused => 1,
            Self::LineFailed => 2,
            Self::TookTooLong => 3,
        }
    }

    /// Undoes [`Ending::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        match number {
            0 => Some(Self::Worked),
            1 => Some(Self::Refused),
            2 => Some(Self::LineFailed),
            3 => Some(Self::TookTooLong),
            _ => None,
        }
    }
}

/// Everything that a driver can ask.
///
/// # Examples
/// ```
/// use protocol::TypedRequest;
/// use protocol::usb_devices::{Ending, Request};
///
/// // Steps 1 and 4 of the example in the specification.
/// let arrived = Request::Arrived { device: 1, maker: 0x0781, model: 0x5567 };
/// let message = arrived.encode();
/// assert_eq!((message.label, message.words), (0xf_0011, [1, 0x5567_0781, 0, 0]));
///
/// let done = Request::Done { order: 1, ending: Ending::Worked, bytes: 31 };
/// let message = done.encode();
/// assert_eq!((message.label, message.words), (0xf_0014, [1, 0, 31, 0]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer of the caller.
    Buffer,
    /// Asks for a signal when there is an order.
    Listen {
        /// The slot of a capability for a Notification with the Write right.
        notification: SlotName,
    },
    /// Offers a device.
    Arrived {
        /// The number that the driver has given it, from 1 to [`MAX_DEVICE`].
        device: u64,
        /// Who has made it, as the device says.
        maker: u16,
        /// Which model it is, as the device says.
        model: u16,
    },
    /// Says that a device is not there any more.
    Gone {
        /// Its number. Decoding does not check it, because the server knows all right ones.
        device: u64,
    },
    /// Fetches an order.
    Next,
    /// Says how an order has ended.
    Done {
        /// The number of the order. Decoding does not check it.
        order: u64,
        /// How it has ended.
        ending: Ending,
        /// How many bytes have moved. The server has to check that there are not too many.
        bytes: u64,
    },
    /// Says that everything that was there at the start has been offered. Only for
    /// [`DISKS_SERVICE`].
    Looked,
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
    /// The caller hears of its orders.
    Listen,
    /// The server has looked at the device.
    Arrived {
        /// Whether the server wants it. If not, the driver offers the device to [`SERVICE`], or
        /// ignores it if this is that service.
        is_wanted: bool,
    },
    /// The server has forgotten the device.
    Gone,
    /// The order in progress, if there is one.
    Next(Option<Order>),
    /// The order is over.
    Done,
    /// The server knows that the driver has looked at everything.
    Looked,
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
                device,
                maker,
                model,
            } => {
                let names = u64::from(maker) | (u64::from(model) << 16);
                (ARRIVED, [device, names, 0, 0])
            }
            Self::Gone { device } => (GONE, [device, 0, 0, 0]),
            Self::Next => (NEXT, [0; 4]),
            Self::Done {
                order,
                ending,
                bytes,
            } => (DONE, [order, ending.number(), bytes, 0]),
            Self::Looked => (LOOKED, [0; 4]),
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
                let [device, names] = message.arguments()?;
                if !(1..=MAX_DEVICE).contains(&device) {
                    return Err(wrong(Argument::Word1));
                }
                let names = u32::try_from(names).map_err(|_| wrong(Argument::Word2))?;
                let [maker_low, maker_high, model_low, model_high] = names.to_le_bytes();
                Ok(Self::Arrived {
                    device,
                    maker: u16::from_le_bytes([maker_low, maker_high]),
                    model: u16::from_le_bytes([model_low, model_high]),
                })
            }
            GONE => message.arguments().map(|[device]| Self::Gone { device }),
            NEXT => none(Self::Next),
            DONE => {
                let [order, ending, bytes] = message.arguments()?;
                Ok(Self::Done {
                    order,
                    ending: Ending::from_number(ending).ok_or(wrong(Argument::Word2))?,
                    bytes,
                })
            }
            LOOKED => none(Self::Looked),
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
            Self::Next(Some(order)) => [
                order.number.get(),
                order.device,
                order.task.number(),
                order.milliseconds.into(),
            ],
            Self::Listen | Self::Gone | Self::Next(None) | Self::Done | Self::Looked => [0; 4],
        };
        Message::success(words)
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        let done = |answer| message.results().map(|[]| answer);
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Listen { .. } => done(Self::Listen),
            Request::Arrived { .. } => {
                let is_wanted = match message.results()? {
                    [0] => false,
                    [1] => true,
                    _ => return Err(Failure::Malformed),
                };
                Ok(Self::Arrived { is_wanted })
            }
            Request::Gone { .. } => done(Self::Gone),
            Request::Next => {
                let [number, device, task, milliseconds] = message.results()?;
                let Some(number) = NonZeroU64::new(number) else {
                    return done(Self::Next(None));
                };
                if !(1..=MAX_DEVICE).contains(&device) {
                    return Err(Failure::Malformed);
                }
                let milliseconds = u32::try_from(milliseconds);
                Ok(Self::Next(Some(Order {
                    number,
                    device,
                    task: Task::from_number(task).ok_or(Failure::Malformed)?,
                    milliseconds: milliseconds.map_err(|_| Failure::Malformed)?,
                })))
            }
            Request::Done { .. } => done(Self::Done),
            Request::Looked => done(Self::Looked),
        }
    }
}
