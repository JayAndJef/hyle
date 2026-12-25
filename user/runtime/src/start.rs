//! How a program starts.

/// Makes `$main` the start of the first program, the one that the kernel starts. It gets the
/// boot information and must not return. All other programs start with another number in
/// `rdi`, which would be taken for its address.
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
