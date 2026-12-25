//! What the test programs share: how they start, call the kernel and report.
#![no_std]

pub mod kernel;

use core::fmt;
use core::panic::PanicInfo;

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

/// Makes `$main` the start of a program. It gets the boot information and must
/// not return.
#[macro_export]
macro_rules! program {
    ($main:path) => {
        /// The first instruction. The kernel leaves the stack pointer at a
        /// multiple of 16, as `call` expects, and `rdi` with the address of the
        /// boot information, where `$main` expects its argument.
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        extern "C" fn _start() -> ! {
            extern "C" fn start(info: &'static abi::BootInfo) -> ! {
                $main(info)
            }
            core::arch::naked_asm!("call {start}", "ud2", start = sym start)
        }
    };
}

/// Makes a program that executes the given assembly code, which must do something
/// forbidden. `$what` says what. `rdi` holds the address of the boot information.
#[macro_export]
macro_rules! forbidden {
    ($what:literal, $($code:tt)*) => {
        $crate::program!(main);

        /// Does it, and complains if the kernel lets it continue.
        fn main(info: &'static abi::BootInfo) -> ! {
            $crate::say!("ktest: {}", $what);
            // SAFETY: none. The kernel must stop this program here.
            unsafe { core::arch::asm!($($code)*, in("rdi") info) };
            $crate::say!("ERROR the kernel allowed {}", $what);
            $crate::kernel::debug_exit(true)
        }
    };
}

/// Reports a failed test.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    say!("ERROR test program {info}");
    kernel::debug_exit(false)
}
