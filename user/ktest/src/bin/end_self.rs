//! Deletes the last capability for its own Thread, which ends the program. Before that, it
//! connects the timer and asks for a time. So the kernel may stop the computer only when that
//! time is over, because nothing can come any more after it.
#![no_std]
#![no_main]

use abi::{BootInfo, SlotName, object};
use ktest::{kernel, program, say};

program!(main);

/// Does it.
fn main(_: &'static BootInfo) -> ! {
    say!("ktest: ending itself");
    let [interrupts, untyped, notification] =
        [BootInfo::INTERRUPTS, BootInfo::FIRST_UNTYPED, 600].map(SlotName::own);
    let made = kernel::retype(untyped, object::NOTIFICATION, 0, 1, notification);
    let bound = kernel::bind(interrupts, 176, notification.raw());
    let set = kernel::set_timer(interrupts, 176, 20_000_000);
    if (made, bound) != (Ok(()), Ok(())) || set.is_err() {
        say!("ERROR the timer: {made:?}, {bound:?} and {set:?}");
        kernel::debug_exit(false);
    }
    let thread = SlotName::own(BootInfo::THREAD);
    let revoked = kernel::revoke(thread);
    let deleted = kernel::delete(thread);
    say!("ERROR still running after {revoked:?} and {deleted:?}");
    kernel::debug_exit(true)
}
