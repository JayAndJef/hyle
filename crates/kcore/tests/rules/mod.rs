//! One test for each statement of the specification.
//!
//! Each test states its results by hand. The harness also compares the whole
//! state with the model after every call, so "nothing else changed" needs no
//! line of its own.

mod copy;
mod dying;
mod finding;
mod moving;
mod pages;
mod placement;
mod reset;
mod retype;
mod revoke;
mod start;

use abi::Error;

use crate::common::model::Kind;
use crate::common::{Os, SMALL, own};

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
