//! What the tests of interrupts, ports and device memory share: short names for the
//! calls, which the current Thread makes.
//!
//! Slots are given as a program names them, so 5 is `0:5`.

use abi::Error;

use super::object_in;
use super::scene::{run, scene};
use crate::common::device::Work;
use crate::common::model::{Capability, SLOT};
use crate::common::{
    ACKNOWLEDGE, BIND, CONNECTIONS, Demand, MESSAGE_OF, NARROW, Os, PLACES, PORT_IN, PORT_OUT,
    SET_TIMER,
};

/// Numbers for each kind of source, from `wire` in `common/wires.rs`.
pub(super) const KEYBOARD: u64 = 1;
pub(super) const SERIAL: u64 = 4;
/// Lines that stay active until their device is served.
pub(super) const NETWORK: u64 = 10;
pub(super) const DISC: u64 = 20;
/// A message.
pub(super) const MESSAGE: u64 = 130;
/// The computer has no lines with these numbers.
pub(super) const MISSING: [u64; 3] = [2, 24, 127];

/// Makes the objects of `scene`, and lets the first Thread run. Returns the addresses
/// of the three Threads.
pub(super) fn driver_scene(os: &mut Os) -> [u64; 3] {
    let threads = scene(os);
    run(os, threads[0]);
    threads
}

/// `narrow(source, target, first, count)`
#[track_caller]
pub(super) fn narrow(
    os: &mut Os,
    source: u64,
    target: u64,
    first: u64,
    count: u64,
) -> Result<(), Error> {
    let (result, work) = os.demand(&Demand {
        number: NARROW,
        arguments: [source, target, first, count],
    });
    assert_eq!(work, None);
    result
}

/// `bind(interrupts, number, notification)`
pub(super) fn bind(
    os: &mut Os,
    interrupts: u64,
    number: u64,
    notification: u64,
) -> Result<Option<Work>, Error> {
    let (result, work) = os.demand(&Demand {
        number: BIND,
        arguments: [interrupts, number, notification, 0xbad],
    });
    result.map(|()| work)
}

/// `acknowledge(interrupts, number)`
pub(super) fn acknowledge(
    os: &mut Os,
    interrupts: u64,
    number: u64,
) -> Result<Option<Work>, Error> {
    let (result, work) = os.demand(&Demand {
        number: ACKNOWLEDGE,
        arguments: [interrupts, number, 0xbad, 0xbad],
    });
    result.map(|()| work)
}

/// `message_of(interrupts, number, devices, place)` for some device. Returns the address and
/// the value, from the registers where the badge and the label of a message go.
pub(super) fn message_of(os: &mut Os, interrupts: u64, number: u64) -> Result<(u64, u64), Error> {
    message_for(os, interrupts, number, PLACES, 24)
}

/// The same with all arguments.
pub(super) fn message_for(
    os: &mut Os,
    interrupts: u64,
    number: u64,
    devices: u64,
    place: u64,
) -> Result<(u64, u64), Error> {
    let (result, work) = os.demand(&Demand {
        number: MESSAGE_OF,
        arguments: [interrupts, number, devices, place],
    });
    assert_eq!(work, None);
    result.map(|()| {
        let format = &os.layout.machine.registers;
        let registers = os.thread(os.current().unwrap()).registers;
        (registers[format.badge], registers[format.label])
    })
}

/// `set_timer(interrupts, number, nanoseconds)`. Returns the time since boot, from the register
/// where the badge of a message goes.
pub(super) fn set_timer(
    os: &mut Os,
    interrupts: u64,
    number: u64,
    nanoseconds: u64,
) -> Result<u64, Error> {
    let (result, work) = os.demand(&Demand {
        number: SET_TIMER,
        arguments: [interrupts, number, nanoseconds, 0xbad],
    });
    assert_eq!(work, None);
    result.map(|()| {
        let place = os.layout.machine.registers.badge;
        os.thread(os.current().unwrap()).registers[place]
    })
}

/// `port_in(ports, port, size)`
pub(super) fn port_in(os: &mut Os, ports: u64, port: u64, size: u64) -> Result<Work, Error> {
    let (result, work) = os.demand(&Demand {
        number: PORT_IN,
        arguments: [ports, port, size, 0xbad],
    });
    result.map(|()| work.unwrap())
}

/// `port_out(ports, port, size, value)`
pub(super) fn port_out(
    os: &mut Os,
    ports: u64,
    port: u64,
    size: u64,
    value: u64,
) -> Result<Work, Error> {
    let (result, work) = os.demand(&Demand {
        number: PORT_OUT,
        arguments: [ports, port, size, value],
    });
    result.map(|()| work.unwrap())
}

/// Connects an interrupt, which must succeed.
#[track_caller]
pub(super) fn connect(os: &mut Os, number: u64, notification: u64) {
    let work = (number < 128).then_some(Work::Connect(number));
    let bound = bind(os, crate::common::INTERRUPTS, number, notification);
    assert_eq!(bound, Ok(work));
}

/// "Interrupt `n` has slot `n + 2`" of the kernel's table.
pub(super) fn connection_slot(number: u64) -> u64 {
    CONNECTIONS + (number + 2) * SLOT
}

/// Returns the capability that an interrupt is connected with.
pub(super) fn connection(os: &mut Os, number: u64) -> Option<Capability> {
    os.held(connection_slot(number)).cap()
}

/// Returns the bits that are set in the Notification in the program's own slot. They stay
/// set, because this is no call.
pub(super) fn bits_in(os: &mut Os, slot: u64) -> u64 {
    let bell = object_in(os, slot);
    os.bits(bell)
}

/// Names slot `index` of the table in the program's slot `table`, as one number.
pub(super) fn name(table: u64, index: u64) -> u64 {
    table << 32 | index
}
