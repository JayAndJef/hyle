//! How a program starts.

/// Makes `$main` the start of the first program, the one that the kernel starts. It gets the
/// boot information and must not return.
///
/// All other programs use [`main!`](crate::main). They start with another number in `rdi`,
/// which would be taken for the address of the boot information.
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

/// Makes `$main` the start of a program that the root program starts. It gets the argument
/// that its creator has passed to `begin`, and returns the code with which the program ends.
/// 0 means success.
///
/// # Examples
/// A whole program, with the features `program` and `panic-handler` of this crate:
/// ```ignore
/// #![no_std]
/// #![no_main]
///
/// runtime::main!(main);
///
/// fn main(argument: u64) -> u64 {
///     runtime::println!("Hello from a program with the argument {argument}");
///     0
/// }
/// ```
#[macro_export]
macro_rules! main {
    ($main:path) => {
        /// The first instruction. The root program leaves the stack pointer at a
        /// multiple of 16, as `call` expects, and `rdi` with the argument, where
        /// `$main` expects it.
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        extern "C" fn _start() -> ! {
            extern "C" fn start(argument: u64) -> ! {
                let code: u64 = $main(argument);
                $crate::root::Root::new().exit(code)
            }
            core::arch::naked_asm!("call {start}", "ud2", start = sym start)
        }
    };
}
