//! What a program does when it panics.

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::root::Root;

/// The code with which a program ends that has panicked. Rust uses the same one on other
/// systems.
const CODE: u64 = 101;

/// Prints the reason, if the program may use the log server and there is one, and ends the
/// program with the code 101.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    static HAS_PANICKED: AtomicBool = AtomicBool::new(false);
    // Printing the reason can panic too. Then the program ends without another attempt.
    if !HAS_PANICKED.swap(true, Ordering::Relaxed) {
        crate::println!("ERROR program {info}");
    }
    Root::new().exit(CODE)
}
