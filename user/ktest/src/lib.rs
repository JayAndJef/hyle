//! What the test programs share: how they report, and how they do something forbidden.
//! The rest comes from the [`runtime`].
#![no_std]

pub mod kit;

pub use runtime::{kernel, program, say};

use core::panic::PanicInfo;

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
