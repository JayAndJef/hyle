//! The operations on capabilities, as `docs/spec/syscalls.md` specifies them.

use core::num::NonZeroU32;

use abi::{Error, SlotName};

use crate::addr::{PhysAddr, SizeBits};
use crate::cap::{Cap, Container, ObjectType, Rights};
use crate::container::{self, Watched};
use crate::mem::Window;
use crate::slot::{Links, SlotAddr, clear_slot, load_cap, load_links, store_cap, store_used};
use crate::tree;
use crate::untyped;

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

    /// Uses up one step, or returns `false` if none is left.
    const fn take(&mut self) -> bool {
        match self.0.checked_sub(1) {
            Some(left) => {
                self.0 = left;
                true
            }
            None => false,
        }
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

impl Slots {
    /// Returns one of the slots, counted from 0.
    const fn get(self, index: u64) -> SlotAddr {
        // Slots lie next to each other, as in a container that starts here.
        SlotAddr::in_container(self.first.address(), index)
    }
}

/// What the capability for an Untyped says.
#[derive(Clone, Copy, Debug)]
struct Untyped {
    /// Its first byte.
    start: PhysAddr,
    /// How large it is.
    size: SizeBits,
    /// How many bytes from its start are not free.
    used: u64,
    /// Whether it is device memory instead of ordinary RAM.
    device: bool,
}

impl Untyped {
    /// Finds room for `count` objects of size `object`, at or after `used`.
    fn room_from(self, used: u64, object: SizeBits, count: Count) -> Option<Room> {
        let placement = untyped::place(used, self.size, object, count.get())?;
        Some(Room {
            start: untyped::address(self.start, placement.first),
            used: placement.end,
            device: self.device,
        })
    }
}

/// Where a retype call puts its objects.
#[derive(Clone, Copy, Debug)]
struct Room {
    /// The first byte of the first object.
    start: PhysAddr,
    /// The `used` of the Untyped once the objects exist.
    used: u64,
    /// Whether it is device memory instead of ordinary RAM.
    device: bool,
}

/// An object that the kernel makes by hand for the first program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootObject {
    /// A Thread with empty slots.
    Thread,
    /// A PageTable that the kernel has already filled.
    PageTable,
}

/// All kernel objects and the capabilities for them.
///
/// # Panics
/// A slot that holds something no operation writes is a kernel bug. So is a slot
/// address outside the window. Every method stops the kernel when it finds one.
#[derive(Debug)]
pub struct Core {
    /// The RAM that holds the objects.
    mem: Window,
    /// The top of the derivation tree.
    root: SlotAddr,
    /// The dying containers and the current Thread.
    watched: Watched,
}

impl Core {
    /// Starts with no objects, and uses the 64 bytes at `root` for the top of
    /// the derivation tree.
    ///
    /// # Panics
    /// If `root` is not a multiple of 64, or not inside `mem`.
    #[must_use]
    pub fn new(mut mem: Window, root: PhysAddr) -> Self {
        assert!(
            root.is_aligned(SizeBits::SMALL_OBJECT),
            "{root:?} is not a slot"
        );
        let root = SlotAddr::new(root);
        clear_slot(&mut mem, root);
        store_cap(&mut mem, root, Cap::Root);
        Self {
            mem,
            root,
            watched: Watched::NONE,
        }
    }

    /// Makes the first CapTable by hand at `object`, with a capability to itself
    /// in its slot 1, and returns that slot. Clears the RAM of the table first.
    ///
    /// The table must not overlap any other object.
    ///
    /// # Panics
    /// If the table would have no slot, is not at a multiple of its size, is not
    /// inside the window, or covers the root.
    pub fn boot_table(&mut self, object: PhysAddr, size: SizeBits) -> SlotAddr {
        let table = Container::CapTable(size);
        assert!(
            object.is_aligned(size) && table.last_slot() >= 1,
            "no CapTable fits at {object:?}"
        );
        self.assert_apart_from_root(object, size);
        self.mem.clear(object, size.bytes());
        let slot = SlotAddr::in_container(object, 1);
        self.insert_at_boot(slot, object, Cap::CapTable { object, size });
        slot
    }

    /// Puts an Untyped whose RAM has unknown contents into the empty slot
    /// `target`. The first retype clears the RAM.
    ///
    /// It must not overlap any other object. Device memory can be anywhere, since
    /// the kernel never touches it.
    ///
    /// # Panics
    /// If `target` is not empty, if the Untyped is smaller than 64 bytes, not at
    /// a multiple of its size or reaches past the last 64-bit address, if it is
    /// ordinary RAM outside the window, or if it covers the root.
    pub fn boot_untyped(
        &mut self,
        target: SlotAddr,
        start: PhysAddr,
        size: SizeBits,
        device: bool,
    ) {
        assert!(
            self.cap(target) == Cap::Empty,
            "{target:?} already holds a capability"
        );
        assert!(
            size >= SizeBits::SMALL_OBJECT
                && start.is_aligned(size)
                && start.checked_add(size.bytes()).is_some(),
            "no Untyped fits at {start:?}"
        );
        assert!(
            device || self.mem.contains(start, size.bytes()),
            "the RAM at {start:?} is not inside the window"
        );
        self.assert_apart_from_root(start, size);
        let cap = Cap::Untyped {
            start,
            size,
            used: size.bytes(),
            device,
        };
        self.insert_at_boot(target, start, cap);
    }

    /// Makes a Thread or PageTable by hand at `object`, and puts a capability for
    /// it into the empty slot `target`.
    ///
    /// Clears the 2,048 bytes of a Thread first. Leaves the 4,096 bytes of a
    /// PageTable as they are, because the kernel has already filled that table
    /// and may be running on it.
    ///
    /// The object must not overlap any other object.
    ///
    /// # Panics
    /// If `target` is not empty, or if the object is not at a multiple of its
    /// size, is not inside the window, or covers the root.
    pub fn boot_object(&mut self, target: SlotAddr, kind: BootObject, object: PhysAddr) {
        assert!(
            self.cap(target) == Cap::Empty,
            "{target:?} already holds a capability"
        );
        let (size, cap) = match kind {
            BootObject::Thread => (SizeBits::THREAD, Cap::Thread { object }),
            BootObject::PageTable => (SizeBits::PAGE, Cap::PageTable { object }),
        };
        assert!(object.is_aligned(size), "no {kind:?} fits at {object:?}");
        assert!(
            self.mem.contains(object, size.bytes()),
            "the RAM at {object:?} is not inside the window"
        );
        self.assert_apart_from_root(object, size);
        if kind == BootObject::Thread {
            self.mem.clear(object, size.bytes());
        }
        self.insert_at_boot(target, object, cap);
    }

    /// Makes the Thread that the capability in `thread` names the current one.
    ///
    /// The core remembers the Thread, not the slot. So the capability can be moved
    /// or deleted as long as another one for the Thread exists.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `thread` does not hold a Thread. The current
    /// Thread then stays the same.
    pub fn set_current(&mut self, thread: SlotAddr) -> Result<(), Error> {
        match self.cap(thread) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::Thread { object } => {
                self.watched.current = Some(object);
                Ok(())
            }
            _ => Err(Error::WrongKind),
        }
    }

    /// Returns the address of the current Thread, or `None` if it has died or
    /// none was set.
    ///
    /// A Thread dies in the step that deletes its last capability. Every method
    /// that can delete one can therefore change this: `delete`, `revoke`,
    /// `retype` and `sweep`.
    #[must_use]
    pub const fn current(&self) -> Option<PhysAddr> {
        self.watched.current
    }

    /// Finds the slot that the current Thread calls `name`.
    ///
    /// # Errors
    /// First those of finding the table: `InvalidSlot` if the index `table` is
    /// past the end, `EmptySlot` or `WrongKind` if that slot does not hold a
    /// CapTable. `EmptySlot` also means that the Thread has no CapTable, or that
    /// there is no current Thread. Then `InvalidSlot` for the index in the table.
    pub fn find(&self, name: SlotName) -> Result<SlotAddr, Error> {
        self.slot(self.find_table(name)?, name.index())
    }

    /// Finds the slot whose capability names the table in `name`. Does not check
    /// that it holds a CapTable: [`Core::slot`] and [`Core::slots`] do that.
    ///
    /// # Errors
    /// `InvalidSlot`, `EmptySlot` or `WrongKind` if there is no such slot.
    pub(crate) fn find_table(&self, name: SlotName) -> Result<SlotAddr, Error> {
        let Some(thread) = self.current() else {
            return Err(Error::EmptySlot);
        };
        let own = slot_in(thread, Container::Thread, 1)?;
        if name.table() == 0 {
            Ok(own)
        } else {
            self.slot(own, name.table())
        }
    }

    /// Finds slot `index` of the CapTable that the capability in `table` names.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `table` does not hold a CapTable, then
    /// `InvalidSlot` if the index is 0 or past the end.
    pub fn slot(&self, table: SlotAddr, index: u64) -> Result<SlotAddr, Error> {
        match self.cap(table) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::CapTable { object, size } => slot_in(object, Container::CapTable(size), index),
            _ => Err(Error::WrongKind),
        }
    }

    /// Finds `count` neighbouring slots, starting at `first`.
    ///
    /// # Errors
    /// As [`Core::slot`], for each of the slots.
    pub fn slots(&self, table: SlotAddr, first: u64, count: Count) -> Result<Slots, Error> {
        let slots = Slots {
            first: self.slot(table, first)?,
            count,
        };
        // `count` is at least 1. If the last slot exists, so do all before it.
        let others = count.get().saturating_sub(1);
        let last = first.checked_add(others).ok_or(Error::InvalidSlot)?;
        self.slot(table, last)?;
        Ok(slots)
    }

    /// Finds slot 1, 2 or 3 of the Thread that the capability in `thread` names.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `thread` does not hold a Thread, then
    /// `InvalidSlot` for any other index.
    pub fn thread_slot(&self, thread: SlotAddr, index: u64) -> Result<SlotAddr, Error> {
        match self.cap(thread) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::Thread { object } => slot_in(object, Container::Thread, index),
            _ => Err(Error::WrongKind),
        }
    }

    /// Returns what a slot holds.
    #[must_use]
    pub fn cap(&self, slot: SlotAddr) -> Cap {
        load_cap(self.mem(), slot)
    }

    /// Returns the links of a slot.
    pub(crate) fn links(&self, slot: SlotAddr) -> Links {
        load_links(&self.mem, slot)
    }

    /// Returns the RAM that holds the objects.
    pub(crate) const fn mem(&self) -> &Window {
        &self.mem
    }

    /// Returns the RAM for tests that break a rule on purpose.
    #[cfg(test)]
    pub(crate) const fn mem_mut(&mut self) -> &mut Window {
        &mut self.mem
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
        self.links(slot).first_child
    }

    /// Returns the next child of the same parent.
    #[must_use]
    pub fn next_sibling(&self, slot: SlotAddr) -> Option<SlotAddr> {
        tree::next_sibling(&self.mem, slot)
    }

    /// Returns the header of the container that has been dying the longest.
    #[must_use]
    pub fn oldest_dying(&self) -> Option<SlotAddr> {
        self.watched.dying.oldest()
    }

    /// Copies bytes out of a Page. This is for the kernel itself, so it does not
    /// look at the rights of the capability.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if the slot does not hold a Page,
    /// `DeviceMemory` if it is a device Page, `InvalidSize` if the bytes do not
    /// lie inside the Page.
    pub fn read_page(&self, page: SlotAddr, offset: u64, bytes: &mut [u8]) -> Result<(), Error> {
        let start = self.page_bytes(page, offset, bytes.len())?;
        self.mem.read_bytes(start, bytes);
        Ok(())
    }

    /// Copies bytes into a Page. Like [`Core::read_page`], it does not look at the
    /// rights.
    ///
    /// # Errors
    /// As [`Core::read_page`].
    pub fn write_page(&mut self, page: SlotAddr, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let start = self.page_bytes(page, offset, bytes.len())?;
        self.mem.write_bytes(start, bytes);
        Ok(())
    }

    /// Turns part of the Untyped in `source` into new objects and puts a
    /// capability for each into the slots `target`, which must be empty.
    ///
    /// # Errors
    /// In this order: `InvalidSize` for a size that [`ObjectType::new`] refuses,
    /// `EmptySlot` or `WrongKind` if `source` does not hold an Untyped,
    /// `DeviceMemory`, `SlotInUse`, `NotEnoughRam`.
    pub fn retype(
        &mut self,
        source: SlotAddr,
        kind: ObjectType,
        target: Slots,
        budget: &mut Budget,
    ) -> Result<Progress, Error> {
        // A CapTable without slots would be emptied past its own end.
        if !kind.has_allowed_size() {
            return Err(Error::InvalidSize);
        }
        let untyped = self.untyped(source)?;
        let allowed = matches!(kind, ObjectType::Untyped(_) | ObjectType::Page);
        if untyped.device && !allowed {
            return Err(Error::DeviceMemory);
        }
        let mut index = 0;
        while index < target.count.get() {
            if self.cap(target.get(index)) != Cap::Empty {
                return Err(Error::SlotInUse);
            }
            index = index.saturating_add(1);
        }
        match self.prepare(source, kind.size(), target.count, budget)? {
            Some(room) => {
                self.create(source, kind, target, room);
                Ok(Progress::Done)
            }
            None => Ok(Progress::Unfinished),
        }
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
        let cap = match self.cap(source) {
            Cap::Empty => return Err(Error::EmptySlot),
            Cap::Untyped { .. } | Cap::Root | Cap::Dying { .. } => {
                return Err(Error::CannotCopy);
            }
            cap => cap.with_at_most(rights),
        };
        let cap = if badge == 0 {
            cap
        } else {
            cap.with_badge(badge)?
        };
        if self.cap(target) != Cap::Empty {
            return Err(Error::SlotInUse);
        }
        store_cap(&mut self.mem, target, cap);
        tree::insert(&mut self.mem, source, None, target);
        Ok(())
    }

    /// Moves a capability to the empty slot `target`.
    ///
    /// # Errors
    /// In this order: `EmptySlot`, `SlotInUse`.
    ///
    /// # Panics
    /// If `source` is the root or the header of a dying container, which no
    /// program can name.
    pub fn move_cap(&mut self, source: SlotAddr, target: SlotAddr) -> Result<(), Error> {
        let cap = self.cap(source);
        if cap == Cap::Empty {
            return Err(Error::EmptySlot);
        }
        assert!(
            !matches!(cap, Cap::Root | Cap::Dying { .. }),
            "{source:?} holds no capability that can be moved"
        );
        if self.cap(target) != Cap::Empty {
            return Err(Error::SlotInUse);
        }
        store_cap(&mut self.mem, target, cap);
        tree::replace(&mut self.mem, source, target);
        clear_slot(&mut self.mem, source);
        Ok(())
    }

    /// Empties a slot. If it held the last capability for its object, the object
    /// dies.
    ///
    /// # Panics
    /// If `slot` is the root or the header of a dying container, which no program
    /// can name.
    pub fn delete(&mut self, slot: SlotAddr) {
        container::delete(&mut self.mem, &mut self.watched, slot);
    }

    /// Deletes everything made from the capability in `slot`.
    ///
    /// # Errors
    /// `EmptySlot` if the slot is empty, or becomes empty on the way because the
    /// capability descends from itself.
    pub fn revoke(&mut self, slot: SlotAddr, budget: &mut Budget) -> Result<Progress, Error> {
        loop {
            // The last step may have deleted this capability. An empty slot has
            // no children either, so this check comes first.
            if self.cap(slot) == Cap::Empty {
                return Err(Error::EmptySlot);
            }
            let Some(child) = self.first_child(slot) else {
                return Ok(Progress::Done);
            };
            if !budget.take() {
                return Ok(Progress::Unfinished);
            }
            if !self.is_dying(child) {
                self.delete(child);
            } else if self.empty_next_slot(child) {
                // `slot` may have been in the container that is now gone.
                return Ok(Progress::Unfinished);
            }
        }
    }

    /// Empties dying containers, oldest first. `Done` means that none is left.
    pub fn sweep(&mut self, budget: &mut Budget) -> Progress {
        loop {
            let Some(header) = self.oldest_dying() else {
                return Progress::Done;
            };
            if !budget.take() {
                return Progress::Unfinished;
            }
            self.empty_next_slot(header);
        }
    }

    /// Stops the kernel if an object made at boot covers the root. A program could
    /// otherwise overwrite it, and no invariant would notice before that.
    fn assert_apart_from_root(&self, start: PhysAddr, size: SizeBits) {
        // Both start at a multiple of their size, so the root lies either
        // completely inside or completely outside.
        let root = self.root.address();
        let is_before = root < start;
        assert!(
            is_before || root >= untyped::address(start, size.bytes()),
            "the object at {start:?} covers the root of the derivation tree"
        );
    }

    /// Stores a capability made at boot in the empty slot `target`. It becomes a
    /// child of the root, in the order of the objects' addresses (rule 11).
    fn insert_at_boot(&mut self, target: SlotAddr, object: PhysAddr, cap: Cap) {
        let mut after = None;
        let mut next = self.first_child(self.root);
        while let Some(child) = next {
            let start = match self.cap(child).object() {
                Some((start, _)) => start,
                // The header of a dying container is where its object starts.
                None => child.address(),
            };
            if start > object {
                break;
            }
            after = Some(child);
            next = self.next_sibling(child);
        }
        store_cap(&mut self.mem, target, cap);
        tree::insert(&mut self.mem, self.root, after, target);
    }

    /// Returns the Untyped in `slot`, or `EmptySlot` or `WrongKind`.
    fn untyped(&self, slot: SlotAddr) -> Result<Untyped, Error> {
        match self.cap(slot) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::Untyped {
                start,
                size,
                used,
                device,
            } => Ok(Untyped {
                start,
                size,
                used,
                device,
            }),
            _ => Err(Error::WrongKind),
        }
    }

    /// Finds room for `count` objects of size `object` in the Untyped in
    /// `source`.
    ///
    /// Returns `None` if it had to empty a slot or clear RAM, or needs to and has
    /// no budget. The call must then run again, because the slots it was given
    /// may be gone.
    fn prepare(
        &mut self,
        source: SlotAddr,
        object: SizeBits,
        count: Count,
        budget: &mut Budget,
    ) -> Result<Option<Room>, Error> {
        let mut prepared = false;
        loop {
            // Emptying a slot can delete `source`, so look at it every time.
            let untyped = self.untyped(source)?;
            if untyped.room_from(0, object, count).is_none() {
                return Err(Error::NotEnoughRam);
            }
            let Some(child) = self.first_child(source) else {
                // Device memory is never cleared, so its reset takes no step.
                // Creating the objects replaces the old `used`.
                if untyped.used == 0 || untyped.device {
                    let room = untyped.room_from(0, object, count);
                    return Ok(if prepared { None } else { room });
                }
                if !budget.take() {
                    return Ok(None);
                }
                self.reset_step(source, untyped);
                prepared = true;
                continue;
            };
            let room = untyped.room_from(untyped.used, object, count);
            if room.is_some() {
                return Ok(if prepared { None } else { room });
            }
            if !self.is_dying(child) {
                return Err(Error::NotEnoughRam);
            }
            if !budget.take() || self.empty_next_slot(child) {
                return Ok(None);
            }
            prepared = true;
        }
    }

    /// Clears the last part of the RAM that is not free, at most 4,096 bytes, and
    /// makes it free. The Untyped must have no children (rule 2).
    fn reset_step(&mut self, source: SlotAddr, untyped: Untyped) {
        let used = untyped::after_reset_step(untyped.used);
        let from = untyped::address(untyped.start, used);
        let len = untyped.used.saturating_sub(used);
        assert!(len <= untyped::RESET_STEP, "a step would clear {len} bytes");
        self.mem.clear(from, len);
        store_used(&mut self.mem, source, used);
    }

    /// Makes the objects of a retype. Their RAM is free, so it is all zero
    /// (rule 3). That is what a new object of every type looks like.
    ///
    /// **Not done:** in M3, Threads and PageTables need first values other than
    /// zero.
    fn create(&mut self, source: SlotAddr, kind: ObjectType, target: Slots, room: Room) {
        store_used(&mut self.mem, source, room.used);
        let mut start = room.start;
        let mut index = 0;
        while index < target.count.get() {
            let slot = target.get(index);
            let cap = Cap::for_new_object(kind, start, room.device);
            store_cap(&mut self.mem, slot, cap);
            tree::insert_last(&mut self.mem, source, slot);
            start = untyped::address(start, kind.size().bytes());
            index = index.saturating_add(1);
        }
    }

    /// Reports whether a slot is the header of a dying container.
    fn is_dying(&self, slot: SlotAddr) -> bool {
        matches!(self.cap(slot), Cap::Dying { .. })
    }

    /// Empties one slot of a dying container. Returns `true` if that finished the
    /// container, whose slots must then not be used any more.
    fn empty_next_slot(&mut self, header: SlotAddr) -> bool {
        container::empty_next_slot(&mut self.mem, &mut self.watched, header)
    }

    /// Returns the address of byte `offset` of the Page in `page`, if `len` bytes
    /// from there on lie inside it.
    fn page_bytes(&self, page: SlotAddr, offset: u64, len: usize) -> Result<PhysAddr, Error> {
        let object = match self.cap(page) {
            Cap::Empty => return Err(Error::EmptySlot),
            Cap::Page { device: true, .. } => return Err(Error::DeviceMemory),
            Cap::Page { object, .. } => object,
            _ => return Err(Error::WrongKind),
        };
        let len = u64::try_from(len).map_err(|_| Error::InvalidSize)?;
        match offset.checked_add(len) {
            Some(end) if end <= SizeBits::PAGE.bytes() => Ok(untyped::address(object, offset)),
            _ => Err(Error::InvalidSize),
        }
    }
}

/// Returns slot `index` of a container, or `InvalidSlot` if there is none.
const fn slot_in(object: PhysAddr, container: Container, index: u64) -> Result<SlotAddr, Error> {
    if index >= 1 && index <= container.last_slot() {
        Ok(SlotAddr::in_container(object, index))
    } else {
        Err(Error::InvalidSlot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invariants::check_all;
    use crate::mem::testing::{with_blocks, with_window};

    /// Where the window starts in most tests: a multiple of 64 KiB.
    const START: u64 = 0x40_0000;
    /// The start of the Untyped that the tests retype.
    const RAM: u64 = START + 0x4000;

    fn bits(bits: u8) -> SizeBits {
        SizeBits::new(bits).unwrap()
    }

    fn steps(steps: u32) -> Budget {
        Budget::new(NonZeroU32::new(steps).unwrap())
    }

    /// Runs `test` with a table of 63 slots, whose slot 1 names itself and whose
    /// slot 2 holds an Untyped of 16 KiB at `RAM` that is not clear.
    fn with_core(test: impl FnOnce(&mut Core, SlotAddr)) {
        with_window(START, 8, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START));
            let table = core.boot_table(PhysAddr::new(START + 0x1000), bits(12));
            let source = core.slot(table, 2).unwrap();
            core.boot_untyped(source, PhysAddr::new(RAM), bits(14), false);
            test(&mut core, table);
        });
    }

    /// Calls `retype` until it is finished, one step at a time.
    fn retype(
        core: &mut Core,
        table: SlotAddr,
        kind: ObjectType,
        count: u64,
        target: u64,
    ) -> Result<(), Error> {
        loop {
            let source = core.slot(table, 2)?;
            let target = core.slots(table, target, Count::new(count)?)?;
            if core.retype(source, kind, target, &mut steps(1))? == Progress::Done {
                return Ok(());
            }
        }
    }

    fn used(core: &Core, slot: SlotAddr) -> u64 {
        core.untyped(slot).unwrap().used
    }

    #[test]
    fn a_run_that_clears_ram_does_not_create() {
        with_core(|core, table| {
            let source = core.slot(table, 2).unwrap();
            let target = core.slots(table, 3, Count::new(1).unwrap()).unwrap();
            let mut budget = steps(3);
            let run = core.retype(source, ObjectType::Page, target, &mut budget);
            assert_eq!(run, Ok(Progress::Unfinished));
            assert_eq!(used(core, source), 4096);
            // One step is needed, and the others stay unused.
            let mut budget = steps(10);
            let run = core.retype(source, ObjectType::Page, target, &mut budget);
            assert_eq!(run, Ok(Progress::Unfinished));
            assert_eq!((used(core, source), budget.left()), (0, 9));
            assert_eq!(core.first_child(source), None);
            let run = core.retype(source, ObjectType::Page, target, &mut budget);
            assert_eq!((run, budget.left()), (Ok(Progress::Done), 9));
        });
    }

    #[test]
    fn a_reset_that_stopped_halfway_is_completed_before_placing() {
        with_core(|core, table| {
            let source = core.slot(table, 2).unwrap();
            let target = core.slots(table, 3, Count::new(1).unwrap()).unwrap();
            let _ = core.retype(source, ObjectType::Page, target, &mut steps(1));
            // A page would fit after the part that is still in use.
            assert_eq!(used(core, source), 0x3000);
            retype(core, table, ObjectType::Page, 1, 3).unwrap();
            assert_eq!(used(core, source), 0x1000);
        });
    }

    #[test]
    fn retype_empties_dying_children_until_a_live_one() {
        with_core(|core, table| {
            let table_type = ObjectType::CapTable(bits(12));
            retype(core, table, table_type, 4, 3).unwrap();
            core.delete(core.slot(table, 3).unwrap());
            core.delete(core.slot(table, 5).unwrap());
            let source = core.slot(table, 2).unwrap();
            let full = retype(core, table, ObjectType::Page, 1, 10);
            assert_eq!(full, Err(Error::NotEnoughRam));
            // The first child is finished. The third is behind a live one.
            assert_eq!(core.first_child(source), core.slot(table, 4).ok());
            assert!(core.oldest_dying().is_some());
            core.delete(core.slot(table, 4).unwrap());
            core.delete(core.slot(table, 6).unwrap());
            assert_eq!(retype(core, table, ObjectType::Page, 4, 10), Ok(()));
            assert_eq!(core.oldest_dying(), None);
        });
    }

    #[test]
    fn objects_too_large_for_the_untyped_empty_nothing() {
        with_core(|core, table| {
            retype(core, table, ObjectType::Thread, 1, 3).unwrap();
            core.delete(core.slot(table, 3).unwrap());
            let mut budget = steps(9);
            let source = core.slot(table, 2).unwrap();
            let target = core.slots(table, 3, Count::new(5).unwrap()).unwrap();
            let run = core.retype(source, ObjectType::Page, target, &mut budget);
            assert_eq!((run, budget.left()), (Err(Error::NotEnoughRam), 9));
            assert!(core.oldest_dying().is_some());
        });
    }

    #[test]
    fn resetting_device_memory_takes_no_step() {
        with_core(|core, table| {
            let source = core.slot(table, 20).unwrap();
            core.boot_untyped(source, PhysAddr::new(1 << 40), bits(20), true);
            let target = core.slots(table, 21, Count::new(2).unwrap()).unwrap();
            let mut budget = steps(1);
            let run = core.retype(source, ObjectType::Reply, target, &mut budget);
            assert_eq!(run, Err(Error::DeviceMemory));
            let run = core.retype(source, ObjectType::Page, target, &mut budget);
            assert_eq!((run, budget.left()), (Ok(Progress::Done), 1));
            assert_eq!(used(core, source), 0x2000);
            core.delete(core.slot(table, 21).unwrap());
        });
    }

    #[test]
    fn deleting_a_copy_hands_its_children_to_its_parent_in_place() {
        with_core(|core, table| {
            retype(core, table, ObjectType::Endpoint, 3, 3).unwrap();
            let slot = |core: &Core, index| core.slot(table, index).unwrap();
            let middle = slot(core, 4);
            for (source, target) in [(4, 10), (10, 11), (10, 12)] {
                let (source, target) = (slot(core, source), slot(core, target));
                core.copy(source, target, Rights::ALL, 0).unwrap();
            }
            core.delete(middle);
            assert_eq!(core.next_sibling(slot(core, 3)), Some(slot(core, 10)));
            core.delete(slot(core, 10));
            // The later copy is the first child.
            assert_eq!(core.next_sibling(slot(core, 3)), Some(slot(core, 12)));
            assert_eq!(core.next_sibling(slot(core, 12)), Some(slot(core, 11)));
            assert_eq!(core.next_sibling(slot(core, 11)), Some(slot(core, 5)));
            assert_eq!(core.next_sibling(slot(core, 5)), None);
        });
    }

    #[test]
    fn retype_refuses_a_table_without_slots() {
        with_core(|core, table| {
            let source = core.slot(table, 2).unwrap();
            let target = core.slots(table, 3, Count::new(1).unwrap()).unwrap();
            for kind in [ObjectType::CapTable(bits(6)), ObjectType::Untyped(bits(5))] {
                let run = core.retype(source, kind, target, &mut steps(1));
                assert_eq!(run, Err(Error::InvalidSize));
            }
        });
    }

    #[test]
    #[should_panic(expected = "holds no capability that can be deleted")]
    fn the_root_cannot_be_deleted() {
        with_core(|core, _| core.delete(core.root()));
    }

    #[test]
    #[should_panic(expected = "holds no capability that can be moved")]
    fn the_root_cannot_be_moved() {
        with_core(|core, table| {
            let target = core.slot(table, 9).unwrap();
            let _ = core.move_cap(core.root(), target);
        });
    }

    #[test]
    fn a_sibling_on_either_side_keeps_an_object_alive() {
        // Which of the two copies goes first decides whether the other one is
        // the next or the previous sibling.
        for (first, last) in [(10, 11), (11, 10)] {
            with_core(|core, table| {
                retype(core, table, ObjectType::CapTable(bits(7)), 1, 3).unwrap();
                let slot = |core: &Core, index| core.slot(table, index).unwrap();
                for target in [10, 11] {
                    let (source, target) = (slot(core, 3), slot(core, target));
                    core.copy(source, target, Rights::ALL, 0).unwrap();
                }
                core.delete(slot(core, 3));
                core.delete(slot(core, first));
                assert_eq!(core.oldest_dying(), None);
                core.delete(slot(core, last));
                assert!(core.oldest_dying().is_some());
            });
        }
    }

    #[test]
    fn a_dying_table_can_change_its_own_neighbours() {
        with_core(|core, table| {
            // Tables A and B are neighbours in the tree. A holds the last
            // capability for B, so B joins the list while A is being emptied.
            retype(core, table, ObjectType::CapTable(bits(7)), 2, 3).unwrap();
            let a = core.slot(table, 3).unwrap();
            let inside = core.slot(a, 1).unwrap();
            core.move_cap(core.slot(table, 4).unwrap(), inside).unwrap();
            core.delete(a);
            assert_eq!(core.sweep(&mut steps(1)), Progress::Unfinished);
            let b = PhysAddr::new(RAM + 128);
            assert_eq!(core.oldest_dying().map(SlotAddr::address), Some(b));
            assert_eq!(core.sweep(&mut steps(1)), Progress::Done);
            assert_eq!(core.first_child(core.slot(table, 2).unwrap()), None);
        });
    }

    #[test]
    fn revoke_notices_that_it_deleted_its_own_capability() {
        with_core(|core, table| {
            retype(core, table, ObjectType::CapTable(bits(8)), 1, 3).unwrap();
            let inner = core.slot(table, 3).unwrap();
            let moved = core.slot(inner, 1).unwrap();
            core.move_cap(core.slot(table, 2).unwrap(), moved).unwrap();
            // The first step kills the table and the second empties the slot. The
            // table has three slots, so it is not finished yet.
            let run = core.revoke(moved, &mut steps(9));
            assert_eq!(run, Err(Error::EmptySlot));
            assert!(core.oldest_dying().is_some());
        });
    }

    #[test]
    fn revoke_ends_its_run_when_it_finishes_a_container() {
        with_core(|core, table| {
            retype(core, table, ObjectType::Thread, 2, 3).unwrap();
            let source = core.slot(table, 2).unwrap();
            let mut budget = steps(100);
            // Each Thread takes one step to die and three to empty.
            let run = core.revoke(source, &mut budget);
            assert_eq!((run, budget.left()), (Ok(Progress::Unfinished), 96));
            let run = core.revoke(source, &mut budget);
            assert_eq!((run, budget.left()), (Ok(Progress::Unfinished), 92));
            let run = core.revoke(source, &mut budget);
            assert_eq!((run, budget.left()), (Ok(Progress::Done), 92));
        });
    }

    #[test]
    fn boot_capabilities_are_in_address_order() {
        with_window(0, 8, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(0x1000));
            let table = core.boot_table(PhysAddr::new(0x4000), bits(12));
            for (index, start) in [(2, 0x6000), (3, 0x0), (4, 0x5000)] {
                let target = core.slot(table, index).unwrap();
                core.boot_untyped(target, PhysAddr::new(start), bits(12), false);
            }
            let mut next = core.first_child(core.root());
            for index in [3, 1, 4, 2] {
                assert_eq!(next, core.slot(table, index).ok());
                next = core.next_sibling(next.unwrap());
            }
            assert_eq!(next, None);
        });
    }

    /// Boots a Thread in slot 3 and a PageTable in slot 4 of the table, and gives
    /// the Thread the table as its own.
    fn with_thread(test: impl FnOnce(&mut Core, SlotAddr)) {
        with_core(|core, table| {
            let slot = |core: &Core, index| core.slot(table, index).unwrap();
            let thread = slot(core, 3);
            // Between the root and the table.
            core.boot_object(thread, BootObject::Thread, PhysAddr::new(START + 0x800));
            let page_table = PhysAddr::new(START + 0x3000);
            core.boot_object(slot(core, 4), BootObject::PageTable, page_table);
            let own = core.thread_slot(thread, 1).unwrap();
            core.copy(table, own, Rights::ALL, 0).unwrap();
            core.set_current(thread).unwrap();
            test(core, table);
        });
    }

    #[test]
    fn boot_objects_join_the_tree_in_address_order() {
        with_thread(|core, table| {
            assert_eq!(check_all(core), Ok(()));
            let mut next = core.first_child(core.root());
            // The Thread, the table, the PageTable, the Untyped.
            for index in [3, 1, 4, 2] {
                assert_eq!(next, core.slot(table, index).ok());
                next = core.next_sibling(next.unwrap());
            }
            assert_eq!(next, None);
        });
    }

    #[test]
    fn boot_clears_a_thread_and_keeps_a_page_table() {
        with_thread(|core, _| {
            // The window starts with 0xee everywhere.
            let state = PhysAddr::new(START + 0x800 + 256);
            assert!(core.mem().is_zero(state, 2048 - 256));
            for offset in [0, 4095] {
                let at = PhysAddr::new(START + 0x3000 + offset);
                assert_eq!(core.mem().read_byte(at), 0xee);
            }
        });
    }

    /// Makes an object at `start`, next to a root at 0x40_1000.
    fn boot_one_object(kind: BootObject, start: u64) {
        with_window(START, 8, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START + 0x1000));
            let table = core.boot_table(PhysAddr::new(RAM), bits(12));
            let target = core.slot(table, 2).unwrap();
            core.boot_object(target, kind, PhysAddr::new(start));
        });
    }

    #[test]
    fn boot_accepts_objects_next_to_the_root() {
        boot_one_object(BootObject::Thread, START + 0x800);
        boot_one_object(BootObject::Thread, START + 0x1800);
        boot_one_object(BootObject::PageTable, START + 0x2000);
    }

    #[test]
    #[should_panic(expected = "covers the root")]
    fn boot_refuses_a_thread_that_covers_the_root() {
        boot_one_object(BootObject::Thread, START + 0x1000);
    }

    #[test]
    #[should_panic(expected = "covers the root")]
    fn boot_refuses_a_page_table_that_covers_the_root() {
        boot_one_object(BootObject::PageTable, START + 0x1000);
    }

    #[test]
    #[should_panic(expected = "no Thread fits")]
    fn boot_refuses_a_thread_that_is_not_aligned() {
        boot_one_object(BootObject::Thread, START + 0x2400);
    }

    #[test]
    #[should_panic(expected = "no PageTable fits")]
    fn boot_refuses_a_page_table_that_is_not_aligned() {
        boot_one_object(BootObject::PageTable, START + 0x2800);
    }

    #[test]
    #[should_panic(expected = "not inside the window")]
    fn boot_refuses_an_object_outside_the_window() {
        boot_one_object(BootObject::PageTable, START + 0x8000);
    }

    #[test]
    #[should_panic(expected = "already holds a capability")]
    fn boot_refuses_a_slot_in_use() {
        with_core(|core, table| {
            core.boot_object(table, BootObject::Thread, PhysAddr::new(START + 0x800));
        });
    }

    #[test]
    fn only_a_thread_can_become_the_current_one() {
        with_core(|core, table| {
            assert_eq!(core.current(), None);
            assert_eq!(core.find(SlotName::own(1)), Err(Error::EmptySlot));
            retype(core, table, ObjectType::Thread, 1, 5).unwrap();
            let slot = |core: &Core, index| core.slot(table, index).unwrap();
            core.set_current(slot(core, 5)).unwrap();
            assert_eq!(core.current(), Some(PhysAddr::new(RAM)));
            assert_eq!(core.set_current(slot(core, 6)), Err(Error::EmptySlot));
            assert_eq!(core.set_current(table), Err(Error::WrongKind));
            assert_eq!(core.current(), Some(PhysAddr::new(RAM)));
        });
    }

    #[test]
    fn the_current_thread_lives_as_long_as_any_capability_for_it() {
        with_thread(|core, table| {
            let slot = |core: &Core, index| core.slot(table, index).unwrap();
            let thread = core.current();
            assert!(thread.is_some());
            core.copy(slot(core, 3), slot(core, 10), Rights::ALL, 0)
                .unwrap();
            core.delete(slot(core, 3));
            core.move_cap(slot(core, 10), slot(core, 11)).unwrap();
            assert_eq!(core.current(), thread);
            core.delete(slot(core, 11));
            assert_eq!(core.current(), None);
            // It is dying, but its slots are not empty yet.
            assert!(core.oldest_dying().is_some());
            assert_eq!(core.find(SlotName::own(1)), Err(Error::EmptySlot));
        });
    }

    #[test]
    fn the_death_of_another_object_keeps_the_current_thread() {
        with_thread(|core, table| {
            // A table and a second Thread, one after the other in the same RAM.
            for kind in [ObjectType::CapTable(bits(11)), ObjectType::Thread] {
                retype(core, table, kind, 1, 10).unwrap();
                core.delete(core.slot(table, 10).unwrap());
                assert!(core.current().is_some());
                assert_eq!(core.sweep(&mut steps(100)), Progress::Done);
                assert!(core.current().is_some());
            }
        });
    }

    #[test]
    fn sweep_can_end_the_current_thread() {
        with_thread(|core, table| {
            retype(core, table, ObjectType::CapTable(bits(8)), 1, 10).unwrap();
            let slot = |core: &Core, index| core.slot(table, index).unwrap();
            let inside = core.slot(slot(core, 10), 2).unwrap();
            core.move_cap(slot(core, 3), inside).unwrap();
            core.delete(slot(core, 10));
            // The capability in the dying table still counts.
            assert_eq!(core.sweep(&mut steps(1)), Progress::Unfinished);
            assert!(core.current().is_some());
            assert_eq!(core.sweep(&mut steps(1)), Progress::Unfinished);
            assert_eq!(core.current(), None);
        });
    }

    #[test]
    fn names_are_resolved_through_slot_1_of_the_current_thread() {
        with_thread(|core, table| {
            retype(core, table, ObjectType::CapTable(bits(8)), 1, 8).unwrap();
            let slot = |core: &Core, index| core.slot(table, index).unwrap();
            assert_eq!(core.find(SlotName::own(5)), core.slot(table, 5));
            let inner = core.slot(slot(core, 8), 3);
            assert_eq!(core.find(SlotName::new(8, 3)), inner);
            // Slot 1 of the table names the table itself.
            assert_eq!(core.find(SlotName::new(1, 5)), core.slot(table, 5));
            for (table, index, error) in [
                (0, 0, Error::InvalidSlot),
                (0, 64, Error::InvalidSlot),
                (64, 1, Error::InvalidSlot),
                (u32::MAX, u32::MAX, Error::InvalidSlot),
                (8, 4, Error::InvalidSlot),
                (9, 0, Error::EmptySlot),
                (3, 1, Error::WrongKind),
                (2, 0, Error::WrongKind),
            ] {
                assert_eq!(core.find(SlotName::new(table, index)), Err(error));
            }
        });
    }

    #[test]
    fn a_thread_without_a_table_finds_nothing() {
        with_thread(|core, table| {
            let own = core.thread_slot(core.slot(table, 3).unwrap(), 1).unwrap();
            core.delete(own);
            for name in [SlotName::own(5), SlotName::own(0), SlotName::new(1, 5)] {
                assert_eq!(core.find(name), Err(Error::EmptySlot));
            }
            core.copy(core.slot(table, 4).unwrap(), own, Rights::ALL, 0)
                .unwrap();
            assert_eq!(core.find(SlotName::own(5)), Err(Error::WrongKind));
        });
    }

    #[test]
    fn objects_can_lie_in_different_blocks() {
        with_blocks(&[(START, 2), (0x4000, 2), (START + 0x4000, 4)], |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START));
            let table = core.boot_table(PhysAddr::new(0x4000), bits(12));
            let thread = core.slot(table, 3).unwrap();
            core.boot_object(thread, BootObject::Thread, PhysAddr::new(START + 0x1000));
            let source = core.slot(table, 2).unwrap();
            core.boot_untyped(source, PhysAddr::new(RAM), bits(14), false);
            retype(&mut core, table, ObjectType::Page, 4, 10).unwrap();
            assert_eq!(check_all(&core), Ok(()));
            assert_eq!(core.revoke(source, &mut steps(9)), Ok(Progress::Done));
            assert_eq!(check_all(&core), Ok(()));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks many slots, and Miri is slow")]
    fn the_blocks_together_limit_the_number_of_slots() {
        // The last block has room for 64 slots. The tree has 67.
        with_blocks(&[(START, 1), (0x4000, 1), (0x8000, 1)], |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START));
            let table = core.boot_table(PhysAddr::new(0x4000), bits(12));
            let thread = core.slot(table, 2).unwrap();
            core.boot_object(thread, BootObject::Thread, PhysAddr::new(START + 0x800));
            for index in 3..=63 {
                let target = core.slot(table, index).unwrap();
                core.copy(table, target, Rights::ALL, 0).unwrap();
            }
            for index in 1..=3 {
                let target = core.thread_slot(thread, index).unwrap();
                core.copy(table, target, Rights::ALL, 0).unwrap();
            }
            assert_eq!(check_all(&core), Ok(()));
        });
    }

    #[test]
    #[should_panic(expected = "not inside the window")]
    fn boot_refuses_ram_with_a_hole() {
        with_blocks(&[(START, 1), (START + 0x2000, 1)], |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START));
            let table = core.boot_table(PhysAddr::new(START + 0x800), bits(11));
            let target = core.slot(table, 2).unwrap();
            core.boot_untyped(target, PhysAddr::new(START + 0x2000), bits(13), false);
        });
    }

    /// Makes an Untyped of 4 KiB at `start`, next to a root at 0x40_1000.
    fn boot_one(start: u64, device: bool) {
        with_window(START, 8, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START + 0x1000));
            let table = core.boot_table(PhysAddr::new(RAM), bits(12));
            let target = core.slot(table, 2).unwrap();
            core.boot_untyped(target, PhysAddr::new(start), bits(12), device);
        });
    }

    #[test]
    fn boot_accepts_ram_next_to_the_root() {
        boot_one(START, false);
        boot_one(START + 0x2000, false);
    }

    #[test]
    #[should_panic(expected = "covers the root")]
    fn boot_refuses_ram_that_covers_the_root() {
        boot_one(START + 0x1000, false);
    }

    #[test]
    #[should_panic(expected = "covers the root")]
    fn boot_refuses_device_memory_that_covers_the_root() {
        boot_one(START + 0x1000, true);
    }

    #[test]
    #[should_panic(expected = "no Untyped fits")]
    fn boot_refuses_an_untyped_that_is_not_aligned() {
        boot_one(START + 0x2040, false);
    }

    #[test]
    #[should_panic(expected = "not inside the window")]
    fn boot_refuses_ram_outside_the_window() {
        boot_one(START + 0x8000, false);
    }

    #[test]
    fn a_container_at_address_0_can_die() {
        with_window(0, 8, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(0x1000));
            let table = core.boot_table(PhysAddr::new(0x4000), bits(12));
            let source = core.slot(table, 2).unwrap();
            core.boot_untyped(source, PhysAddr::new(0), bits(12), false);
            retype(&mut core, table, ObjectType::Thread, 1, 3).unwrap();
            core.delete(core.slot(table, 3).unwrap());
            let header = SlotAddr::new(PhysAddr::new(0));
            assert_eq!(core.first_child(source), Some(header));
            assert_eq!(core.sweep(&mut steps(3)), Progress::Done);
            assert_eq!(core.first_child(source), None);
        });
    }

    #[test]
    fn page_contents_are_checked_against_the_page() {
        with_core(|core, table| {
            retype(core, table, ObjectType::Page, 1, 3).unwrap();
            let page = core.slot(table, 3).unwrap();
            core.write_page(page, 4094, &[1, 2]).unwrap();
            let mut bytes = [9; 3];
            core.read_page(page, 4093, &mut bytes).unwrap();
            assert_eq!(bytes, [0, 1, 2]);
            assert_eq!(core.write_page(page, 4096, &[]), Ok(()));
            let past = core.read_page(page, 4094, &mut bytes);
            assert_eq!(past, Err(Error::InvalidSize));
            let far = core.read_page(page, u64::MAX, &mut bytes);
            assert_eq!(far, Err(Error::InvalidSize));
            assert_eq!(core.write_page(table, 0, &[1]), Err(Error::WrongKind));
        });
    }
}
