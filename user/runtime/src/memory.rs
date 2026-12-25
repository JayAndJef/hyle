//! The functions for bytes that compiled code calls by name. On Linux they come from the
//! C library, which our programs do not have.
//!
//! They are written in assembly code. The compiler could turn a loop in Rust into a call
//! to the same function, which would never end.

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
unsafe extern "C" fn memmove(to: *mut c_void, from: *const c_void, count: usize) -> *mut c_void {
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
