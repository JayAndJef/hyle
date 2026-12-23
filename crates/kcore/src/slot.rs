//! Slots: the 64-byte places that hold capabilities.

use crate::addr::PhysAddr;

/// The address of a slot.
///
/// It says where a slot is, not what it holds. It goes stale when the container
/// around the slot is finished, so look slots up again after every call that
/// takes a [`Budget`](crate::ops::Budget).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SlotAddr(PhysAddr);

impl SlotAddr {
    /// The size of a slot in bytes.
    pub const SIZE: u64 = 64;

    /// Wraps the address of a slot.
    pub(crate) const fn new(address: PhysAddr) -> Self {
        Self(address)
    }

    /// Returns the address of the slot's first byte.
    #[must_use]
    pub const fn address(self) -> PhysAddr {
        self.0
    }
}
