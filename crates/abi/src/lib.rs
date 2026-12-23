//! What the kernel and userspace programs agree on: the numbers of calls and
//! errors, slot names, and the boot information.
//!
//! `docs/spec/abi.md` specifies all of it.
//!
//! **Not done:** calls for threads, mapping and messages. M3 to M5 add them.
#![no_std]
#![forbid(unsafe_code)]

/// The numbers of the calls, as a program puts them into `rax`.
pub mod number {
    /// Turns part of an Untyped into new objects.
    pub const RETYPE: u64 = 1;
    /// Makes a second capability for the same object.
    pub const COPY: u64 = 2;
    /// Moves a capability to another slot.
    pub const MOVE: u64 = 3;
    /// Empties a slot.
    pub const DELETE: u64 = 4;
    /// Deletes everything made from a capability.
    pub const REVOKE: u64 = 5;
    /// Sends one byte to the serial port. Only in debug builds of the kernel.
    pub const DEBUG_WRITE: u64 = 0xd000;
    /// Ends QEMU and reports a result. Only in debug builds of the kernel.
    pub const DEBUG_EXIT: u64 = 0xd001;
}

/// The bits of the `rights` argument of `copy`.
pub mod rights {
    /// Receive, wait or read.
    pub const READ: u64 = 1;
    /// Send, signal or write.
    pub const WRITE: u64 = 2;
    /// Send capabilities, or execute.
    pub const EXTRA: u64 = 4;
}

/// A slot as a program names it: `table:index`.
///
/// # Examples
/// ```
/// use abi::SlotName;
///
/// let name = SlotName::new(8, 5);
/// assert_eq!(name.raw(), 0x0000_0008_0000_0005);
/// assert_eq!(SlotName::own(5).raw(), 5);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotName(u64);

impl SlotName {
    /// Names slot `index` of the table in slot `table` of the caller's own table.
    #[must_use]
    pub const fn new(table: u32, index: u32) -> Self {
        // Both fit, because each half has 32 bits.
        Self(((table as u64) << 32) | index as u64)
    }

    /// Names slot `index` of the caller's own table.
    #[must_use]
    pub const fn own(index: u32) -> Self {
        Self::new(0, index)
    }

    /// Reads a name from a register.
    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the number to put into a register.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// Returns the slot that holds the table, or 0 for the caller's own table.
    #[must_use]
    pub const fn table(self) -> u64 {
        self.0 >> 32
    }

    /// Returns the slot in that table.
    #[must_use]
    pub const fn index(self) -> u64 {
        self.0 & 0xffff_ffff
    }
}

/// What the kernel tells the first program about its capabilities. It fills one
/// Page, whose address is in `rdi` when the program starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct BootInfo {
    /// Always [`BootInfo::MAGIC`].
    pub magic: u64,
    /// The last valid index of the program's CapTable.
    pub slots: u64,
    /// How many Untypeds there are.
    pub untyped_count: u64,
    /// The size of each Untyped as a power of two. The first is in slot
    /// [`BootInfo::FIRST_UNTYPED`], and the others follow.
    pub untyped: [u64; Self::MAX_UNTYPED],
}

impl BootInfo {
    /// "locOS" and the version of this layout.
    pub const MAGIC: u64 = 0x6c6f_634f_5300_0001;
    /// The slot with the capability for the program's own CapTable.
    pub const TABLE: u32 = 1;
    /// The slot with the capability for the program's Thread.
    pub const THREAD: u32 = 2;
    /// The slot with the capability for its top PageTable.
    pub const PAGE_TABLE: u32 = 3;
    /// The slot with the largest Untyped.
    pub const FIRST_UNTYPED: u32 = 4;
    /// The most Untypeds that fit into the list.
    pub const MAX_UNTYPED: usize = 500;
}

/// Why the kernel refused a system call.
///
/// A call that returns one of these has changed nothing a program can observe.
/// There are two exceptions: `revoke` can stop with part of its work done, and
/// `retype` can empty dying containers before it fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Error {
    /// There is no call with this number.
    InvalidCall = 1,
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

impl Error {
    /// Every error, in the order of their numbers.
    pub const ALL: [Self; 12] = [
        Self::InvalidCall,
        Self::InvalidSlot,
        Self::EmptySlot,
        Self::SlotInUse,
        Self::WrongKind,
        Self::InvalidType,
        Self::InvalidSize,
        Self::InvalidCount,
        Self::NotEnoughRam,
        Self::DeviceMemory,
        Self::CannotCopy,
        Self::InvalidBadge,
    ];

    /// Returns the number that the kernel puts into `rax`.
    #[must_use]
    pub const fn number(self) -> u64 {
        self as u64
    }

    /// Undoes [`Error::number`]. Returns `None` for 0, which means success, and
    /// for unknown numbers.
    #[must_use]
    pub fn from_number(number: u64) -> Option<Self> {
        Self::ALL.into_iter().find(|error| error.number() == number)
    }
}

/// Checked here, because programs may be compiled apart from the kernel.
const _: () = assert!(size_of::<BootInfo>() <= 4096);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_numbered_as_in_the_specification() {
        for (position, error) in Error::ALL.into_iter().enumerate() {
            assert_eq!(error.number(), position as u64 + 1);
            assert_eq!(Error::from_number(error.number()), Some(error));
        }
        assert_eq!(Error::from_number(0), None);
        assert_eq!(Error::from_number(13), None);
    }

    #[test]
    fn slot_names_keep_both_halves() {
        let name = SlotName::new(u32::MAX, 7);
        assert_eq!((name.table(), name.index()), (0xffff_ffff, 7));
        assert_eq!(SlotName::from_raw(name.raw()), name);
    }
}
