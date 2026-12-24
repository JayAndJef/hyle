//! Text on the serial port, for tests and for messages about mistakes.

use core::fmt;

use crate::kernel;

/// Text output through the kernel, for use with `write!`.
pub struct Output;

impl fmt::Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            // It fails only in a kernel without the feature `testing`, where nobody
            // could read the message.
            let _ = kernel::debug_write(byte);
        }
        Ok(())
    }
}

/// Prints a line.
#[macro_export]
macro_rules! say {
    ($($text:tt)*) => {{
        use core::fmt::Write as _;
        // `Output` never returns an error.
        let _ = writeln!($crate::Output, $($text)*);
    }};
}
