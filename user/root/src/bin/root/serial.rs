//! Text on the serial port. The root program writes to it directly, so that it also works in
//! a kernel without the calls for tests.

use core::fmt;

use abi::{BootInfo, SlotName};
use runtime::kernel;

/// The capability for all ports.
const PORTS: SlotName = SlotName::own(BootInfo::PORTS);
/// The port that takes the bytes to send. The kernel has set up the device.
const DATA: u64 = 0x3f8;
/// The port that says how far it is.
const STATUS: u64 = 0x3fd;
/// The bit of [`STATUS`] that says that the device can take a byte.
const CAN_TAKE: u64 = 1 << 5;
/// How often it is asked before the rest of a text is lost. While it is asked, no program
/// can run. A byte takes 87 millionths of a second, and a call less than one.
const TRIES: u32 = 100_000;

/// The serial port, for use with `write!`.
pub struct Serial;

impl fmt::Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut tries = 0..TRIES;
        for byte in text.bytes() {
            let can_take = |_| {
                let status = kernel::port_in(PORTS, STATUS, 1);
                status.is_ok_and(|status| status & CAN_TAKE != 0)
            };
            if !tries.any(can_take) {
                break;
            }
            // There is nobody who could be told that it has failed.
            let _ = kernel::port_out(PORTS, DATA, 1, u64::from(byte));
        }
        Ok(())
    }
}

/// Prints a line.
macro_rules! say {
    ($($text:tt)*) => {{
        use core::fmt::Write as _;
        // `Serial` never returns an error.
        let _ = writeln!($crate::serial::Serial, $($text)*);
    }};
}
pub(crate) use say;
