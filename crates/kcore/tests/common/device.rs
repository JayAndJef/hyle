//! What is left to do for the `kernel` crate after a call, in a form that tests can write
//! down and compare.

use kcore::device::{DeviceWork, PortSize};

/// How many I/O ports there are.
pub const PORTS: u64 = 65_536;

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
