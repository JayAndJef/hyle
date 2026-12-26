//! The arguments of requests that can hold only what the page allows.

use crate::memory::{MAP_END, PAGE_SIZE, Range};

use super::MAX_FILL_PAGES;

/// The priority of a program, from 0 to 62.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Priority(u64);

impl Priority {
    /// The highest number, because a server needs a higher priority than its clients. The
    /// root program itself has [`ROOT_PRIORITY`](super::ROOT_PRIORITY).
    pub const MAX: u64 = 62;

    /// The priority of `init`, which is the highest one.
    pub const INIT: Self = Self(Self::MAX);

    /// Returns `None` for numbers above [`Priority::MAX`].
    #[must_use]
    pub const fn new(priority: u64) -> Option<Self> {
        if priority <= Self::MAX {
            Some(Self(priority))
        } else {
            None
        }
    }

    /// Returns the number itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// I/O ports in a row, at least one.
///
/// # Examples
/// ```
/// use protocol::programs::PortRange;
///
/// // The first serial port.
/// let ports = PortRange::new(0x3f8, 8).unwrap();
/// assert_eq!((ports.first(), ports.count()), (0x3f8, 8));
///
/// assert_eq!(PortRange::new(0xffff, 2), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PortRange {
    /// The first one.
    first: u64,
    /// How many there are.
    count: u64,
}

impl PortRange {
    /// The last port of a computer.
    pub const LAST: u64 = 0xffff;

    /// Returns `None` if `count` is 0, or if the range goes beyond [`PortRange::LAST`].
    #[must_use]
    pub const fn new(first: u64, count: u64) -> Option<Self> {
        match first.checked_add(count) {
            Some(end) if count > 0 && end <= Self::LAST + 1 => Some(Self { first, count }),
            _ => None,
        }
    }

    /// Returns the first port.
    #[must_use]
    pub const fn first(self) -> u64 {
        self.first
    }

    /// Returns how many ports there are.
    #[must_use]
    pub const fn count(self) -> u64 {
        self.count
    }
}

/// The number of an interrupt, from 0 to 176.
///
/// `docs/spec/devices.md` says what each one stands for. Some do not exist on a computer. Only
/// the kernel knows which, and `bind` then fails.
///
/// # Examples
/// ```
/// use protocol::programs::Interrupt;
///
/// // The keyboard.
/// assert_eq!(Interrupt::new(1).unwrap().get(), 1);
/// assert_eq!(Interrupt::new(177), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Interrupt(u64);

impl Interrupt {
    /// The last interrupt of a computer.
    pub const LAST: u64 = 176;

    /// Returns `None` for numbers above [`Interrupt::LAST`].
    #[must_use]
    pub const fn new(number: u64) -> Option<Self> {
        if number <= Self::LAST {
            Some(Self(number))
        } else {
            None
        }
    }

    /// Returns the number itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The number of an [`Interrupt`] that a device can send as a message, from 128 to 175.
///
/// # Examples
/// ```
/// use protocol::programs::{Interrupt, MessageInterrupt};
///
/// let interrupt = |number| Interrupt::new(number).unwrap();
/// assert_eq!(MessageInterrupt::new(interrupt(128)).unwrap().get(), interrupt(128));
/// // The keyboard, and the timer.
/// assert_eq!(MessageInterrupt::new(interrupt(1)), None);
/// assert_eq!(MessageInterrupt::new(interrupt(176)), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageInterrupt(Interrupt);

impl MessageInterrupt {
    /// The first of them.
    pub const FIRST: u64 = 128;

    /// The last of them.
    pub const LAST: u64 = 175;

    /// Returns `None` for an interrupt that comes in another way.
    #[must_use]
    pub const fn new(interrupt: Interrupt) -> Option<Self> {
        if interrupt.get() >= Self::FIRST && interrupt.get() <= Self::LAST {
            Some(Self(interrupt))
        } else {
            None
        }
    }

    /// Returns the interrupt itself.
    #[must_use]
    pub const fn get(self) -> Interrupt {
        self.0
    }
}

/// How much of the processor's time a share has, in thousandths: from 1 to 1,000.
///
/// # Examples
/// ```
/// use protocol::programs::Amount;
///
/// // An eighth.
/// assert_eq!(Amount::new(125).unwrap().get(), 125);
/// assert_eq!(Amount::new(0), None);
/// assert_eq!(Amount::new(1001), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Amount(u64);

impl Amount {
    /// The whole time.
    pub const MAX: u64 = 1000;

    /// Returns `None` for 0, and for numbers above [`Amount::MAX`].
    #[must_use]
    pub const fn new(amount: u64) -> Option<Self> {
        if amount > 0 && amount <= Self::MAX {
            Some(Self(amount))
        } else {
            None
        }
    }

    /// Returns the number itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A [`Range`] of at most [`MAX_FILL_PAGES`] Pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FillRange(Range);

impl FillRange {
    /// Returns `None` if the range has too many Pages for one request.
    #[must_use]
    pub const fn new(range: Range) -> Option<Self> {
        if range.pages().get() <= MAX_FILL_PAGES {
            Some(Self(range))
        } else {
            None
        }
    }

    /// Returns the range itself.
    #[must_use]
    pub const fn get(self) -> Range {
        self.0
    }
}

/// The address from which [`Request::Fill`](super::Request::Fill) copies: any multiple of
/// 4,096.
///
/// It can lie outside the memory of every program, also so high that the end of the Pages
/// is no number of 64 bits. The server answers `NotFound` then.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceAddress(u64);

impl SourceAddress {
    /// Returns `None` if `address` is no multiple of 4,096.
    #[must_use]
    pub const fn new(address: u64) -> Option<Self> {
        if address.is_multiple_of(PAGE_SIZE) {
            Some(Self(address))
        } else {
            None
        }
    }

    /// Returns the address itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The address of the first instruction of a program: any one below [`MAP_END`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StartAddress(u64);

impl StartAddress {
    /// Returns `None` for [`MAP_END`] and above.
    #[must_use]
    pub const fn new(address: u64) -> Option<Self> {
        if address < MAP_END {
            Some(Self(address))
        } else {
            None
        }
    }

    /// Returns the address itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// What a program may do with the name of a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Permission {
    /// Connect to it.
    Connect,
    /// Offer it.
    Offer,
    /// Both.
    ConnectAndOffer,
}

impl Permission {
    /// Returns the number that goes into a message, called `what` in the specification.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::Connect => 1,
            Self::Offer => 2,
            Self::ConnectAndOffer => 3,
        }
    }

    /// Undoes [`Permission::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        Some(match number {
            1 => Self::Connect,
            2 => Self::Offer,
            3 => Self::ConnectAndOffer,
            _ => return None,
        })
    }
}

/// The kinds of kernel objects that a program can get.
///
/// Their numbers belong to this protocol. The kernel numbers its object types in another
/// way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectKind {
    /// A record of signals.
    Notification,
    /// A record of who waits for an answer.
    Reply,
}

impl ObjectKind {
    /// Returns the number that goes into a message.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::Notification => 2,
            Self::Reply => 3,
        }
    }

    /// Undoes [`ObjectKind::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        Some(match number {
            2 => Self::Notification,
            3 => Self::Reply,
            _ => return None,
        })
    }
}
