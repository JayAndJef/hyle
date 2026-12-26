//! x86 I/O ports: a small address space, separate from RAM, that some devices
//! are controlled through.

use core::arch::asm;

use kcore::device::PortSize;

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

/// Writes two bytes to an I/O port.
///
/// # Safety
/// The write must not make a device change memory that Rust code relies on.
pub unsafe fn write_u16(port: u16, value: u16) {
    // SAFETY: the instruction itself touches no memory, and the caller answers
    // for what the device does.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags))
    };
}

/// Reads two bytes from an I/O port.
///
/// # Safety
/// As for [`read_u8`].
pub unsafe fn read_u16(port: u16) -> u16 {
    let value;
    // SAFETY: the caller promises that the device does nothing unexpected.
    unsafe {
        asm!("in ax, dx", in("dx") port, out("ax") value,
            options(nomem, nostack, preserves_flags));
    };
    value
}

/// Reads four bytes from an I/O port.
///
/// # Safety
/// As for [`read_u8`].
pub unsafe fn read_u32(port: u16) -> u32 {
    let value;
    // SAFETY: the caller promises that the device does nothing unexpected.
    unsafe {
        asm!("in eax, dx", in("dx") port, out("eax") value,
            options(nomem, nostack, preserves_flags));
    };
    value
}

/// Reads four bytes of the settings of a PCI device, from `register` on, which must be a
/// multiple of 4. If there is no device at this place, all bits are 1.
///
/// This is the old way over two ports, which every PC has. The newer one needs a mapping of
/// up to 256 MiB.
///
/// # Safety
/// Nothing else may use the ports 0xcf8 to 0xcff meanwhile.
pub unsafe fn read_pci(place: u16, register: u8) -> u32 {
    let address = 1 << 31 | u32::from(place) << 8 | u32::from(register);
    // SAFETY: this only chooses what the next access is about, and the caller promises that
    // nobody else chooses something else.
    unsafe { write_u32(0xcf8, address) };
    // SAFETY: reading the first bytes of these settings has no side effect.
    unsafe { read_u32(0xcfc) }
}

/// Reads as many bytes as a program has asked for. The upper bits of the result
/// are 0.
///
/// # Safety
/// As for [`read_u8`].
pub unsafe fn read(port: u16, size: PortSize) -> u32 {
    match size {
        // SAFETY: the caller answers for the device.
        PortSize::One => u32::from(unsafe { read_u8(port) }),
        // SAFETY: as above.
        PortSize::Two => u32::from(unsafe { read_u16(port) }),
        // SAFETY: as above.
        PortSize::Four => unsafe { read_u32(port) },
    }
}

/// Writes as many bytes as a program has asked for, and ignores the upper ones.
///
/// # Safety
/// As for [`write_u8`].
pub unsafe fn write(port: u16, size: PortSize, value: u32) {
    let [first, second, ..] = value.to_le_bytes();
    match size {
        // SAFETY: the caller answers for the device.
        PortSize::One => unsafe { write_u8(port, first) },
        // SAFETY: as above.
        PortSize::Two => unsafe { write_u16(port, u16::from_le_bytes([first, second])) },
        // SAFETY: as above.
        PortSize::Four => unsafe { write_u32(port, value) },
    }
}
