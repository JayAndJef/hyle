//! One test for each statement of the specification.
//!
//! Each test states its results by hand. The harness also compares the whole
//! state with the model after every call, so "nothing else changed" needs no
//! line of its own.

mod answers;
mod attaching;
mod boot_tables;
mod breaking;
mod breaking_devices;
mod breaking_waits;
mod callers;
mod connected_devices;
mod connections;
mod copy;
mod device_pages;
mod device_spaces;
mod driver;
mod dying;
mod dying_endpoints;
mod ending;
mod faults;
mod finding;
mod flushing;
mod lines;
mod mapping;
mod mapping_ends;
mod messages;
mod moving;
mod pages;
mod placement;
mod ports;
mod ranges;
mod reset;
mod retype;
mod revoke;
mod scene;
mod sending;
mod signals;
mod start;
mod threads;
mod timer;
mod turns;
mod vectors;
mod waking;

use abi::Error;
use kcore::cap::Rights;

use crate::common::model::{Kind, State, indices};
use crate::common::{Os, ROOMY, SMALL, SPACE, at, own};

/// Makes a CapTable with 7 slots in the program's own slot `slot`.
fn small_table(os: &mut Os, slot: u64) {
    let made = os.retype(own(SMALL), Kind::CapTable, 9, 1, own(slot));
    assert_eq!(made, Ok(()));
}

/// Makes one object of a fixed size in the program's own slot `slot`.
fn object(os: &mut Os, kind: Kind, slot: u64) {
    let made: Result<(), Error> = os.retype(own(SMALL), kind, 0, 1, own(slot));
    assert_eq!(made, Ok(()));
}

const READ: Rights = Rights {
    read: true,
    ..Rights::NONE
};

const READ_WRITE: Rights = Rights {
    write: true,
    ..READ
};

/// 1 TiB, where the examples map a Page. Boot has mapped nothing near it.
const ADDRESS: u64 = 0x100_0000_0000;

/// Makes objects of a fixed size from the large Untyped, in the program's own
/// slots from `slot` on.
fn make(os: &mut Os, kind: Kind, count: u64, slot: u64) {
    let made = os.retype(own(ROOMY), kind, 0, count, own(slot));
    assert_eq!(made, Ok(()));
}

/// Returns the address of the object that the program's own slot names.
fn object_in(os: &mut Os, slot: u64) -> u64 {
    os.cap(at(slot)).address
}

/// Maps the PageTables in the slots `first` to `first + 2` on the way to
/// `address`. They become levels 3, 2 and 1.
fn map_three_tables(os: &mut Os, first: u64, space: u64, address: u64) {
    for table in first..first + 3 {
        assert_eq!(os.map_table(table, space, address), Ok(()));
    }
}

/// Follows the entries from an AddressSpace down, as the processor does, and
/// returns the object they lead to.
fn look_up(os: &Os, space: u64, address: u64) -> Option<u64> {
    let mut table = space;
    for index in indices(address) {
        table = os.entry(table, index)?.leads_to;
    }
    Some(table)
}

/// Makes a Thread in the program's own slot `slot`. It has all it needs and this
/// priority, and is Stopped. Returns its address.
fn thread(os: &mut Os, slot: u64, priority: u64) -> u64 {
    make(os, Kind::Thread, 1, slot);
    assert_eq!(os.attach(slot, 1, 1), Ok(()));
    assert_eq!(os.attach(slot, 2, SPACE), Ok(()));
    assert_eq!(os.set_priority(slot, priority), Ok(()));
    let address = object_in(os, slot);
    assert_eq!(os.thread(address).state, State::Stopped);
    address
}
