//! The system calls, as `docs/spec/abi.md` specifies them.

use core::arch::asm;

use abi::{Error, SlotName, number};

/// Makes a system call.
///
/// # Errors
/// Whatever the kernel returns.
///
/// # Panics
/// If the kernel returns a number that is no error.
fn call(number: u64, arguments: [u64; 5]) -> Result<(), Error> {
    let [a, b, c, d, e] = arguments;
    let result: u64;
    // SAFETY: the kernel changes no register but these three. No call here
    // changes memory that this program uses.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => result,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            in("r8") e,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    };
    let error = Error::from_number(result);
    assert!(
        result == 0 || error.is_some(),
        "the kernel returned the unknown error {result}"
    );
    error.map_or(Ok(()), Err)
}

/// Makes a call that need not exist.
///
/// # Errors
/// Whatever the kernel returns.
pub fn raw(number: u64) -> Result<(), Error> {
    call(number, [0; 5])
}

/// Turns part of an Untyped into `count` objects.
///
/// # Errors
/// As the specification of `retype` says.
pub fn retype(
    source: SlotName,
    kind: u64,
    size: u64,
    count: u64,
    target: SlotName,
) -> Result<(), Error> {
    let arguments = [source.raw(), kind, size, count, target.raw()];
    call(number::RETYPE, arguments)
}

/// Makes a second capability for the same object.
///
/// # Errors
/// As the specification of `copy` says.
pub fn copy(source: SlotName, target: SlotName, rights: u64, badge: u64) -> Result<(), Error> {
    call(number::COPY, [source.raw(), target.raw(), rights, badge, 0])
}

/// Moves a capability.
///
/// # Errors
/// As the specification of `move` says.
pub fn move_cap(source: SlotName, target: SlotName) -> Result<(), Error> {
    call(number::MOVE, [source.raw(), target.raw(), 0, 0, 0])
}

/// Empties a slot.
///
/// # Errors
/// As the specification of `delete` says.
pub fn delete(slot: SlotName) -> Result<(), Error> {
    call(number::DELETE, [slot.raw(), 0, 0, 0, 0])
}

/// Deletes everything made from a capability.
///
/// # Errors
/// As the specification of `revoke` says.
pub fn revoke(slot: SlotName) -> Result<(), Error> {
    call(number::REVOKE, [slot.raw(), 0, 0, 0, 0])
}

/// Prints one byte.
///
/// # Errors
/// `InvalidCall` in a release build of the kernel.
pub fn debug_write(byte: u8) -> Result<(), Error> {
    call(number::DEBUG_WRITE, [u64::from(byte), 0, 0, 0, 0])
}

/// Ends QEMU and reports whether the test passed.
pub fn debug_exit(passed: bool) -> ! {
    let _ = call(number::DEBUG_EXIT, [u64::from(!passed), 0, 0, 0, 0]);
    // The kernel has no such call. An invalid instruction stops the program.
    // SAFETY: `ud2` causes a fault and does nothing else.
    unsafe { asm!("ud2", options(noreturn, nomem, nostack)) }
}
