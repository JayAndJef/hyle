//! Signals that programs send to each other, as `docs/spec/copies.md` describes them.

use core::num::NonZeroU64;

/// The number of a signal, from 1 to 64.
///
/// # Examples
/// ```
/// use protocol::programs::Signal;
///
/// assert_eq!(Signal::new(9), Some(Signal::KILL));
/// assert_eq!(Signal::new(0), None);
/// assert_eq!(Signal::new(65), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Signal(u8);

impl Signal {
    /// The last one.
    pub const LAST: u64 = 64;

    /// The one that no program can handle.
    pub const KILL: Self = Self(9);

    /// The one that the root program sends to the creator of a program that has ended. It never
    /// ends a program.
    pub const CHILD: Self = Self(17);

    /// Returns `None` for 0 and for numbers above [`Signal::LAST`].
    #[must_use]
    pub const fn new(number: u64) -> Option<Self> {
        if number == 0 || number > Self::LAST {
            return None;
        }
        #[expect(clippy::as_conversions, reason = "the number is at most 64")]
        Some(Self(number as u8))
    }

    /// Returns the number itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        // `From` is not possible in a constant function.
        #[expect(clippy::as_conversions, reason = "this can hold every number")]
        let number = self.0 as u64;
        number
    }
}

/// A set of signals. Bit `n` - 1 stands for signal `n`.
///
/// # Examples
/// ```
/// use protocol::programs::{Signal, SignalSet};
///
/// let set = SignalSet::EMPTY.with(Signal::CHILD).with(Signal::KILL);
/// assert_eq!(set, SignalSet(0x1_0100));
/// assert_eq!(set.lowest(), Some(Signal::KILL));
/// assert_eq!(set.without(Signal::KILL).lowest(), Some(Signal::CHILD));
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SignalSet(pub u64);

impl SignalSet {
    /// Has no signal in it.
    pub const EMPTY: Self = Self(0);

    /// Returns the set with only this signal.
    #[must_use]
    pub fn of(signal: Signal) -> Self {
        // Signal 64 goes around once, and then has the highest bit.
        Self(1_u64.rotate_left(u32::from(signal.0)).rotate_right(1))
    }

    /// Returns whether a signal is in it.
    #[must_use]
    pub fn has(self, signal: Signal) -> bool {
        self.0 & Self::of(signal).0 != 0
    }

    /// Returns the set with this signal added.
    #[must_use]
    pub fn with(self, signal: Signal) -> Self {
        Self(self.0 | Self::of(signal).0)
    }

    /// Returns the set without this signal.
    #[must_use]
    pub fn without(self, signal: Signal) -> Self {
        Self(self.0 & !Self::of(signal).0)
    }

    /// Returns what is in both sets.
    #[must_use]
    pub const fn common(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Returns what is in this set, but not in the other one.
    #[must_use]
    pub const fn minus(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Returns the signal with the lowest number, if there is one.
    #[must_use]
    pub fn lowest(self) -> Option<Signal> {
        let bit = NonZeroU64::new(self.0)?.trailing_zeros();
        Signal::new(u64::from(bit).checked_add(1)?)
    }
}

/// Who gets a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Recipients {
    /// The program with this number.
    Program(u64),
    /// All others in the group with this number.
    Group(u64),
    /// All others in the pot of the caller.
    Pot,
}
