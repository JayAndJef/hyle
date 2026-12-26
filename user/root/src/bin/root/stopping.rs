//! The end of the root program, and with it of the whole system.

use root::reason::Reason;
use runtime::kernel;

/// Stops the computer for this reason, which the kernel shows on the screen.
///
/// A kernel with the feature `testing` ends QEMU instead, and reports whether the test
/// `passed`.
pub fn stop_with(passed: bool, reason: &Reason) -> ! {
    kernel::try_debug_exit(passed);
    kernel::stop_with(reason.as_str())
}
