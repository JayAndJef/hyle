//! The operations on capabilities, as `docs/spec/syscalls.md` specifies them.

use core::num::NonZeroU32;

use abi::Error;

use crate::addr::{PhysAddr, SizeBits};
use crate::cap::{Cap, ObjectType, Rights};
use crate::mem::Window;
use crate::slot::SlotAddr;

/// How many steps a call may still take before it must let interrupts in.
#[derive(Debug)]
pub struct Budget(u32);

impl Budget {
    /// Allows `steps` steps.
    #[must_use]
    pub const fn new(steps: NonZeroU32) -> Self {
        Self(steps.get())
    }

    /// Returns how many steps are left.
    #[must_use]
    pub const fn left(&self) -> u32 {
        self.0
    }
}

/// Whether a call has finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Progress {
    /// The call has done all its work.
    Done,
    /// The call must be run again, after looking up its slots again.
    Unfinished,
}

/// The number of objects one retype call makes: from 1 to 256.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Count(u64);

impl Count {
    /// The largest number of objects one call can make.
    pub const MAX: Self = Self(256);

    /// Wraps a number of objects.
    ///
    /// # Errors
    /// `InvalidCount` if it is 0 or more than 256.
    pub const fn new(count: u64) -> Result<Self, Error> {
        if count >= 1 && count <= Self::MAX.0 {
            Ok(Self(count))
        } else {
            Err(Error::InvalidCount)
        }
    }

    /// Returns the number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Neighbouring slots of one container, all of which exist. They may hold
/// capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slots {
    /// The first of them.
    first: SlotAddr,
    /// How many there are.
    count: Count,
}

/// All kernel objects and the capabilities for them.
#[derive(Debug)]
pub struct Core {
    /// The RAM that holds the objects.
    mem: Window,
    /// The top of the derivation tree.
    root: SlotAddr,
}

#[expect(unused_variables, reason = "the operations are not written yet")]
impl Core {
    /// Starts with no objects, and uses the 64 bytes at `root` for the top of
    /// the derivation tree.
    #[must_use]
    pub fn new(mem: Window, root: PhysAddr) -> Self {
        todo!()
    }

    /// Makes the first CapTable by hand at `object`, with a capability to itself
    /// in its slot 1, and returns that slot.
    pub fn boot_table(&mut self, object: PhysAddr, size: SizeBits) -> SlotAddr {
        todo!()
    }

    /// Puts an Untyped whose RAM has unknown contents into the empty slot
    /// `target`.
    pub fn boot_untyped(
        &mut self,
        target: SlotAddr,
        start: PhysAddr,
        size: SizeBits,
        device: bool,
    ) {
        todo!()
    }

    /// Finds slot `index` of the CapTable that the capability in `table` names.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `table` does not hold a CapTable, then
    /// `InvalidSlot` if the index is 0 or past the end.
    pub fn slot(&self, table: SlotAddr, index: u64) -> Result<SlotAddr, Error> {
        todo!()
    }

    /// Finds `count` neighbouring slots, starting at `first`.
    ///
    /// # Errors
    /// As [`Core::slot`], for each of the slots.
    pub fn slots(&self, table: SlotAddr, first: u64, count: Count) -> Result<Slots, Error> {
        todo!()
    }

    /// Finds slot 1, 2 or 3 of the Thread that the capability in `thread` names.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `thread` does not hold a Thread, then
    /// `InvalidSlot` for any other index.
    pub fn thread_slot(&self, thread: SlotAddr, index: u64) -> Result<SlotAddr, Error> {
        todo!()
    }

    /// Returns what a slot holds.
    #[must_use]
    pub fn cap(&self, slot: SlotAddr) -> Cap {
        todo!()
    }

    /// Returns the top of the derivation tree.
    #[must_use]
    pub const fn root(&self) -> SlotAddr {
        self.root
    }

    /// Returns the first child of a slot in the derivation tree. Children can be
    /// the headers of dying containers.
    #[must_use]
    pub fn first_child(&self, slot: SlotAddr) -> Option<SlotAddr> {
        todo!()
    }

    /// Returns the next child of the same parent.
    #[must_use]
    pub fn next_sibling(&self, slot: SlotAddr) -> Option<SlotAddr> {
        todo!()
    }

    /// Returns the header of the container that has been dying the longest.
    #[must_use]
    pub fn oldest_dying(&self) -> Option<SlotAddr> {
        todo!()
    }

    /// Copies bytes out of a Page.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if the slot does not hold a Page,
    /// `DeviceMemory` if it is a device Page, `InvalidSize` if the bytes do not
    /// lie inside the Page.
    pub fn read_page(&self, page: SlotAddr, offset: u64, bytes: &mut [u8]) -> Result<(), Error> {
        todo!()
    }

    /// Copies bytes into a Page.
    ///
    /// # Errors
    /// As [`Core::read_page`].
    pub fn write_page(&mut self, page: SlotAddr, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        todo!()
    }

    /// Turns part of the Untyped in `source` into new objects and puts a
    /// capability for each into the slots `target`, which must be empty.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `source` does not hold an
    /// Untyped, `DeviceMemory`, `SlotInUse`, `NotEnoughRam`.
    pub fn retype(
        &mut self,
        source: SlotAddr,
        kind: ObjectType,
        target: Slots,
        budget: &mut Budget,
    ) -> Result<Progress, Error> {
        todo!()
    }

    /// Puts a second capability for the same object into the empty slot
    /// `target`, with at most the given rights. A `badge` of 0 keeps the
    /// source's badge.
    ///
    /// # Errors
    /// In this order: `EmptySlot`, `CannotCopy`, `InvalidBadge`, `SlotInUse`.
    pub fn copy(
        &mut self,
        source: SlotAddr,
        target: SlotAddr,
        rights: Rights,
        badge: u64,
    ) -> Result<(), Error> {
        todo!()
    }

    /// Moves a capability to the empty slot `target`.
    ///
    /// # Errors
    /// In this order: `EmptySlot`, `SlotInUse`.
    pub fn move_cap(&mut self, source: SlotAddr, target: SlotAddr) -> Result<(), Error> {
        todo!()
    }

    /// Empties a slot. If it held the last capability for its object, the object
    /// dies.
    pub fn delete(&mut self, slot: SlotAddr) {
        todo!()
    }

    /// Deletes everything made from the capability in `slot`.
    ///
    /// # Errors
    /// `EmptySlot` if the slot is empty, or becomes empty on the way because the
    /// capability descends from itself.
    pub fn revoke(&mut self, slot: SlotAddr, budget: &mut Budget) -> Result<Progress, Error> {
        todo!()
    }

    /// Empties dying containers, oldest first. `Done` means that none is left.
    pub fn sweep(&mut self, budget: &mut Budget) -> Progress {
        todo!()
    }
}
