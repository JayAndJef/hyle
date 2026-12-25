//! Who has sent a message.

use core::num::NonZeroU64;

/// Where the number of the Thread starts in a badge.
const THREAD_SHIFT: u32 = 48;

/// The bit of a badge that marks a fault.
const FAULT: u64 = 1 << 63;

/// The number that the root program gives to a program. No two programs ever have the
/// same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProgramNumber(NonZeroU64);

impl ProgramNumber {
    /// The number of `init`, the first program that the root program starts.
    pub const INIT: Self = Self(NonZeroU64::MIN);

    /// The highest number, because a badge has 48 bits for it.
    pub const MAX: u64 = (1 << THREAD_SHIFT) - 1;

    /// Returns `None` for 0 and for numbers above [`ProgramNumber::MAX`].
    #[must_use]
    pub const fn new(number: u64) -> Option<Self> {
        match NonZeroU64::new(number) {
            Some(positive) if number <= Self::MAX => Some(Self(positive)),
            _ => None,
        }
    }

    /// Returns the number itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// The number of a Thread in its program, from 0 to 32,767.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThreadNumber(u16);

impl ThreadNumber {
    /// The highest number, because a badge has 15 bits for it.
    pub const MAX: u16 = 0x7fff;

    /// Returns `None` for numbers above [`ThreadNumber::MAX`].
    #[must_use]
    pub const fn new(number: u16) -> Option<Self> {
        if number <= Self::MAX {
            Some(Self(number))
        } else {
            None
        }
    }

    /// Returns the number itself.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

/// What the badge of a message says. The kernel adds it, so no client can fake it.
///
/// # Examples
/// ```
/// use protocol::{Badge, ProgramNumber, ThreadNumber};
///
/// let program = ProgramNumber::new(12).unwrap();
/// assert_eq!(Badge::from_raw(12), Some(Badge::Request(program)));
///
/// let fault = Badge::Fault { program, thread: ThreadNumber::default() };
/// assert_eq!(fault.raw(), 0x8000_0000_0000_000c);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    /// This program has sent the message, or one to which it has lent its capability.
    Request(ProgramNumber),
    /// A Thread has caused a fault. Only the root program gets such a badge.
    Fault {
        /// The program to which the Thread belongs.
        program: ProgramNumber,
        /// The number of the Thread. 0 as long as a program has only one.
        thread: ThreadNumber,
    },
}

impl Badge {
    /// Reads the badge of a message. Returns `None` for one that the root program never
    /// gives out: with program number 0, or with the number of a Thread but no fault.
    #[must_use]
    pub fn from_raw(raw: u64) -> Option<Self> {
        let program = ProgramNumber::new(raw & ProgramNumber::MAX)?;
        let thread = u16::try_from((raw & !FAULT) >> THREAD_SHIFT).ok()?;
        let thread = ThreadNumber::new(thread)?;
        if raw & FAULT != 0 {
            Some(Self::Fault { program, thread })
        } else if thread == ThreadNumber::default() {
            Some(Self::Request(program))
        } else {
            None
        }
    }

    /// Returns the number that the capability carries.
    #[must_use]
    pub fn raw(self) -> u64 {
        match self {
            Self::Request(program) => program.get(),
            Self::Fault { program, thread } => {
                FAULT | (u64::from(thread.get()) << THREAD_SHIFT) | program.get()
            }
        }
    }
}
