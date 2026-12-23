//! x86 I/O ports: a small address space, separate from RAM, that some devices
//! are controlled through.

use core::arch::asm;

/// Writes one byte to an I/O port.
///
/// # Safety
/// The write must not make a device change memory that Rust code relies on.
pub unsafe fn write_u8(port: u16, value: u8) {
    // SAFETY: the instruction itself touches no memory, and the caller answers
    // for what the device does.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags))
    };
}

/// Writes four bytes to an I/O port.
///
/// # Safety
/// The write must not make a device change memory that Rust code relies on.
pub unsafe fn write_u32(port: u16, value: u32) {
    // SAFETY: the instruction itself touches no memory, and the caller answers
    // for what the device does.
    unsafe {
        asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags))
    };
}

/// Reads one byte from an I/O port.
///
/// # Safety
/// The device behind `port` must not change memory that Rust code uses because
/// of this read.
pub unsafe fn read_u8(port: u16) -> u8 {
    let value;
    // SAFETY: the caller promises that the device does nothing unexpected.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value,
            options(nomem, nostack, preserves_flags));
    };
    value
}
