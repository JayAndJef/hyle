//! Printing through the log server, and I/O ports.
//!
//! `xtask` reads the serial port and compares the lines with those that it expects. No
//! program can see them.

use orders::failure;
use protocol::Error;
use protocol::log::{FIRST_PORT, PORT_COUNT};
use protocol::programs::PORTS_SLOT;
use runtime::kernel;
use runtime::log::Log;

use crate::Helper;

/// Prints text, which must work.
pub fn print(text: &str) {
    assert_eq!(Log::new().print(text), Ok(()));
}

/// Has a capability for the last port but two of the serial port, and for no other. Reading
/// it says how far the device is, and changes nothing that the log server needs.
pub fn use_ports() {
    let status = FIRST_PORT + 5;
    assert!(kernel::port_in(PORTS_SLOT, status, 1).is_ok());
    for port in FIRST_PORT..FIRST_PORT + PORT_COUNT {
        if port != status {
            let outside = Err(abi::Error::OutOfRange);
            assert_eq!(kernel::port_in(PORTS_SLOT, port, 1), outside, "{port:#x}");
        }
    }
}

impl Helper {
    /// Prints a line in two parts. Another program prints between them.
    pub fn print_in_parts(&mut self) {
        print("lines: one, ");
        self.fetch();
        print("two\n");
    }

    /// Prints before, during and after a time without a log server.
    pub fn print_around(&mut self) {
        print("restart: before\n");
        self.fetch();
        let lost = Log::new().print("restart: lost\n");
        assert_eq!(lost, Err(failure(Error::NotFound)));
        self.fetch();
        print("restart: after\n");
    }
}
