//! Which kind of source each interrupt has, in the words of `docs/design/devices.md`, and
//! the computer that the tests pretend to have.
//!
//! **What the design leaves open** is decided here, and only here: that
//! `Interrupt::new` takes a `u64` and returns an `Option`, and that
//! `Interrupt::number` returns a `u64`.

use kcore::device::{Interrupt, Source};

/// How many interrupts there are: "0 to 176".
pub const INTERRUPTS: u64 = 177;

/// The first number that stands for a message.
pub const FIRST_MESSAGE: u64 = 128;

/// The number of the timer.
pub const TIMER: u64 = 176;

/// Returns the interrupt with this number.
pub fn interrupt(number: u64) -> Interrupt {
    Interrupt::new(number).unwrap()
}

/// What sends an interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire {
    /// The computer has no line for this number.
    Missing,
    /// A line that stays active until its device is served.
    StaysActive,
    /// A line that reports a change.
    Changes,
    Message,
    /// The processor's own timer. No device sends it.
    Timer,
}

impl Wire {
    fn source(self) -> Source {
        match self {
            Self::Missing => Source::Missing,
            Self::StaysActive => Source::StaysActive,
            Self::Changes => Source::Changes,
            Self::Message => Source::Message,
            Self::Timer => Source::Timer,
        }
    }

    pub fn is_line(self) -> bool {
        matches!(self, Self::StaysActive | Self::Changes)
    }
}

impl From<Source> for Wire {
    fn from(source: Source) -> Self {
        match source {
            Source::Missing => Self::Missing,
            Source::StaysActive => Self::StaysActive,
            Source::Changes => Self::Changes,
            Source::Message => Self::Message,
            Source::Timer => Self::Timer,
        }
    }
}

/// The interrupts of QEMU's usual computer: number 0 arrives on line 2, the numbers
/// 5, 9, 10 and 11 stay active, and one controller has 24 lines.
pub fn wire(number: u64) -> Wire {
    match number {
        2 => Wire::Missing,
        5 | 9 | 10 | 11 | 16..=23 => Wire::StaysActive,
        0..=15 => Wire::Changes,
        FIRST_MESSAGE..TIMER => Wire::Message,
        TIMER => Wire::Timer,
        _ => Wire::Missing,
    }
}

/// Returns [`wire`] for every number, as the core is told.
pub fn sources() -> [Source; 177] {
    std::array::from_fn(|number| wire(u64::try_from(number).unwrap()).source())
}
