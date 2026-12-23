//! What the kernel and userspace programs agree on: system call numbers,
//! errors, the message layout and the boot information.
//!
//! **Not done:** only the errors are defined. The rest follows with the system
//! calls themselves, from milestone M2 on.
#![no_std]
#![forbid(unsafe_code)]

/// Why the kernel refused a system call.
///
/// A call that returns one of these has changed nothing a program can observe.
/// There are two exceptions: `revoke` can stop with part of its work done, and
/// `retype` can empty dying containers before it fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A slot index is 0 or past the end of its table.
    InvalidSlot,
    /// A slot that must hold a capability is empty.
    EmptySlot,
    /// A slot that must be empty holds a capability.
    SlotInUse,
    /// The capability is for a different kind of object than the call needs.
    WrongKind,
    /// There is no object type with this number.
    InvalidType,
    /// The size is not allowed for this object type.
    InvalidSize,
    /// The number of objects is 0 or more than 256.
    InvalidCount,
    /// The new objects do not fit in the Untyped.
    NotEnoughRam,
    /// Device memory cannot be used in this way.
    DeviceMemory,
    /// This kind of capability cannot be copied.
    CannotCopy,
    /// A badge was given for a capability that already has one, or that cannot
    /// have one.
    InvalidBadge,
}
