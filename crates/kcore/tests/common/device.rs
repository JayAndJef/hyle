//! The words of `docs/design/devices.md` in a form that tests can write down and
//! compare: which kind of source an interrupt has, and what is left to do for the
//! `kernel` crate.
//!
//! **What the design leaves open** is decided here, and only here: that
//! `Interrupt::new` takes a `u64` and returns an `Option`, and that
//! `Interrupt::number` returns a `u64`.

use kcore::device::{DeviceWork, Interrupt, PortSize, Source};

/// How many interrupts there are: "0 to 175".
pub const INTERRUPTS: u64 = 176;

/// The first number that stands for a message.
pub const FIRST_MESSAGE: u64 = 128;

/// How many I/O ports there are.
pub const PORTS: u64 = 65_536;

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
}

impl Wire {
    fn source(self) -> Source {
        match self {
            Self::Missing => Source::Missing,
            Self::StaysActive => Source::StaysActive,
            Self::Changes => Source::Changes,
            Self::Message => Source::Message,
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
        FIRST_MESSAGE.. => Wire::Message,
        _ => Wire::Missing,
    }
}

/// Returns [`wire`] for every number, as the core is told.
pub fn sources() -> [Source; 176] {
    std::array::from_fn(|number| wire(u64::try_from(number).unwrap()).source())
}

/// What the `kernel` crate must do after a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// Read from a port.
    In {
        port: u64,
        size: u64,
    },
    /// Write to a port. `value` has only the bits that fit into `size` bytes.
    Out {
        port: u64,
        size: u64,
        value: u64,
    },
    Connect(u64),
    Unmask(u64),
    Mask(u64),
}

/// "Bits of `value` that do not fit into `size` bytes are ignored."
pub fn fitting(value: u64, size: u64) -> u64 {
    value % (1 << (8 * size))
}

/// Returns the number of bytes.
pub fn bytes(size: PortSize) -> u64 {
    match size {
        PortSize::One => 1,
        PortSize::Two => 2,
        PortSize::Four => 4,
    }
}

impl From<DeviceWork> for Work {
    /// AMBIGUOUS: whether the core or the `kernel` crate drops the bits of a value
    /// that do not fit. A program cannot see the difference, so they are dropped here.
    fn from(work: DeviceWork) -> Self {
        match work {
            DeviceWork::PortIn { port, size } => Self::In {
                port: port.into(),
                size: bytes(size),
            },
            DeviceWork::PortOut { port, size, value } => Self::Out {
                port: port.into(),
                size: bytes(size),
                value: fitting(value.into(), bytes(size)),
            },
            DeviceWork::Connect(interrupt) => Self::Connect(interrupt.number()),
            DeviceWork::Unmask(interrupt) => Self::Unmask(interrupt.number()),
            DeviceWork::Mask(interrupt) => Self::Mask(interrupt.number()),
        }
    }
}
