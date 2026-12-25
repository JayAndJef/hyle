//! What a program does when it panics.

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::root::Root;
use crate::start::PANICKED;

/// Prints the reason to `stderr` or to the log, if that works, and ends the
/// program with the code [`PANICKED`].
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    static HAS_PANICKED: AtomicBool = AtomicBool::new(false);
    // Printing the reason can panic too. Then the program ends without another attempt.
    if !HAS_PANICKED.swap(true, Ordering::Relaxed) {
        crate::eprintln!("ERROR program {info}");
    }
    Root::new().exit(PANICKED)
}
