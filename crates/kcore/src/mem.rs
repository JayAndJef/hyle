//! The only way to reach RAM that holds kernel objects.

use crate::addr::PhysAddr;

/// A range of RAM and where it can be reached.
///
/// In the kernel that is its own mapping of all RAM. In a test it is a buffer.
#[derive(Debug)]
pub struct Window {
    /// Where the first byte can be reached.
    base: *mut u8,
    /// The physical address of the first byte.
    start: PhysAddr,
    /// How many bytes the range has.
    len: u64,
}

impl Window {
    /// Describes `len` bytes of RAM from the physical address `start` on, which
    /// can be reached through `base`.
    ///
    /// # Safety
    /// `base` must be valid for reads and writes of `len` bytes for as long as
    /// the window exists, aligned to 4,096 bytes, and used only through it. All
    /// the bytes must be initialised.
    #[must_use]
    pub const unsafe fn new(base: *mut u8, start: PhysAddr, len: u64) -> Self {
        Self { base, start, len }
    }
}
