//! Deletes the last capability for its own Thread, which ends the program.
#![no_std]
#![no_main]

use abi::{BootInfo, SlotName};
use ktest::{kernel, program, say};

program!(main);

/// Does it.
fn main(_: &'static BootInfo) -> ! {
    say!("ktest: ending itself");
    let thread = SlotName::own(BootInfo::THREAD);
    let revoked = kernel::revoke(thread);
    let deleted = kernel::delete(thread);
    say!("ERROR still running after {revoked:?} and {deleted:?}");
    kernel::debug_exit(true)
}
