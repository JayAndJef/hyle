//! I/O ports. See `docs/spec/devices.md`, "Ports", and `docs/spec/syscalls.md`,
//! "port_in and port_out".

use abi::Error;

use super::driver::{driver_scene, name, narrow, port_in, port_out};
use super::scene::{ENDPOINT, SPARE, result};
use crate::common::device::Work;
use crate::common::{Demand, INTERRUPTS, Os, PORT_IN, PORTS, SMALL, check_devices};

/// Reads and writes at a port, and expects that both reach the hardware or that both
/// fail with `OutOfRange`.
#[track_caller]
fn reaches(os: &mut Os, slot: u64, port: u64, size: u64, allowed: bool) {
    let expected = |work| {
        if allowed {
            Ok(work)
        } else {
            Err(Error::OutOfRange)
        }
    };
    let read = port_in(os, slot, port, size);
    assert_eq!(read, expected(Work::In { port, size }), "{port:#x}, {size}");
    let value = 0x89;
    let written = port_out(os, slot, port, size, value);
    let work = Work::Out { port, size, value };
    assert_eq!(written, expected(work), "{port:#x}, {size}");
}

/// "all of the `size` ports from `port` on are in its range", for each size at both ends
/// of a range. The serial port has the ports 0x3f8 to 0x3ff.
#[test]
fn every_port_of_an_access_is_in_the_range() {
    check_devices(|os| {
        driver_scene(os);
        let (first, count) = (0x3f8, 8);
        assert_eq!(narrow(os, PORTS, SPARE, first, count), Ok(()));
        for size in [1, 2, 4] {
            reaches(os, SPARE, first, size, true);
            reaches(os, SPARE, first + 1, size, true);
            reaches(os, SPARE, first + count - size, size, true);
            for port in [
                first - 1,
                first - size,
                first + count - size + 1,
                first + count,
                0,
                // The lower 16 bits are right.
                first | 1 << 16,
                first | 1 << 32,
            ] {
                reaches(os, SPARE, port, size, false);
            }
        }
        // A range that is smaller than the access.
        assert_eq!(narrow(os, SPARE, SPARE + 1, 0x3fa, 1), Ok(()));
        assert_eq!(narrow(os, SPARE, SPARE + 2, 0x3fa, 3), Ok(()));
        for (slot, size, allowed) in [
            (SPARE + 1, 1, true),
            (SPARE + 1, 2, false),
            (SPARE + 1, 4, false),
            (SPARE + 2, 2, true),
            (SPARE + 2, 4, false),
        ] {
            reaches(os, slot, 0x3fa, size, allowed);
        }
    });
}

/// The same at both ends of all ports, with sums that do not fit into 16 or 64 bits.
#[test]
fn the_last_port_is_65535() {
    check_devices(|os| {
        driver_scene(os);
        for size in [1, 2, 4] {
            reaches(os, PORTS, 0, size, true);
            reaches(os, PORTS, 65_536 - size, size, true);
            for port in [
                65_536 - size + 1,
                65_536,
                1 << 32,
                u64::MAX,
                u64::MAX - size + 1,
                u64::MAX - size,
                1 << 63,
            ] {
                reaches(os, PORTS, port, size, false);
            }
        }
    });
}

/// "Bits of `value` that do not fit into `size` bytes are ignored."
#[test]
fn a_value_is_cut_to_its_size() {
    check_devices(|os| {
        driver_scene(os);
        let port = 0x40;
        for (size, value) in [(1, 0x88), (2, 0x7788), (4, 0x5566_7788)] {
            let written = port_out(os, PORTS, port, size, 0x1122_3344_5566_7788);
            assert_eq!(written, Ok(Work::Out { port, size, value }));
            let written = port_out(os, PORTS, port, size, !0 << (8 * size));
            let work = Work::Out {
                port,
                size,
                value: 0,
            };
            assert_eq!(written, Ok(work));
        }
    });
}

/// abi.md: "`port_in` [returns] the value that it has read" in `rdi`, where `wait`
/// returns its bits. "`port_in` returns a number whose upper bits are 0."
#[test]
fn port_in_returns_what_was_read() {
    check_devices(|os| {
        let [server, _, _] = driver_scene(os);
        let place = os.layout.machine.registers.badge;
        for value in [0, 0xff, 0x8000_0001, u32::MAX] {
            assert!(port_in(os, PORTS, 0x60, 4).is_ok());
            let before = os.thread(server).registers;
            os.set_port_value(value);
            let mut expected = before;
            expected[place] = value.into();
            assert_eq!(os.thread(server).registers, expected);
            assert_eq!(result(os, server), Ok(()));
        }
        // `port_out` returns no number.
        assert!(port_out(os, PORTS, 0x60, 4, 1).is_ok());
        assert_eq!(result(os, server), Ok(()));
    });
}

/// Only 1, 2 and 4 bytes. This is about a number, so it comes before everything about
/// slots.
#[test]
fn the_port_calls_check_in_order() {
    check_devices(|os| {
        driver_scene(os);
        for size in [0, 3, 5, 8, 1 << 32 | 1, 1 << 8 | 1, u64::MAX] {
            // 128 does not exist, 50 is empty, 65,536 is no port.
            for ports in [128, 50, ENDPOINT, PORTS, name(50, 1)] {
                let read = port_in(os, ports, 65_536, size);
                assert_eq!(read, Err(Error::InvalidSize));
                let written = port_out(os, ports, 65_536, size, 1);
                assert_eq!(written, Err(Error::InvalidSize));
            }
        }
        for (slot, error) in [
            (128, Error::InvalidSlot),
            (0, Error::InvalidSlot),
            (name(50, 128), Error::EmptySlot),
            (name(ENDPOINT, 128), Error::WrongKind),
            (50, Error::EmptySlot),
            (INTERRUPTS, Error::WrongKind),
            (SMALL, Error::WrongKind),
            (PORTS, Error::OutOfRange),
        ] {
            assert_eq!(port_in(os, slot, 65_536, 1), Err(error));
            assert_eq!(port_out(os, slot, 65_536, 1, 1), Err(error));
        }
    });
}

/// "If the call fails, only `rax` changes", so the kernel must not store a value.
#[test]
fn a_refused_access_reads_nothing() {
    check_devices(|os| {
        let [server, _, _] = driver_scene(os);
        let refused = Demand {
            number: PORT_IN,
            arguments: [PORTS, 65_536, 1, 0],
        };
        let (failed, work) = os.demand(&refused);
        assert_eq!((failed, work), (Err(Error::OutOfRange), None));
        let format = &os.layout.machine.registers;
        let registers = os.thread(server).registers;
        assert_eq!(registers[format.arguments[0]], PORTS);
        assert_eq!(registers[format.arguments[1]], 65_536);
    });
}

/// The end of the example: "`port_out(0:20, 0x44, 1, 0)` fails with `OutOfRange`."
#[test]
fn the_timer_has_four_ports() {
    check_devices(|os| {
        driver_scene(os);
        assert_eq!(narrow(os, PORTS, SPARE, 0x40, 4), Ok(()));
        for (port, value) in [(0x43, 0x34), (0x40, 0x9c), (0x40, 0x2e)] {
            let size = 1;
            let written = port_out(os, SPARE, port, size, value);
            assert_eq!(written, Ok(Work::Out { port, size, value }));
        }
        let refused = port_out(os, SPARE, 0x44, 1, 0);
        assert_eq!(refused, Err(Error::OutOfRange));
    });
}
