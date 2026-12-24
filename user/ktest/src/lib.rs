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

/// The functions for bytes that compiled code calls by name. On Linux they come from the
/// C library, which our programs do not have.
///
/// They are written in assembly code. The compiler could turn a loop in Rust into a call
/// to the same function, which would never end.
mod memory {
    use core::arch::naked_asm;
    use core::ffi::c_void;

    /// Copies `count` bytes to a place that does not overlap, and returns `to`.
    ///
    /// # Safety
    /// Both places must have `count` bytes, and must not overlap.
    #[unsafe(no_mangle)]
    #[unsafe(naked)]
    unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, count: usize) -> *mut c_void {
        naked_asm!("mov rax, rdi", "mov rcx, rdx", "rep movsb", "ret")
    }

    /// Copies `count` bytes, also to a place that overlaps, and returns `to`.
    ///
    /// # Safety
    /// Both places must have `count` bytes.
    #[unsafe(no_mangle)]
    #[unsafe(naked)]
    unsafe extern "C" fn memmove(
        to: *mut c_void,
        from: *const c_void,
        count: usize,
    ) -> *mut c_void {
        naked_asm!(
            "mov rax, rdi",
            "mov rcx, rdx",
            // Copying forwards is wrong only if `to` lies inside of what is copied.
            "mov rdx, rdi",
            "sub rdx, rsi",
            "cmp rdx, rcx",
            "jb 2f",
            "rep movsb",
            "ret",
            // The last byte first.
            "2:",
            "lea rdi, [rdi + rcx - 1]",
            "lea rsi, [rsi + rcx - 1]",
            "std",
            "rep movsb",
            "cld",
            "ret",
        )
    }

    /// Writes the lowest byte of `value` to `count` bytes, and returns `to`.
    ///
    /// # Safety
    /// The place must have `count` bytes.
    #[unsafe(no_mangle)]
    #[unsafe(naked)]
    unsafe extern "C" fn memset(to: *mut c_void, value: i32, count: usize) -> *mut c_void {
        naked_asm!(
            "mov r8, rdi",
            "mov eax, esi",
            "mov rcx, rdx",
            "rep stosb",
            "mov rax, r8",
            "ret",
        )
    }

    /// Compares `count` bytes. Returns 0 if they are the same, and otherwise the difference
    /// of the first two that are not.
    ///
    /// # Safety
    /// Both places must have `count` bytes.
    #[unsafe(no_mangle)]
    #[unsafe(naked)]
    unsafe extern "C" fn memcmp(left: *const c_void, right: *const c_void, count: usize) -> i32 {
        naked_asm!(
            "xor eax, eax",
            "xor ecx, ecx",
            "2:",
            "cmp rcx, rdx",
            "je 3f",
            "movzx eax, byte ptr [rdi + rcx]",
            "movzx r8d, byte ptr [rsi + rcx]",
            "inc rcx",
            "sub eax, r8d",
            "je 2b",
            "3:",
            "ret",
        )
    }

    /// The same as [`memcmp`]. The compiler calls it if it needs only 0 or not 0.
    ///
    /// # Safety
    /// Both places must have `count` bytes.
    #[unsafe(no_mangle)]
    #[unsafe(naked)]
    unsafe extern "C" fn bcmp(left: *const c_void, right: *const c_void, count: usize) -> i32 {
        naked_asm!("jmp {memcmp}", memcmp = sym memcmp)
    }
}
