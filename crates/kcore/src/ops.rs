//! The operations on objects and capabilities, as `docs/spec/syscalls.md`
//! specifies them, and what the kernel asks the core on every entry. Those that
//! pass messages and signals are in `message`, and those for devices in `device`.

use core::num::NonZeroU32;

use abi::{Error, SlotName};

use crate::addr::{PhysAddr, ProgramAddr, SizeBits};
use crate::cap::{Cap, Container, Mapping, ObjectType, Reader, Rights, ThreadSize};
use crate::container::{self, Watched};
use crate::device::Devices;
use crate::iommu::connections::Connections;
use crate::iommu::is_refused;
use crate::machine::{Machine, REGISTERS, VECTOR_BYTES};
use crate::mem::{Window, limit};
use crate::paging::{self, ENTRIES, Place};
use crate::slot::{Links, SlotAddr, clear_slot, load_cap, load_links, store_cap, store_used};
use crate::thread::{self, Priority, Scheduler, State};
use crate::tree;
use crate::untyped;

/// How many steps a call may still take before it must let interrupts in.
#[derive(Debug)]
pub struct Budget(u32);

impl Budget {
    /// How many more steps finishing a PageTable or AddressSpace uses up. The
    /// kernel looks at up to 512 entries, which takes about as long as this many
    /// other steps.
    const FOR_TABLE: u32 = 32;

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
    pub(crate) const fn take(&mut self) -> bool {
        match self.0.checked_sub(1) {
            Some(left) => {
                self.0 = left;
                true
            }
            None => false,
        }
    }

    /// Uses up the steps for finishing a table, or what is left. The table is
    /// finished already, so this cannot fail.
    const fn take_for_table(&mut self) {
        self.0 = self.0.saturating_sub(Self::FOR_TABLE);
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
    /// A Thread of 2,048 bytes with empty slots.
    Thread,
    /// An AddressSpace whose entries for programs the kernel has already filled.
    AddressSpace,
}

/// What the kernel must do to protect others from the Thread that runs next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub struct Protect {
    /// Let the processor forget its guesses before the Thread runs. Another one has run since
    /// it last did, or it has never run.
    pub forget: bool,
    /// The Thread is untrusted. When the kernel is entered next, the processor must forget
    /// its guesses before the first jump that depends on them. Its buffers must be cleared
    /// before each return to the Thread, if this processor needs that.
    pub is_marked: bool,
}

impl Protect {
    /// For a Thread without a mark.
    const NOTHING: Self = Self {
        forget: false,
        is_marked: false,
    };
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
    /// The dying objects, the Threads that run or are Ready, the owner of the vector
    /// registers, and whether old translations must go.
    watched: Watched,
    /// What the processor wants its tables and registers to look like.
    machine: Machine,
    /// The sources of interrupts, and which of them are connected.
    devices: Devices,
    /// Which devices can reach something, and what the IOMMUs know about it.
    connections: Connections,
}

impl Core {
    /// Starts with no objects, and uses the 64 bytes at `root` for the top of
    /// the derivation tree. With IOMMUs, also makes the kernel's table for connected
    /// devices.
    ///
    /// # Panics
    /// If `root` is not a multiple of 64, or not inside `mem`. If the table for devices is
    /// at an address that [`Core::boot_table`] would not accept. If a position in
    /// `machine` is out of range, one of its formats uses bits of the address, the
    /// vector registers do not fit in a Thread, the clock has an impossible speed, or a
    /// turn has no length.
    #[must_use]
    pub fn new(mut mem: Window, root: PhysAddr, machine: Machine) -> Self {
        machine.assert_valid();
        assert!(
            root.is_aligned(SizeBits::SMALL_OBJECT),
            "{root:?} is not a slot"
        );
        let root = SlotAddr::new(root);
        clear_slot(&mut mem, root);
        store_cap(&mut mem, root, Cap::Root);
        let table = machine.iommu.map(|iommu| iommu.table);
        if machine.iommu.is_some_and(|iommu| iommu.reads_past_caches()) {
            mem.start_writing_back();
        }
        let mut core = Self {
            mem,
            root,
            watched: Watched::new(&machine),
            machine,
            devices: Devices::NONE,
            connections: Connections::new(table),
        };
        if let Some(table) = table {
            core.boot_table(table, SizeBits::CONNECTED_DEVICES);
        }
        core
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
    /// It must not overlap any other object. Device memory lies outside the window,
    /// since the kernel never touches it.
    ///
    /// # Panics
    /// If `target` is not empty, if the Untyped is smaller than 64 bytes, not at
    /// a multiple of its size or reaches past the last 64-bit address, if it is
    /// ordinary RAM outside the window, if it covers the root, or if it is device
    /// memory that shares a byte with the window (rule 24).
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
        assert!(
            !device || self.mem.is_apart_from(start, size.bytes()),
            "the device memory at {start:?} overlaps the window"
        );
        let cap = Cap::Untyped {
            start,
            size,
            used: size.bytes(),
            device,
        };
        self.insert_at_boot(target, start, cap);
    }

    /// Makes a Thread or AddressSpace by hand at `object`, and puts a capability
    /// for it into the empty slot `target`.
    ///
    /// A Thread has 2,048 bytes. This call clears them first, and gives it the same
    /// registers as a Thread made by `retype`.
    ///
    /// Leaves the entries for programs in an AddressSpace as they are, because
    /// the kernel has already filled them and may be running on this table. The
    /// tables below take 8,192 bytes each, and the kernel must have cleared all of
    /// them before it filled any entry. This call writes the back links of all
    /// these tables, and the kernel's half of the AddressSpace.
    ///
    /// Neither the object nor the tables and Pages below it may overlap any other
    /// object.
    ///
    /// # Panics
    /// If `target` is not empty. If the object or a table below it is not at a
    /// multiple of its size or not inside the window. If the object covers the
    /// root.
    pub fn boot_object(&mut self, target: SlotAddr, kind: BootObject, object: PhysAddr) {
        assert!(
            self.cap(target) == Cap::Empty,
            "{target:?} already holds a capability"
        );
        let (size, cap) = match kind {
            BootObject::Thread => {
                let size = ThreadSize::Small;
                (size.bits(), Cap::Thread { object, size })
            }
            BootObject::AddressSpace => (SizeBits::TABLE, Cap::AddressSpace { object }),
        };
        assert!(object.is_aligned(size), "no {kind:?} fits at {object:?}");
        assert!(
            self.mem.contains(object, size.bytes()),
            "the RAM at {object:?} is not inside the window"
        );
        self.assert_apart_from_root(object, size);
        match kind {
            BootObject::Thread => self.mem.clear(object, size.bytes()),
            BootObject::AddressSpace => paging::mark_boot_tables(&mut self.mem, object),
        }
        self.write_first_values(cap);
        self.insert_at_boot(target, object, cap);
    }

    /// Boot only. Gives a Thread this priority and starts it. The kernel calls
    /// [`Core::attach`] and [`Core::set_registers`] before, and
    /// [`Core::schedule`] after.
    ///
    /// The core remembers the Thread, not the slot. So the capability can be moved
    /// or deleted as long as another one for the Thread exists.
    ///
    /// # Errors
    /// As [`Core::start`]. The priority then stays the same.
    pub fn boot_start(&mut self, thread: SlotAddr, priority: Priority) -> Result<(), Error> {
        self.ensure_can_start(self.thread(thread)?)?;
        self.set_priority(thread, priority)?;
        self.start(thread)
    }

    /// Returns the address of the Thread that is Running, or `None` if there is
    /// none.
    ///
    /// Only [`Core::schedule`] chooses a Thread. The current one stops being
    /// current when it dies, in the step that deletes its last capability, which
    /// `delete`, `revoke`, `retype` and `sweep` can do. The same goes for `stop`,
    /// `yield_now` and `fault`, and for the calls that make it wait: `send`,
    /// `call`, `recv`, `reply_recv` and `wait`.
    #[must_use]
    pub const fn current(&self) -> Option<PhysAddr> {
        self.watched.threads.current()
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

    /// Finds the slot that `thread` calls `name`, whether or not it is current. A
    /// message can pass while its sender or its receiver waits.
    ///
    /// `thread` is the address of a live Thread.
    ///
    /// # Errors
    /// As [`Core::find`].
    pub fn find_for(&self, thread: PhysAddr, name: SlotName) -> Result<SlotAddr, Error> {
        self.slot(self.find_table_for(thread, name)?, name.index())
    }

    /// Finds the slot whose capability names the table in `name`. Does not check
    /// that it holds a CapTable: [`Core::slot`] and [`Core::slots`] do that.
    ///
    /// # Errors
    /// `InvalidSlot`, `EmptySlot` or `WrongKind` if there is no such slot.
    pub(crate) fn find_table(&self, name: SlotName) -> Result<SlotAddr, Error> {
        match self.current() {
            Some(thread) => self.find_table_for(thread, name),
            None => Err(Error::EmptySlot),
        }
    }

    /// Does the same as [`Core::find_table`] for a name that `thread` uses.
    fn find_table_for(&self, thread: PhysAddr, name: SlotName) -> Result<SlotAddr, Error> {
        let own = SlotAddr::in_container(thread, 1);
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
        let start = self.slot(table, first)?;
        // `count` is at least 1. If the last slot exists, so do all before it.
        let others = count.get().saturating_sub(1);
        let last = first.checked_add(others).ok_or(Error::InvalidSlot)?;
        let last = self.slot(table, last)?;
        // The number of the last one is limited now, also in a wrong guess. It is 0 then, so
        // nothing is left between both, and only one slot counts.
        let bytes = last.address().raw().saturating_sub(start.address().raw());
        let count = Count((bytes / SlotAddr::SIZE).saturating_add(1));
        Ok(Slots {
            first: start,
            count,
        })
    }

    /// Finds slot 1, 2 or 3 of the Thread that the capability in `thread` names.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `thread` does not hold a Thread, then
    /// `InvalidSlot` for any other index.
    pub fn thread_slot(&self, thread: SlotAddr, index: u64) -> Result<SlotAddr, Error> {
        match self.cap(thread) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::Thread { object, size } => slot_in(object, Container::Thread(size), index),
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

    /// Returns the RAM together with what the kernel remembers outside of it, for
    /// functions that change both.
    pub(crate) const fn parts(&mut self) -> (&mut Window, &mut Watched) {
        (&mut self.mem, &mut self.watched)
    }

    /// Returns what the core watches, to look at it.
    pub(crate) const fn watched(&self) -> &Watched {
        &self.watched
    }

    /// Returns the formats of the processor.
    pub(crate) const fn machine(&self) -> &Machine {
        &self.machine
    }

    /// Returns what the core knows about the sources of interrupts.
    pub(crate) const fn devices(&self) -> &Devices {
        &self.devices
    }

    /// Returns the same, to change it.
    pub(crate) const fn devices_mut(&mut self) -> &mut Devices {
        &mut self.devices
    }

    /// Returns which devices are connected.
    pub(crate) const fn connections(&self) -> &Connections {
        &self.connections
    }

    /// Returns the same, to change it.
    pub(crate) const fn connections_mut(&mut self) -> &mut Connections {
        &mut self.connections
    }

    /// Returns which Threads run and are Ready.
    pub(crate) const fn threads(&self) -> &Scheduler {
        &self.watched.threads
    }

    /// Returns the same, to change it.
    pub(crate) const fn threads_mut(&mut self) -> &mut Scheduler {
        &mut self.watched.threads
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
    /// the headers of dying objects.
    #[must_use]
    pub fn first_child(&self, slot: SlotAddr) -> Option<SlotAddr> {
        self.links(slot).first_child
    }

    /// Returns the next child of the same parent.
    #[must_use]
    pub fn next_sibling(&self, slot: SlotAddr) -> Option<SlotAddr> {
        tree::next_sibling(&self.mem, slot)
    }

    /// Returns the header of the dying object that [`Core::sweep`] empties first.
    /// Endpoints and Notifications come before CapTables and Threads.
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
    /// No RAM is cleared while old translations must go. So whoever repeats an
    /// unfinished call must call [`Core::take_flush`] before that, or the call
    /// never gets further.
    ///
    /// # Errors
    /// In this order: `InvalidSize` for a size that [`ObjectType::new`] refuses, or
    /// for a Thread of 4,096 bytes if the processor has nothing to put there,
    /// `EmptySlot` or `WrongKind` if `source` does not hold an Untyped,
    /// `DeviceMemory`, `SlotInUse`, `NotEnoughRam`.
    pub fn retype(
        &mut self,
        source: SlotAddr,
        kind: ObjectType,
        target: Slots,
        budget: &mut Budget,
    ) -> Result<Progress, Error> {
        self.check_size(kind)?;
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

    /// Fails with `InvalidSize` if no object of this type and size can be made.
    pub(crate) const fn check_size(&self, kind: ObjectType) -> Result<(), Error> {
        let needs_large = matches!(kind, ObjectType::Thread(ThreadSize::Large));
        let has_large = self.machine.vectors.large != 0;
        // A CapTable without slots would be emptied past its own end.
        if kind.has_allowed_size() && (has_large || !needs_large) {
            Ok(())
        } else {
            Err(Error::InvalidSize)
        }
    }

    /// Puts a second capability for the same object into the empty slot
    /// `target`, with at most the given rights. A `badge` of 0 keeps the
    /// source's badge. The copy of a Page is not mapped.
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
        let cap = self.copyable(source)?.copy_with_at_most(rights);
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

    /// Returns the capability in `source` if it can be copied.
    ///
    /// # Errors
    /// `EmptySlot`, or `CannotCopy` for an Untyped or a PageTable.
    pub(crate) fn copyable(&self, source: SlotAddr) -> Result<Cap, Error> {
        match self.cap(source) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::Untyped { .. } | Cap::PageTable { .. } | Cap::Root | Cap::Dying { .. } => {
                Err(Error::CannotCopy)
            }
            cap @ (Cap::CapTable { .. }
            | Cap::Thread { .. }
            | Cap::Endpoint { .. }
            | Cap::Notification { .. }
            | Cap::Reply { .. }
            | Cap::AddressSpace { .. }
            | Cap::DeviceSpace { .. }
            | Cap::Page { .. }
            | Cap::Interrupts { .. }
            | Cap::Ports { .. }
            | Cap::Shares { .. }
            | Cap::Devices { .. }) => Ok(cap),
        }
    }

    /// Moves a capability to the empty slot `target`. It keeps its mapping.
    ///
    /// # Errors
    /// In this order: `EmptySlot`, `SlotInUse`.
    ///
    /// # Panics
    /// If `source` is the root or the header of a dying object, which no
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
        if let Some(entry) = cap.mapped() {
            paging::follow_move(&mut self.mem, entry, target);
        }
        tree::replace(&mut self.mem, source, target);
        clear_slot(&mut self.mem, source);
        Ok(())
    }

    /// Empties a slot. A mapping of the capability goes with it. If it was the last
    /// capability for its object, the object dies.
    ///
    /// # Panics
    /// If `slot` is the root or the header of a dying object, which no program
    /// can name.
    pub fn delete(&mut self, slot: SlotAddr) {
        // One table is short enough for a call without a budget.
        let _table_finished = container::delete(&mut self.mem, &mut self.watched, slot);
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
                if container::delete(&mut self.mem, &mut self.watched, child) {
                    budget.take_for_table();
                }
            } else if self.empty_one_step(child, budget) {
                // `slot` may have been in the object that is now gone.
                return Ok(Progress::Unfinished);
            }
        }
    }

    /// Empties dying objects in turns, one step each: a slot of a CapTable or Thread,
    /// or one wait at an Endpoint or Notification. `Done` means that none is left.
    ///
    /// This can make Threads Ready. So the kernel also calls it when no Thread can
    /// run.
    pub fn sweep(&mut self, budget: &mut Budget) -> Progress {
        loop {
            let Some(header) = self.oldest_dying() else {
                return Progress::Done;
            };
            if !budget.take() {
                return Progress::Unfinished;
            }
            if !self.empty_one_step(header, budget) {
                self.watched.dying.postpone(&mut self.mem, header);
            }
        }
    }

    /// Makes the Page in `page` visible at `address` in the AddressSpace or DeviceSpace in
    /// `space`. `access` includes Read: `calls` checks that, and that no bit is
    /// unknown. With `combine`, the processor may collect writes.
    ///
    /// # Errors
    /// In this order: `InvalidAddress` if no Page can start at `address`,
    /// `InvalidAccess` without Read, `EmptySlot`
    /// or `WrongKind` for `page` and then for `space`. Then for a DeviceSpace:
    /// `InvalidAddress` if [no device](is_refused) can use the address, and
    /// `InvalidAccess` for more than Read and Write or for device memory. Then
    /// `InvalidAccess` for a right that the capability lacks or for `combine` with RAM,
    /// `AlreadyMapped`, `NoPageTable`, `AddressInUse`.
    pub fn map_page(
        &mut self,
        page: SlotAddr,
        space: SlotAddr,
        address: ProgramAddr,
        access: Rights,
        combine: bool,
    ) -> Result<(), Error> {
        if !address.is_page_start() {
            return Err(Error::InvalidAddress);
        }
        if !access.read {
            return Err(Error::InvalidAccess);
        }
        let (object, rights, device, mapped) = match self.cap(page) {
            Cap::Empty => return Err(Error::EmptySlot),
            Cap::Page {
                object,
                rights,
                device,
                mapped,
            } => (object, rights, device, mapped),
            _ => return Err(Error::WrongKind),
        };
        let (top, reader) = self.top_of(space)?;
        if reader == Reader::Iommu {
            if is_refused(address) {
                return Err(Error::InvalidAddress);
            }
            if access.extra || combine || device {
                return Err(Error::InvalidAccess);
            }
        }
        if !rights.include(access) || (combine && !device) {
            return Err(Error::InvalidAccess);
        }
        if mapped.is_some() {
            return Err(Error::AlreadyMapped);
        }
        let entry = paging::place_for_page(&self.mem, top, address)?;
        let format = &self.machine.tables;
        let value = match reader {
            Reader::Processor if combine => format.combining_entry(object, access),
            Reader::Processor => format.page_entry(object, access, device),
            Reader::Iommu => self.machine.device_tables.page_entry(object, access),
        };
        self.fill_entry(page, Mapping { entry, reader }, value);
        Ok(())
    }

    /// Puts the PageTable in `table` into the highest level that is missing on the
    /// way to `address` in the AddressSpace or DeviceSpace in `space`.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` for `table` and then for `space`,
    /// `InvalidAddress` if [no device](is_refused) can use the address of a DeviceSpace,
    /// `AlreadyMapped`, `TableNotEmpty`, `AddressInUse` if no
    /// level is missing.
    pub fn map_table(
        &mut self,
        table: SlotAddr,
        space: SlotAddr,
        address: ProgramAddr,
    ) -> Result<(), Error> {
        let (object, mapped) = match self.cap(table) {
            Cap::Empty => return Err(Error::EmptySlot),
            Cap::PageTable { object, mapped } => (object, mapped),
            _ => return Err(Error::WrongKind),
        };
        let (top, reader) = self.top_of(space)?;
        if reader == Reader::Iommu && is_refused(address) {
            return Err(Error::InvalidAddress);
        }
        if mapped.is_some() {
            return Err(Error::AlreadyMapped);
        }
        if !paging::is_table_empty(&self.mem, object) {
            return Err(Error::TableNotEmpty);
        }
        let Place { entry, level } = paging::place_for_table(&self.mem, top, address)?;
        let value = match reader {
            Reader::Processor => self.machine.tables.table_entry(object),
            Reader::Iommu => self.machine.device_tables.table_entry(object, level),
        };
        self.fill_entry(table, Mapping { entry, reader }, value);
        Ok(())
    }

    /// Maps the capability in `slot` at an empty entry, which gets this value.
    fn fill_entry(&mut self, slot: SlotAddr, mapping: Mapping, value: u64) {
        paging::connect(&mut self.mem, slot, mapping, value);
        // The processor never remembers an empty entry, but an IOMMU can.
        if mapping.reader == Reader::Iommu {
            self.watched.announce(Reader::Iommu);
        }
    }

    /// Removes the mapping of a Page or PageTable, if it has one. For a PageTable,
    /// also unmaps everything that is mapped directly in it.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `slot` holds neither of the two.
    pub fn unmap(&mut self, slot: SlotAddr) -> Result<(), Error> {
        let cap = self.cap(slot);
        match cap {
            Cap::Empty => return Err(Error::EmptySlot),
            Cap::Page { .. } => {}
            Cap::PageTable { object, .. } => {
                container::empty_table(&mut self.mem, &mut self.watched, object, ENTRIES);
            }
            _ => return Err(Error::WrongKind),
        }
        container::unmap(&mut self.mem, &mut self.watched, slot, cap);
        Ok(())
    }

    /// Puts a copy of the capability in `source` into slot `index` of a Thread.
    /// Deletes what the slot held before. If the current Thread is untrusted, so is this one
    /// from now on.
    ///
    /// # Errors
    /// In this order: `InvalidSlot` if `index` is not 1, 2 or 3, `EmptySlot` or
    /// `WrongKind` if `thread` does not hold a Thread, then if `source` does not
    /// hold a CapTable for 1, an AddressSpace for 2 or an Endpoint for 3,
    /// `MissingRight` for an Endpoint without the Write right.
    ///
    /// # Panics
    /// If `source` is the slot to be filled, which no program can name.
    pub fn attach(&mut self, thread: SlotAddr, index: u64, source: SlotAddr) -> Result<(), Error> {
        check_attach_index(index)?;
        let target = self.thread_slot(thread, index)?;
        let changed = self.thread(thread)?;
        let is_right_kind = match self.cap(source) {
            Cap::Empty => return Err(Error::EmptySlot),
            Cap::CapTable { .. } => index == 1,
            Cap::AddressSpace { .. } => index == 2,
            Cap::Endpoint { .. } => index == 3,
            _ => false,
        };
        if !is_right_kind {
            return Err(Error::WrongKind);
        }
        // The kernel sends the messages about faults with this capability.
        if let Cap::Endpoint { rights, .. } = self.cap(source)
            && !rights.write
        {
            return Err(Error::MissingRight);
        }
        assert!(source != target, "{source:?} would be copied into itself");
        // This can make an object dying, but it empties no other slot. So
        // `source` still holds its capability afterwards.
        self.delete(target);
        self.copy(source, target, Rights::ALL, 0)?;
        // It can now run what the current Thread has prepared.
        self.pass_mark_on(changed);
        Ok(())
    }

    /// Marks a Thread as untrusted if the current one is. No other one than the current one can run
    /// now, so the mark counts from its next turn on.
    fn pass_mark_on(&mut self, thread: PhysAddr) {
        let is_marked = |current| thread::is_marked(&self.mem, current);
        if self.current().is_some_and(is_marked) {
            thread::mark(&mut self.mem, thread);
        }
    }

    /// Prepares a Stopped Thread to run from the address `entry`, with `stack` as
    /// its stack pointer and `argument` as its first argument. All its other
    /// registers become those of a new Thread, also those for floating point and
    /// vectors.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `thread` does not hold a Thread, then
    /// `NotStopped`.
    pub fn set_registers(
        &mut self,
        thread: SlotAddr,
        entry: ProgramAddr,
        stack: u64,
        argument: u64,
    ) -> Result<(), Error> {
        let thread = self.thread(thread)?;
        if thread::load_state(&self.mem, thread) != State::Stopped {
            return Err(Error::NotStopped);
        }
        let format = &self.machine.registers;
        thread::store_first_registers(&mut self.mem, thread, format, entry, stack, argument);
        // What the processor still holds for this Thread must not be saved over the
        // first values.
        self.watched.forget_owner(thread);
        thread::clear_vectors(&mut self.mem, thread);
        thread::store_first_vectors(&mut self.mem, thread, &self.machine.vectors);
        Ok(())
    }

    /// Marks a Stopped Thread as untrusted. Nothing takes the mark away. Changes nothing if
    /// it has one already.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `thread` does not hold a Thread, then `NotStopped`, then
    /// `NoProtection` if this processor cannot protect others from the Thread.
    pub fn distrust(&mut self, thread: SlotAddr) -> Result<(), Error> {
        let thread = self.thread(thread)?;
        if thread::load_state(&self.mem, thread) != State::Stopped {
            return Err(Error::NotStopped);
        }
        if !self.machine.can_protect {
            return Err(Error::NoProtection);
        }
        thread::mark(&mut self.mem, thread);
        Ok(())
    }

    /// Changes the priority of a Thread. A Ready one goes to the back of its new
    /// queue. Does not compare with the caller's priority: `calls` does that.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `thread` does not hold a Thread.
    pub fn set_priority(&mut self, thread: SlotAddr, priority: Priority) -> Result<(), Error> {
        let thread = self.thread(thread)?;
        let threads = &mut self.watched.threads;
        threads.set_priority(&mut self.mem, thread, priority);
        Ok(())
    }

    /// Makes a Stopped Thread Ready, at the back of its queue and with a new turn. If it
    /// uses no share, it gets the one that the current Thread uses itself. If the current
    /// one is untrusted, it gets that mark too. Does nothing for any other Thread.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `thread` does not hold a Thread, then
    /// `NotConfigured` if a Stopped Thread lacks a CapTable in slot 1 or an
    /// AddressSpace in slot 2.
    pub fn start(&mut self, thread: SlotAddr) -> Result<(), Error> {
        let thread = self.thread(thread)?;
        self.ensure_can_start(thread)?;
        self.watched.threads.start(&mut self.mem, thread);
        Ok(())
    }

    /// Makes a Thread Stopped. Its registers stay as they are, apart from the result
    /// of a call in which it waits: that becomes `Cancelled`, or `NoReply` if only
    /// the answer was missing.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if `thread` does not hold a Thread.
    pub fn stop(&mut self, thread: SlotAddr) -> Result<(), Error> {
        let thread = self.thread(thread)?;
        self.watched.threads.stop(&mut self.mem, thread);
        Ok(())
    }

    /// Lets the next Thread of the same priority run: the current one goes to the
    /// back of its queue with a new turn, and no Thread is current.
    pub fn yield_now(&mut self) {
        self.watched.threads.end_turn(&mut self.mem);
    }

    /// Stores the registers in the current Thread. Does nothing without one.
    pub fn save_registers(&mut self, registers: &[u64; REGISTERS]) {
        if let Some(thread) = self.current() {
            thread::store_registers(&mut self.mem, thread, registers);
        }
    }

    /// Changes one saved register of the current Thread. Does nothing without one.
    pub(crate) fn save_register(&mut self, position: usize, value: u64) {
        if let Some(thread) = self.current() {
            thread::store_register(&mut self.mem, thread, position, value);
        }
    }

    /// Returns the registers of the current Thread.
    #[must_use]
    pub fn registers(&self) -> Option<[u64; REGISTERS]> {
        Some(thread::load_registers(&self.mem, self.current()?))
    }

    /// Says that it is `now`, in ticks of the kernel's clock since boot. The time since the
    /// last call, and at least 1 tick, is taken from the current Thread's turn and from the
    /// share that pays for it. Without a current Thread, nobody pays. If nothing is left of
    /// the turn, [`Core::schedule`] ends it. A time before that of the last call counts as
    /// the same time.
    ///
    /// Then begins a new period of the shares, if the current one is over.
    ///
    /// If the time is over that a program has [asked for](Core::set_timer), it gets its
    /// signal now.
    ///
    /// The kernel calls this before it handles the cause of an entry. Afterwards
    /// the Thread may be waiting, and would never pay for its time. What the kernel does
    /// after this call is paid for by the Thread that runs next.
    ///
    /// # Examples
    /// A Thread is chosen at 1,000. When the kernel is entered at 1,300, the Thread pays
    /// for 300 ticks. If it then waits, and the kernel chooses another one, that one also
    /// pays for the kernel's work from 1,300 on.
    pub fn advance(&mut self, now: u64) {
        self.watched.threads.advance(&mut self.mem, now);
        self.look_at_timer();
    }

    /// Returns the time that the last [`Core::advance`] has set. 0 before the first one.
    #[must_use]
    pub const fn now(&self) -> u64 {
        self.watched.threads.now()
    }

    /// Returns when the kernel must look at the time again at the latest: when the turn
    /// of the current Thread ends, when the share that pays for it is used up, when a new
    /// period begins, or when a program gets the signal of the timer that it has
    /// [asked for](Core::set_timer). After [`Core::schedule`], that is later than
    /// [`Core::now`]. The periods count only if any share has an amount. Without a current
    /// Thread, only the timer counts. Returns `None` if there is no such moment: only an
    /// interrupt of a device can then change anything.
    #[must_use]
    pub fn deadline(&self) -> Option<u64> {
        let turn = self.watched.threads.deadline(&self.mem);
        match (turn, self.devices.timer()) {
            (Some(turn), Some(timer)) => Some(turn.min(timer)),
            (turn, None) => turn,
            (None, timer) => timer,
        }
    }

    /// Chooses who runs now, and makes it the current Thread. If the one that is
    /// current has used up its turn, it goes to the back of its queue first.
    /// Otherwise it stays, unless a better one is Ready: one that is covered by a share, if
    /// the current one is not, or one with a higher priority, if both are covered or
    /// neither is. Returns `None` if no Thread can run.
    pub fn schedule(&mut self) -> Option<PhysAddr> {
        self.watched.threads.schedule(&mut self.mem)
    }

    /// Returns the top table of the current Thread, if it has an address space.
    #[must_use]
    pub fn top_table(&self) -> Option<PhysAddr> {
        let space = SlotAddr::in_container(self.current()?, 2);
        self.address_space(space).ok()
    }

    /// Reports whether old translations must go, and forgets it. If this returns
    /// `true`, the processor must forget all translations before the next call of
    /// any method, and before a program runs.
    #[must_use]
    pub const fn take_flush(&mut self) -> bool {
        let flush = self.watched.flush;
        self.watched.flush = false;
        flush
    }

    /// Returns the size of the Thread whose vector registers the processor holds, if
    /// that is not the current one. The kernel must then save them and call
    /// [`Core::save_vectors`]. Returns `None` if no Thread is current: the owner stays,
    /// and can be the next one to run.
    #[must_use]
    pub fn vectors_to_save(&self) -> Option<ThreadSize> {
        let owner = self.watched.owner?;
        if self.current()? == owner {
            return None;
        }
        Some(thread::load_size(&self.mem, owner))
    }

    /// Stores the saved vector registers in their owner, and forgets it. Does nothing
    /// without one. Later bytes of the buffer than such a Thread has are ignored.
    pub fn save_vectors(&mut self, buffer: &[u8; VECTOR_BYTES]) {
        if let Some(owner) = self.watched.owner.take() {
            thread::store_vectors(&mut self.mem, owner, &self.machine.vectors, buffer);
        }
    }

    /// Copies the vector registers of the current Thread to the start of the buffer,
    /// and makes it their owner. The kernel must load them into the processor before
    /// a program runs. Returns the size of the Thread, or `None` if it is the owner
    /// already or if there is no current Thread.
    ///
    /// # Panics
    /// If another Thread is the owner. Its values would be lost without
    /// [`Core::save_vectors`].
    pub fn load_vectors(&mut self, buffer: &mut [u8; VECTOR_BYTES]) -> Option<ThreadSize> {
        let thread = self.current()?;
        if self.watched.owner == Some(thread) {
            return None;
        }
        assert!(
            self.watched.owner.is_none(),
            "the vector registers of {:?} are not saved",
            self.watched.owner
        );
        thread::load_vectors(&self.mem, thread, &self.machine.vectors, buffer);
        self.watched.owner = Some(thread);
        Some(thread::load_size(&self.mem, thread))
    }

    /// Says what the kernel must do to protect others from the current Thread, and notes that
    /// it runs now. The kernel calls this once after [`Core::schedule`] has chosen a Thread,
    /// and does what the answer says before a program runs.
    ///
    /// Without a current Thread, there is nothing to do, and the last Thread that ran stays
    /// the last one: the processor learns nothing from programs while it sleeps.
    pub fn protect_next(&mut self) -> Protect {
        let Some(thread) = self.current() else {
            return Protect::NOTHING;
        };
        let is_marked = thread::is_marked(&self.mem, thread);
        let is_same = self.watched.last == Some(thread);
        self.watched.last = Some(thread);
        Protect {
            forget: is_marked && !is_same,
            is_marked,
        }
    }

    /// Returns the Thread whose vector registers the processor holds.
    pub(crate) const fn vector_owner(&self) -> Option<PhysAddr> {
        self.watched.owner
    }

    /// Returns the priority of the current Thread.
    pub(crate) fn current_priority(&self) -> Option<Priority> {
        Some(thread::load_priority(&self.mem, self.current()?))
    }

    /// Returns the Thread that the capability in `slot` names, or `EmptySlot` or
    /// `WrongKind`.
    pub(crate) fn thread(&self, slot: SlotAddr) -> Result<PhysAddr, Error> {
        match self.cap(slot) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::Thread { object, .. } => Ok(object),
            _ => Err(Error::WrongKind),
        }
    }

    /// Returns the AddressSpace that the capability in `slot` names, or
    /// `EmptySlot` or `WrongKind`.
    fn address_space(&self, slot: SlotAddr) -> Result<PhysAddr, Error> {
        match self.cap(slot) {
            Cap::Empty => Err(Error::EmptySlot),
            Cap::AddressSpace { object } => Ok(object),
            _ => Err(Error::WrongKind),
        }
    }

    /// Returns the top table that the capability in `slot` names, and who reads it, or
    /// `EmptySlot` or `WrongKind`.
    fn top_of(&self, slot: SlotAddr) -> Result<(PhysAddr, Reader), Error> {
        match self.cap(slot) {
            Cap::DeviceSpace { object } => Ok((object, Reader::Iommu)),
            _ => Ok((self.address_space(slot)?, Reader::Processor)),
        }
    }

    /// Fails with `NotConfigured` if a Stopped Thread lacks a CapTable or an
    /// AddressSpace. Any other Thread was started already.
    fn ensure_can_start(&self, thread: PhysAddr) -> Result<(), Error> {
        let table = self.cap(SlotAddr::in_container(thread, 1));
        let space = self.cap(SlotAddr::in_container(thread, 2));
        let is_configured =
            matches!(table, Cap::CapTable { .. }) && matches!(space, Cap::AddressSpace { .. });
        if is_configured || thread::load_state(&self.mem, thread) != State::Stopped {
            Ok(())
        } else {
            Err(Error::NotConfigured)
        }
    }

    /// Writes what a new object needs besides zeros: the size and the registers of a
    /// Thread, so that the kernel can always return to it, and the entries for the
    /// kernel of an AddressSpace (rule 20).
    ///
    /// This does not clear anything, so a call that makes 256 objects stays short.
    fn write_first_values(&mut self, cap: Cap) {
        match cap {
            Cap::Thread { object, size } => {
                let initial = &self.machine.registers.initial;
                thread::store_size(&mut self.mem, object, size);
                thread::store_registers(&mut self.mem, object, initial);
                thread::store_first_vectors(&mut self.mem, object, &self.machine.vectors);
            }
            Cap::AddressSpace { object } => {
                paging::fill_kernel_half(&mut self.mem, object, &self.machine.tables);
            }
            _ => {}
        }
    }

    /// Stops the kernel if an object made at boot covers the root. A program could
    /// otherwise overwrite it, and no invariant would notice before that.
    pub(crate) fn assert_apart_from_root(&self, start: PhysAddr, size: SizeBits) {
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
    /// child of the root, in the order of the objects' addresses and before all
    /// ranges of interrupts, ports or shares (rule 11).
    fn insert_at_boot(&mut self, target: SlotAddr, object: PhysAddr, cap: Cap) {
        let mut after = None;
        let mut next = self.first_child(self.root);
        while let Some(child) = next {
            let held = self.cap(child);
            if held.range().is_some() {
                break;
            }
            let start = match held.object() {
                Some((start, _)) => start,
                // The header of a dying object is where the object starts.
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
    /// Returns `None` if it had to empty a dying object or clear RAM, or if it needs to
    /// and cannot: without budget, or because old translations must go first. The
    /// call must then run again, because the slots it was given may be gone.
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
                // The processor may still write to a table that it remembers, to
                // mark an entry as used, and a device to a Page (rule 22).
                if self.watched.has_old_translations() || !budget.take() {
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
            if !budget.take() || self.empty_one_step(child, budget) {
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
    /// (rule 3). That is what most new objects look like, and
    /// [`Core::write_first_values`] writes the rest.
    fn create(&mut self, source: SlotAddr, kind: ObjectType, target: Slots, room: Room) {
        store_used(&mut self.mem, source, room.used);
        let mut start = room.start;
        let mut index = 0;
        while index < target.count.get() {
            let slot = target.get(index);
            let cap = Cap::for_new_object(kind, start, room.device);
            self.write_first_values(cap);
            store_cap(&mut self.mem, slot, cap);
            tree::insert_last(&mut self.mem, source, slot);
            start = untyped::address(start, kind.size().bytes());
            index = index.saturating_add(1);
        }
    }

    /// Reports whether a slot is the header of a dying object.
    fn is_dying(&self, slot: SlotAddr) -> bool {
        matches!(self.cap(slot), Cap::Dying { .. })
    }

    /// Empties one slot of a dying object or ends one wait there, for which the
    /// caller has taken a step. Takes more steps if that finished a table. Returns
    /// `true` if it finished the object, whose slots must then not be used any more.
    fn empty_one_step(&mut self, header: SlotAddr, budget: &mut Budget) -> bool {
        let emptied = container::empty_one_step(&mut self.mem, &mut self.watched, header);
        if emptied.table_finished {
            budget.take_for_table();
        }
        emptied.object_finished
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

/// Checks the number of the slot that `attach` fills.
///
/// # Errors
/// `InvalidSlot` if it is not 1, 2 or 3.
pub(crate) const fn check_attach_index(index: u64) -> Result<(), Error> {
    // Threads of both sizes have the same slots.
    if index >= 1 && index <= Container::Thread(ThreadSize::Small).last_slot() {
        Ok(())
    } else {
        Err(Error::InvalidSlot)
    }
}

/// Returns slot `index` of a container, or `InvalidSlot` if there is none.
fn slot_in(object: PhysAddr, container: Container, index: u64) -> Result<SlotAddr, Error> {
    let last = container.last_slot();
    if index >= 1 && index <= last {
        // A wrong guess leads to the header, which belongs to the same container.
        let index = limit(index, last.saturating_add(1));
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
    use crate::testing::{
        Charge, DEVICES, INTERRUPTS, MACHINE, PORTS, Program, steps, with_program, with_program_on,
    };

    /// Where the window starts in most tests: a multiple of 64 KiB.
    const START: u64 = 0x40_0000;
    /// The start of the Untyped that the tests retype.
    const RAM: u64 = START + 0x4000;

    fn bits(bits: u8) -> SizeBits {
        SizeBits::new(bits).unwrap()
    }

    /// Runs `test` with a table of 63 slots, whose slot 1 names itself and whose
    /// slot 2 holds an Untyped of 16 KiB at `RAM` that is not clear.
    fn with_core(test: impl FnOnce(&mut Core, SlotAddr)) {
        with_window(START, 8, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START), MACHINE);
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
            // As the kernel does between two runs.
            let _ = core.take_flush();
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
            retype(core, table, ObjectType::Thread(ThreadSize::Small), 1, 3).unwrap();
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
            retype(core, table, ObjectType::Thread(ThreadSize::Small), 2, 3).unwrap();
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
            let mut core = Core::new(mem, PhysAddr::new(0x1000), MACHINE);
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

    /// Boots a Thread in slot 3 and an AddressSpace in slot 4 of the table, gives
    /// both and the table to the Thread, and makes it the current one.
    fn with_thread(test: impl FnOnce(&mut Core, SlotAddr)) {
        with_window(START, 8, |mut mem| {
            let space = PhysAddr::new(START + 0x2000);
            mem.clear(space, 0x2000);
            let mut core = Core::new(mem, PhysAddr::new(START), MACHINE);
            let table = core.boot_table(PhysAddr::new(START + 0x1000), bits(12));
            let [source, thread, space_slot] =
                [2, 3, 4].map(|index| core.slot(table, index).unwrap());
            core.boot_untyped(source, PhysAddr::new(RAM), bits(14), false);
            // Between the root and the table.
            core.boot_object(thread, BootObject::Thread, PhysAddr::new(START + 0x800));
            core.boot_object(space_slot, BootObject::AddressSpace, space);
            core.attach(thread, 1, table).unwrap();
            core.attach(thread, 2, space_slot).unwrap();
            core.boot_start(thread, Priority::HIGHEST).unwrap();
            assert_eq!(core.current(), None);
            assert_eq!(core.schedule(), Some(PhysAddr::new(START + 0x800)));
            test(&mut core, table);
        });
    }

    #[test]
    fn boot_objects_join_the_tree_in_address_order() {
        with_thread(|core, table| {
            assert_eq!(check_all(core), Ok(()));
            let mut next = core.first_child(core.root());
            // The Thread, the table, the AddressSpace, the Untyped.
            for index in [3, 1, 4, 2] {
                assert_eq!(next, core.slot(table, index).ok());
                next = core.next_sibling(next.unwrap());
            }
            assert_eq!(next, None);
        });
    }

    #[test]
    fn boot_gives_a_thread_its_first_registers_and_clears_the_rest() {
        with_window(START, 8, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START), MACHINE);
            let table = core.boot_table(PhysAddr::new(START + 0x1000), bits(12));
            let slot = core.slot(table, 3).unwrap();
            let thread = PhysAddr::new(START + 0x800);
            core.boot_object(slot, BootObject::Thread, thread);
            let registers = thread::load_registers(core.mem(), thread);
            assert_eq!(registers, MACHINE.registers.initial);
            // The window starts with 0xee everywhere.
            assert!(core.mem().is_zero(thread, 288));
            // From here to the vector registers. Its size is there too: 0 means 2,048
            // bytes.
            assert!(core.mem().is_zero(thread.plus(480), 640 - 480));
            assert_eq!(first_vectors(&core, thread, 2048), Ok(()));
        });
    }

    /// Fails with the offset of the first word in the vector registers of a Thread
    /// that is not the one of a new Thread. `end` is the size of the Thread.
    fn first_vectors(core: &Core, thread: PhysAddr, end: u64) -> Result<(), u64> {
        for offset in (640..end).step_by(8) {
            let position = usize::try_from((offset - 640) / 8).unwrap();
            let mut initial = MACHINE.vectors.initial.into_iter();
            let expected = initial.find(|(place, _)| *place == position);
            let expected = expected.map_or(0, |(_, value)| value);
            if core.mem().read_word(thread.plus(offset)) != expected {
                return Err(offset);
            }
        }
        Ok(())
    }

    #[test]
    fn a_new_thread_has_its_size_and_its_first_vector_registers() {
        with_core(|core, table| {
            for (size, bytes, stored, target) in [
                (ThreadSize::Small, 2048, 0, 3),
                (ThreadSize::Large, 4096, 1, 5),
            ] {
                retype(core, table, ObjectType::Thread(size), 2, target).unwrap();
                for index in [target, target + 1] {
                    let slot = core.slot(table, index).unwrap();
                    let (thread, bits) = core.cap(slot).object().unwrap();
                    assert_eq!(bits.bytes(), bytes);
                    assert_eq!(core.mem().read_word(thread.plus(552)), stored);
                    assert!(core.mem().is_zero(thread.plus(480), 552 - 480));
                    assert!(core.mem().is_zero(thread.plus(560), 640 - 560));
                    assert_eq!(first_vectors(core, thread, bytes), Ok(()));
                }
            }
            assert_eq!(check_all(core), Ok(()));
        });
    }

    #[test]
    fn large_threads_need_a_processor_that_can_fill_them() {
        let mut machine = MACHINE;
        machine.vectors.large = 0;
        with_window(START, 8, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START), machine);
            let table = core.boot_table(PhysAddr::new(START + 0x1000), bits(12));
            let source = core.slot(table, 2).unwrap();
            // Not even an Untyped is needed to find this out.
            let target = core.slots(table, 3, Count::new(1).unwrap()).unwrap();
            let large = ObjectType::Thread(ThreadSize::Large);
            let run = core.retype(source, large, target, &mut steps(1));
            assert_eq!(run, Err(Error::InvalidSize));
            let small = ObjectType::Thread(ThreadSize::Small);
            let run = core.retype(source, small, target, &mut steps(1));
            assert_eq!(run, Err(Error::EmptySlot));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "clears 1 MiB, and Miri is slow")]
    fn a_step_clears_no_more_of_large_threads_than_of_other_objects() {
        // The root and the table take the first 64 KiB, and the Untyped has 1 MiB.
        with_window(START, 512, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START), MACHINE);
            let table = core.boot_table(PhysAddr::new(START + 0x8000), bits(15));
            let source = core.slot(table, 2).unwrap();
            let start = PhysAddr::new(START + (1 << 20));
            core.boot_untyped(source, start, bits(20), false);
            let target = core.slots(table, 3, Count::MAX).unwrap();
            let large = ObjectType::Thread(ThreadSize::Large);
            for run in 1..=8 {
                let mut budget = steps(32);
                let progress = core.retype(source, large, target, &mut budget);
                assert_eq!((progress, budget.left()), (Ok(Progress::Unfinished), 0));
                assert_eq!(used(&core, source), (1 << 20) - run * 32 * 4096);
            }
            let mut budget = steps(32);
            let progress = core.retype(source, large, target, &mut budget);
            assert_eq!((progress, budget.left()), (Ok(Progress::Done), 32));
            let last = core.cap(target.get(255)).object().unwrap().0;
            assert_eq!(last, start.plus(255 * 4096));
            assert_eq!(first_vectors(&core, last, 4096), Ok(()));
        });
    }

    /// The bytes that a Thread of this size saves.
    const fn saved(size: ThreadSize) -> usize {
        MACHINE.vectors.bytes(size)
    }

    /// Exchanges the vector registers as the kernel does, before the current Thread
    /// runs. `processor` stands for the registers themselves. Returns the size that
    /// was saved and the one that was loaded.
    fn exchange(core: &mut Core, processor: &mut [u8; VECTOR_BYTES]) -> [Option<ThreadSize>; 2] {
        let save = core.vectors_to_save();
        if save.is_some() {
            core.save_vectors(processor);
        }
        let mut buffer = [0; VECTOR_BYTES];
        let load = core.load_vectors(&mut buffer);
        if load.is_some() {
            *processor = buffer;
        }
        [save, load]
    }

    /// Starts the Threads in the slots 10 (small) and 11 (large). The first program
    /// stays the current Thread.
    fn with_two_sizes(test: impl FnOnce(Program, [PhysAddr; 2])) {
        with_program(|mut program| {
            let small = program.make_thread(10, 50);
            let large = program.make_large_thread(11, 50);
            test(program, [small, large]);
        });
    }

    /// Starts the Thread in this slot, which has a higher priority than all others
    /// that are not stopped, and makes it the current one.
    fn run(program: &mut Program, index: u64) {
        program.core.start(program.slot(index)).unwrap();
        assert_eq!(program.core.schedule(), Some(program.object(index)));
    }

    #[test]
    fn vector_registers_follow_their_thread() {
        with_two_sizes(|mut program, _| {
            use ThreadSize::{Large, Small};
            let mut processor = [0xee; VECTOR_BYTES];
            let nothing = [None, None];
            let core = &mut program.core;
            assert_eq!(exchange(core, &mut processor), [None, Some(Small)]);
            // Nothing is left of what the processor had, also where a small Thread
            // has no values.
            assert_eq!(processor[5 * 8..6 * 8], 0x1f80_u64.to_le_bytes());
            assert!(processor[saved(Small)..].iter().all(|byte| *byte == 0));
            processor.fill(1);
            assert_eq!(exchange(core, &mut processor), nothing);
            assert_eq!(processor, [1; VECTOR_BYTES], "nothing was loaded again");

            run(&mut program, 11);
            let core = &mut program.core;
            assert_eq!(exchange(core, &mut processor), [Some(Small), Some(Large)]);
            assert_eq!(processor[5 * 8..6 * 8], 0x1f80_u64.to_le_bytes());
            assert!(processor.iter().all(|byte| *byte != 1));
            processor.fill(2);
            core.stop(core.slot(program.table, 11).unwrap()).unwrap();
            program.check_rules();

            run(&mut program, 10);
            let core = &mut program.core;
            assert_eq!(exchange(core, &mut processor), [Some(Large), Some(Small)]);
            assert!(processor.iter().all(|byte| *byte != 2));
            processor.fill(3);
            core.stop(core.slot(program.table, 10).unwrap()).unwrap();

            // Each one finds its own, and no more than belongs to its size.
            for (index, size, mark) in [(2, Small, 1), (11, Large, 2), (10, Small, 3)] {
                if index == 2 {
                    assert_eq!(program.core.schedule(), Some(program.object(2)));
                } else {
                    run(&mut program, index);
                }
                let loaded = exchange(&mut program.core, &mut processor)[1];
                assert_eq!(loaded, Some(size));
                let (own, rest) = processor.split_at(saved(size));
                assert!(own.iter().all(|byte| *byte == mark), "slot {index}");
                assert!(rest.iter().all(|byte| *byte == 0), "slot {index}");
                if index != 2 {
                    program.core.stop(program.slot(index)).unwrap();
                }
            }
            program.check_rules();
        });
    }

    #[test]
    fn saving_writes_only_what_belongs_to_the_size() {
        with_two_sizes(|mut program, threads| {
            for (index, thread, size) in [
                (10, threads[0], ThreadSize::Small),
                (11, threads[1], ThreadSize::Large),
            ] {
                run(&mut program, index);
                exchange(&mut program.core, &mut [0; VECTOR_BYTES]);
                program.core.save_vectors(&[7; VECTOR_BYTES]);
                let saved = u64::try_from(saved(size)).unwrap();
                let end = thread.plus(640 + saved);
                let last = program.core.mem().read_word(PhysAddr::new(end.raw() - 8));
                assert_eq!(last, 0x0707_0707_0707_0707);
                let rest = size.bits().bytes() - 640 - saved;
                assert!(program.core.mem().is_zero(end, rest));
                program.core.stop(program.slot(index)).unwrap();
            }
            // Nobody is the owner now, so this does nothing.
            program.core.save_vectors(&[8; VECTOR_BYTES]);
            program.check_rules();
        });
    }

    #[test]
    fn the_owner_stays_while_no_thread_can_run() {
        with_program(|mut program| {
            let mut processor = [0; VECTOR_BYTES];
            exchange(&mut program.core, &mut processor);
            processor.fill(9);
            let first = program.slot(2);
            program.core.stop(first).unwrap();
            assert_eq!(program.core.schedule(), None);
            assert_eq!(exchange(&mut program.core, &mut processor), [None, None]);
            program.core.start(first).unwrap();
            assert!(program.core.schedule().is_some());
            assert_eq!(exchange(&mut program.core, &mut processor), [None, None]);
            assert_eq!(processor, [9; VECTOR_BYTES]);
        });
    }

    #[test]
    fn the_values_of_a_dying_thread_are_lost() {
        with_two_sizes(|mut program, [small, _]| {
            let mut processor = [0; VECTOR_BYTES];
            run(&mut program, 10);
            exchange(&mut program.core, &mut processor);
            program.core.delete(program.slot(10));
            // It is dying, and nothing is written into it any more.
            assert_eq!(program.core.vectors_to_save(), None);
            program.core.save_vectors(&[7; VECTOR_BYTES]);
            assert_eq!(first_vectors(&program.core, small, 2048), Ok(()));
            assert!(program.core.schedule().is_some());
            let exchanged = exchange(&mut program.core, &mut processor);
            assert_eq!(exchanged, [None, Some(ThreadSize::Small)]);
            program.check_rules();
        });
    }

    #[test]
    fn set_registers_also_resets_the_vector_registers() {
        with_two_sizes(|mut program, threads| {
            let entry = ProgramAddr::new(0x1000).unwrap();
            for (index, thread, end) in [(10, threads[0], 2048), (11, threads[1], 4096)] {
                // The values are in the processor, and then in the Thread.
                for is_saved in [false, true] {
                    run(&mut program, index);
                    exchange(&mut program.core, &mut [0; VECTOR_BYTES]);
                    if is_saved {
                        program.core.save_vectors(&[7; VECTOR_BYTES]);
                    }
                    let slot = program.slot(index);
                    program.core.stop(slot).unwrap();
                    program.core.set_registers(slot, entry, 0, 0).unwrap();
                    program.core.save_vectors(&[7; VECTOR_BYTES]);
                    assert_eq!(first_vectors(&program.core, thread, end), Ok(()));
                }
                // The size is not one of the registers.
                program.check_rules();
            }
        });
    }

    #[test]
    #[should_panic(expected = "are not saved")]
    fn the_values_of_the_owner_cannot_be_forgotten_by_mistake() {
        with_two_sizes(|mut program, _| {
            program.core.load_vectors(&mut [0; VECTOR_BYTES]);
            run(&mut program, 10);
            program.core.load_vectors(&mut [0; VECTOR_BYTES]);
        });
    }

    /// What the kernel must do for the Thread that runs next.
    const fn protect(forget: bool, is_marked: bool) -> Protect {
        Protect { forget, is_marked }
    }

    /// Stops the Threads in the slots 2 and 10 to 12, lets the one in this slot run, and
    /// returns what the kernel must do for it. Nobody passes a mark on, because none runs
    /// when it is started.
    fn switch_to(program: &mut Program, index: u64) -> Protect {
        for other in [2, 10, 11, 12] {
            let _ = program.core.stop(program.slot(other));
        }
        run(program, index);
        program.core.protect_next()
    }

    #[test]
    fn only_a_stopped_thread_can_be_marked() {
        with_program(|mut program| {
            program.make_thread(10, 40);
            let distrust = |program: &mut Program, index| {
                let slot = program.slot(index);
                program.core.distrust(slot)
            };
            assert_eq!(distrust(&mut program, 50), Err(Error::EmptySlot));
            assert_eq!(distrust(&mut program, 1), Err(Error::WrongKind));
            assert_eq!(distrust(&mut program, 2), Err(Error::NotStopped));
            assert_eq!(distrust(&mut program, 10), Ok(()));
            // It can be marked twice.
            assert_eq!(distrust(&mut program, 10), Ok(()));
            program.core.start(program.slot(10)).unwrap();
            assert_eq!(distrust(&mut program, 10), Err(Error::NotStopped));
            program.check_rules();
        });
        let machine = Machine {
            can_protect: false,
            ..MACHINE
        };
        with_program_on(machine, |mut program| {
            let thread = program.make_thread(10, 40);
            for (index, error) in [
                (50, Error::EmptySlot),
                (1, Error::WrongKind),
                (2, Error::NotStopped),
                (10, Error::NoProtection),
            ] {
                let slot = program.slot(index);
                assert_eq!(program.core.distrust(slot), Err(error));
            }
            assert!(!thread::is_marked(program.core.mem(), thread));
        });
    }

    #[test]
    fn a_mark_stays_and_is_passed_on() {
        with_program(|mut program| {
            // Each has a higher priority than the one that starts it, so it runs at once.
            let threads = [10, 11, 12].map(|index| program.make_thread(index, 31 + index));
            let slots = [10, 11, 12].map(|index| program.slot(index));
            let marks = |program: &Program| {
                threads.map(|thread| thread::is_marked(program.core.mem(), thread))
            };
            program.core.distrust(slots[0]).unwrap();
            // The first program has no mark to pass on, and takes none away.
            program.core.start(slots[0]).unwrap();
            program.core.stop(slots[0]).unwrap();
            let entry = ProgramAddr::new(0x1000).unwrap();
            program.core.set_registers(slots[0], entry, 0, 0).unwrap();
            program.core.attach(slots[0], 1, program.table).unwrap();
            assert_eq!(marks(&program), [true, false, false]);
            // The one that is started by a marked one marks the next.
            run(&mut program, 10);
            program.core.start(slots[1]).unwrap();
            assert_eq!(marks(&program), [true, true, false]);
            run(&mut program, 11);
            program.core.start(slots[2]).unwrap();
            assert_eq!(marks(&program), [true, true, true]);
            program.check_rules();
        });
    }

    #[test]
    fn attach_passes_the_mark_on_in_every_state() {
        with_program(|mut program| {
            program.make_thread(10, 41);
            let others = [11, 12].map(|index| program.make_thread(index, 40));
            let slots = [10, 11, 12].map(|index| program.slot(index));
            let marks = |program: &Program| {
                others.map(|thread| thread::is_marked(program.core.mem(), thread))
            };
            program.core.start(slots[2]).unwrap();
            // The first program has no mark.
            program.core.attach(slots[2], 1, program.table).unwrap();
            assert_eq!(marks(&program), [false, false]);
            program.core.distrust(slots[0]).unwrap();
            run(&mut program, 10);
            // One that fails passes nothing on. This is no AddressSpace.
            let wrong = program.core.attach(slots[1], 2, program.table);
            assert_eq!(wrong, Err(Error::WrongKind));
            assert_eq!(marks(&program), [false, false]);
            // The first one is Stopped, and the second one Ready.
            program.core.attach(slots[1], 1, program.table).unwrap();
            assert_eq!(marks(&program), [true, false]);
            program.core.attach(slots[2], 1, program.table).unwrap();
            assert_eq!(marks(&program), [true, true]);
            program.check_rules();
        });
    }

    #[test]
    fn starting_a_thread_that_is_not_stopped_marks_nothing() {
        with_program(|mut program| {
            program.make_thread(10, 41);
            let other = program.make_thread(11, 40);
            let [marked, slot] = [10, 11].map(|index| program.slot(index));
            program.core.distrust(marked).unwrap();
            program.core.start(slot).unwrap();
            run(&mut program, 10);
            program.core.start(slot).unwrap();
            assert!(!thread::is_marked(program.core.mem(), other));
            // One that cannot start gets no mark either.
            program.core.stop(slot).unwrap();
            let own_table = program.core.thread_slot(slot, 1).unwrap();
            program.core.delete(own_table);
            assert_eq!(program.core.start(slot), Err(Error::NotConfigured));
            assert!(!thread::is_marked(program.core.mem(), other));
        });
    }

    #[test]
    fn the_processor_forgets_only_before_a_marked_thread_after_another() {
        with_program(|mut program| {
            for index in [10, 11, 12] {
                program.make_thread(index, 40);
            }
            for index in [10, 11] {
                program.core.distrust(program.slot(index)).unwrap();
            }
            assert_eq!(program.core.protect_next(), protect(false, false));
            // Threads 10 and 11 are marked, and 2 and 12 are not.
            for (index, expected) in [
                (10, protect(true, true)),
                (10, protect(false, true)),
                (12, protect(false, false)),
                (2, protect(false, false)),
                (10, protect(true, true)),
                (11, protect(true, true)),
                (10, protect(true, true)),
                (10, protect(false, true)),
            ] {
                assert_eq!(switch_to(&mut program, index), expected, "{index}");
                // Nobody else has run if the kernel asks again.
                let again = protect(false, expected.is_marked);
                assert_eq!(program.core.protect_next(), again);
            }
            // While the processor sleeps, it learns nothing from programs.
            program.core.stop(program.slot(10)).unwrap();
            assert_eq!(program.core.current(), None);
            assert_eq!(program.core.protect_next(), protect(false, false));
            assert_eq!(switch_to(&mut program, 10), protect(false, true));
        });
    }

    #[test]
    fn a_thread_that_ran_without_a_mark_can_get_one() {
        with_program(|mut program| {
            program.make_thread(10, 40);
            assert_eq!(switch_to(&mut program, 10), protect(false, false));
            program.core.stop(program.slot(10)).unwrap();
            program.core.distrust(program.slot(10)).unwrap();
            // Nobody else has run in between.
            assert_eq!(switch_to(&mut program, 10), protect(false, true));
            assert_eq!(switch_to(&mut program, 2), protect(false, false));
            assert_eq!(switch_to(&mut program, 10), protect(true, true));
        });
    }

    #[test]
    fn the_death_of_another_thread_changes_nothing() {
        with_program(|mut program| {
            program.make_thread(10, 40);
            program.make_thread(11, 40);
            program.core.distrust(program.slot(10)).unwrap();
            assert_eq!(switch_to(&mut program, 10), protect(true, true));
            program.core.delete(program.slot(11));
            assert_eq!(program.core.sweep(&mut steps(100)), Progress::Done);
            assert_eq!(program.core.protect_next(), protect(false, true));
        });
    }

    #[test]
    fn a_new_thread_at_the_same_address_is_another_one() {
        with_program(|mut program| {
            let old = program.make_thread(10, 40);
            program.core.distrust(program.slot(10)).unwrap();
            assert_eq!(switch_to(&mut program, 10), protect(true, true));
            program.core.delete(program.slot(10));
            // Nobody else runs before the new one does.
            while program.core.sweep(&mut steps(100)) != Progress::Done {}
            let revoked = program.core.revoke(program.slot(4), &mut steps(100));
            assert_eq!(revoked, Ok(Progress::Done));
            assert_eq!(program.make_thread(10, 40), old);
            assert!(!thread::is_marked(program.core.mem(), old));
            program.core.distrust(program.slot(10)).unwrap();
            assert_eq!(switch_to(&mut program, 10), protect(true, true));
            program.check_rules();
        });
    }

    /// Makes an object at `start`, next to a root at 0x40_1000.
    fn boot_one_object(kind: BootObject, start: u64) {
        with_window(START, 8, |mut mem| {
            // Boot clears its tables.
            mem.clear(PhysAddr::new(START), 0x8000);
            let mut core = Core::new(mem, PhysAddr::new(START + 0x1000), MACHINE);
            let table = core.boot_table(PhysAddr::new(RAM), bits(12));
            let target = core.slot(table, 2).unwrap();
            core.boot_object(target, kind, PhysAddr::new(start));
        });
    }

    #[test]
    fn boot_accepts_objects_next_to_the_root() {
        boot_one_object(BootObject::Thread, START + 0x800);
        boot_one_object(BootObject::Thread, START + 0x1800);
        boot_one_object(BootObject::AddressSpace, START + 0x2000);
    }

    #[test]
    #[should_panic(expected = "covers the root")]
    fn boot_refuses_a_thread_that_covers_the_root() {
        boot_one_object(BootObject::Thread, START + 0x1000);
    }

    #[test]
    #[should_panic(expected = "covers the root")]
    fn boot_refuses_an_address_space_that_covers_the_root() {
        boot_one_object(BootObject::AddressSpace, START);
    }

    #[test]
    #[should_panic(expected = "no Thread fits")]
    fn boot_refuses_a_thread_that_is_not_aligned() {
        boot_one_object(BootObject::Thread, START + 0x2400);
    }

    #[test]
    #[should_panic(expected = "no AddressSpace fits")]
    fn boot_refuses_an_address_space_that_is_not_aligned() {
        boot_one_object(BootObject::AddressSpace, START + 0x3000);
    }

    #[test]
    #[should_panic(expected = "not inside the window")]
    fn boot_refuses_an_object_outside_the_window() {
        boot_one_object(BootObject::AddressSpace, START + 0x8000);
    }

    #[test]
    #[should_panic(expected = "already holds a capability")]
    fn boot_refuses_a_slot_in_use() {
        with_core(|core, table| {
            core.boot_object(table, BootObject::Thread, PhysAddr::new(START + 0x800));
        });
    }

    #[test]
    fn only_a_thread_with_all_it_needs_can_be_started_at_boot() {
        with_thread(|core, table| {
            let slot = |core: &Core, index| core.slot(table, index).unwrap();
            retype(core, table, ObjectType::Thread(ThreadSize::Small), 1, 5).unwrap();
            let low = Priority::new(3).unwrap();
            for (index, error) in [
                (6, Error::EmptySlot),
                (1, Error::WrongKind),
                (5, Error::NotConfigured),
            ] {
                assert_eq!(core.boot_start(slot(core, index), low), Err(error));
            }
            let thread = PhysAddr::new(RAM);
            let priority = thread::load_priority(core.mem(), thread);
            assert_eq!(priority.get(), 0, "a failed start changes nothing");
        });
    }

    #[test]
    fn nobody_is_current_before_the_first_choice() {
        with_core(|core, _| {
            assert_eq!(core.current(), None);
            assert_eq!(core.schedule(), None);
            assert_eq!(core.find(SlotName::own(1)), Err(Error::EmptySlot));
            assert_eq!((core.registers(), core.top_table()), (None, None));
            assert_eq!(core.time_left(), None);
            core.save_registers(&[1; REGISTERS]);
            core.charge(u64::MAX);
            assert_eq!(core.deadline(), None);
            core.yield_now();
            assert!(!core.fault([0; 4]));
            assert_eq!(check_all(core), Ok(()));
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
            for kind in [
                ObjectType::CapTable(bits(11)),
                ObjectType::Thread(ThreadSize::Small),
            ] {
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
            let mut core = Core::new(mem, PhysAddr::new(START), MACHINE);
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
            let mut core = Core::new(mem, PhysAddr::new(START), MACHINE);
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
            let mut core = Core::new(mem, PhysAddr::new(START), MACHINE);
            let table = core.boot_table(PhysAddr::new(START + 0x800), bits(11));
            let target = core.slot(table, 2).unwrap();
            core.boot_untyped(target, PhysAddr::new(START + 0x2000), bits(13), false);
        });
    }

    /// Makes an Untyped of 4 KiB at `start`, next to a root at 0x40_1000.
    fn boot_one(start: u64, device: bool) {
        with_window(START, 8, |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START + 0x1000), MACHINE);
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
            let mut core = Core::new(mem, PhysAddr::new(0x1000), MACHINE);
            let table = core.boot_table(PhysAddr::new(0x4000), bits(12));
            let source = core.slot(table, 2).unwrap();
            core.boot_untyped(source, PhysAddr::new(0), bits(12), false);
            retype(
                &mut core,
                table,
                ObjectType::Thread(ThreadSize::Small),
                1,
                3,
            )
            .unwrap();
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

    #[test]
    fn retype_clears_no_ram_before_old_translations_are_gone() {
        with_program(|mut program| {
            program.retype(ObjectType::AddressSpace, 1, 10);
            program.core.delete(program.slot(10));
            let untyped = program.slot(4);
            let target = program
                .core
                .slots(program.table, 10, Count::new(1).unwrap());
            let target = target.unwrap();
            let mut budget = steps(100);
            for _ in 0..3 {
                let run = program
                    .core
                    .retype(untyped, ObjectType::Page, target, &mut budget);
                assert_eq!((run, budget.left()), (Ok(Progress::Unfinished), 100));
                assert_eq!(used(&program.core, untyped), 0x2000);
            }
            assert!(program.core.take_flush());
            let run = program
                .core
                .retype(untyped, ObjectType::Page, target, &mut budget);
            assert_eq!((run, budget.left()), (Ok(Progress::Unfinished), 98));
            let run = program
                .core
                .retype(untyped, ObjectType::Page, target, &mut budget);
            assert_eq!(run, Ok(Progress::Done));
            program.check_rules();
        });
    }

    #[test]
    fn retype_uses_free_ram_while_old_translations_exist() {
        with_program(|mut program| {
            program.retype(ObjectType::AddressSpace, 2, 10);
            program.core.delete(program.slot(10));
            let target = program
                .core
                .slots(program.table, 10, Count::new(1).unwrap());
            let source = program.slot(4);
            let page = ObjectType::Page;
            let run = program
                .core
                .retype(source, page, target.unwrap(), &mut steps(1));
            assert_eq!(run, Ok(Progress::Done));
            assert!(program.core.take_flush(), "the flag is still set");
        });
    }

    #[test]
    fn retype_that_ends_a_mapping_waits_before_it_clears() {
        with_program(|mut program| {
            // The one child of the Untyped is a table that holds the last
            // capability for a Page of another Untyped.
            let size = ObjectType::Untyped(bits(13));
            program.retype(size, 1, 10);
            program.retype(ObjectType::Page, 1, 11);
            let table_type = ObjectType::CapTable(bits(13));
            let inner = program.slot(10);
            let one = |program: &Program| {
                let one = Count::new(1).unwrap();
                program.core.slots(program.table, 12, one).unwrap()
            };
            let run = program
                .core
                .retype(inner, table_type, one(&program), &mut steps(9));
            assert_eq!(run, Ok(Progress::Done));
            let page = program.slot(11);
            program.map_page(page, 0x5000, Rights::ALL).unwrap();
            let inside = program.core.slot(program.slot(12), 1).unwrap();
            program.core.move_cap(page, inside).unwrap();
            program.core.delete(program.slot(12));

            // 127 slots, the first of which held the Page.
            let run = program
                .core
                .retype(inner, table_type, one(&program), &mut steps(200));
            assert_eq!(run, Ok(Progress::Unfinished));
            let run = program
                .core
                .retype(inner, table_type, one(&program), &mut steps(200));
            assert_eq!(run, Ok(Progress::Unfinished));
            assert_eq!(used(&program.core, inner), 0x2000, "nothing was cleared");
            assert!(program.core.take_flush());
            let run = program
                .core
                .retype(inner, table_type, one(&program), &mut steps(200));
            assert_eq!(run, Ok(Progress::Unfinished));
            assert_eq!(used(&program.core, inner), 0);
            let run = program
                .core
                .retype(inner, table_type, one(&program), &mut steps(1));
            assert_eq!(run, Ok(Progress::Done));
        });
    }

    #[test]
    fn finishing_a_table_uses_up_more_steps() {
        with_program(|mut program| {
            program.retype(ObjectType::PageTable, 2, 10);
            program.retype(ObjectType::AddressSpace, 1, 12);
            program.retype(ObjectType::Page, 1, 13);
            let untyped = program.slot(4);
            let mut budget = steps(50);
            let run = program.core.revoke(untyped, &mut budget);
            // One table takes 33 steps. The next one takes what is left.
            assert_eq!((run, budget.left()), (Ok(Progress::Unfinished), 0));
            assert_eq!(program.core.cap(program.slot(11)), Cap::Empty);
            assert_ne!(program.core.cap(program.slot(12)), Cap::Empty);
            let mut budget = steps(50);
            let run = program.core.revoke(untyped, &mut budget);
            assert_eq!((run, budget.left()), (Ok(Progress::Done), 16));
        });
    }

    #[test]
    fn sweep_and_retype_count_tables_in_dying_containers() {
        for is_sweep in [true, false] {
            with_program(|mut program| {
                program.retype(ObjectType::PageTable, 1, 10);
                program.retype(ObjectType::Untyped(bits(8)), 1, 11);
                let outer = program.slot(11);
                let one = Count::new(1).unwrap();
                let target = program.core.slots(program.table, 12, one).unwrap();
                let kind = ObjectType::CapTable(bits(8));
                let run = program.core.retype(outer, kind, target, &mut steps(1));
                assert_eq!(run, Ok(Progress::Done));
                let inside = program.core.slot(program.slot(12), 2).unwrap();
                program.core.move_cap(program.slot(10), inside).unwrap();
                program.core.delete(program.slot(12));

                // Three slots, of which the second held the table.
                let mut budget = steps(100);
                if is_sweep {
                    assert_eq!(program.core.sweep(&mut budget), Progress::Done);
                } else {
                    let run = program.core.retype(outer, kind, target, &mut budget);
                    assert_eq!(run, Ok(Progress::Unfinished));
                }
                assert_eq!(budget.left(), 100 - 3 - 32);
                program.check_rules();
            });
        }
    }

    #[test]
    fn map_calls_check_what_they_are_given() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            let device = program.slot(11);
            let start = PhysAddr::new(1 << 40);
            program.core.boot_untyped(device, start, bits(20), true);
            let one = Count::new(1).unwrap();
            let target = program.core.slots(program.table, 12, one).unwrap();
            let run = program
                .core
                .retype(device, ObjectType::Page, target, &mut steps(1));
            assert_eq!(run, Ok(Progress::Done));
            let [space, page, device, empty] = [3, 10, 12, 50].map(|index| program.slot(index));
            for (page, space, address, access, error) in [
                (empty, empty, 1, Rights::NONE, Error::InvalidAddress),
                (empty, empty, 0x5000, Rights::NONE, Error::InvalidAccess),
                (empty, page, 0x5000, Rights::ALL, Error::EmptySlot),
                (space, empty, 0x5000, Rights::ALL, Error::WrongKind),
                (device, empty, 0x5000, Rights::ALL, Error::EmptySlot),
                (device, page, 0x5000, Rights::ALL, Error::WrongKind),
                (device, space, 1 << 30, Rights::ALL, Error::NoPageTable),
                (page, space, 1 << 30, Rights::ALL, Error::NoPageTable),
                (page, space, 0x1000, Rights::ALL, Error::AddressInUse),
            ] {
                let result = ProgramAddr::new(address)
                    .and_then(|address| program.core.map_page(page, space, address, access, false));
                assert_eq!(result, Err(error));
            }
            // Combine is only for device memory.
            let address = ProgramAddr::new(1 << 30).unwrap();
            for (page, error) in [(device, Error::NoPageTable), (page, Error::InvalidAccess)] {
                let result = program
                    .core
                    .map_page(page, space, address, Rights::ALL, true);
                assert_eq!(result, Err(error));
            }
            program.check_rules();
        });
    }

    #[test]
    fn device_memory_is_mapped_in_its_own_way() {
        with_program(|mut program| {
            let untyped = program.slot(11);
            program
                .core
                .boot_untyped(untyped, PhysAddr::new(1 << 40), bits(20), true);
            let two = Count::new(2).unwrap();
            let target = program.core.slots(program.table, 12, two).unwrap();
            let run = program
                .core
                .retype(untyped, ObjectType::Page, target, &mut steps(1));
            assert_eq!(run, Ok(Progress::Done));
            let [first, second] = [12, 13].map(|index| program.slot(index));
            let read_only = Rights {
                read: true,
                ..Rights::NONE
            };
            for (page, address, access) in
                [(first, 0x5000, Rights::ALL), (second, 0x6000, read_only)]
            {
                program.map_page(page, address, access).unwrap();
                let (object, _) = program.core.cap(page).object().unwrap();
                let entry = program.core.cap(page).mapped().unwrap();
                let expected = MACHINE.tables.page_entry(object, access, true);
                assert_eq!(program.core.mem().read_entry(entry), expected);
                program.check_rules();
            }
            program.core.unmap(first).unwrap();
            let (space, address) = (program.slot(3), ProgramAddr::new(0x5000).unwrap());
            let combining = program
                .core
                .map_page(first, space, address, Rights::ALL, true);
            assert_eq!(combining, Ok(()));
            let (object, _) = program.core.cap(first).object().unwrap();
            let entry = program.core.cap(first).mapped().unwrap();
            let expected = MACHINE.tables.combining_entry(object, Rights::ALL);
            assert_eq!(program.core.mem().read_entry(entry), expected);
            program.check_rules();
            // The kernel cannot read it, and never touches it when it ends.
            let read = program.core.read_page(first, 0, &mut [0]);
            assert_eq!(read, Err(Error::DeviceMemory));
            assert_eq!(
                program.core.revoke(untyped, &mut steps(9)),
                Ok(Progress::Done)
            );
            assert!(program.core.take_flush());
            program.check_rules();
        });
    }

    #[test]
    fn boot_puts_objects_before_the_ranges() {
        with_program(|mut program| {
            program.add_devices();
            let device = program.slot(30);
            let start = PhysAddr::new(1 << 40);
            program.core.boot_untyped(device, start, bits(20), true);
            program.check_rules();
            let ranges = [INTERRUPTS, PORTS, DEVICES].map(|index| program.slot(index));
            assert_eq!(program.core.next_sibling(device), Some(ranges[0]));
            assert_eq!(program.core.next_sibling(ranges[0]), Some(ranges[1]));
            assert_eq!(program.core.next_sibling(ranges[1]), Some(ranges[2]));
            assert_eq!(program.core.next_sibling(ranges[2]), None);
        });
    }

    #[test]
    #[should_panic(expected = "overlaps the window")]
    fn boot_refuses_device_memory_that_the_kernel_can_reach() {
        boot_one(START, true);
    }

    #[test]
    #[should_panic(expected = "overlaps the window")]
    fn boot_refuses_device_memory_around_a_block_of_the_window() {
        with_blocks(&[(START, 8), (0x80_1000, 1)], |mem| {
            let mut core = Core::new(mem, PhysAddr::new(START), MACHINE);
            let table = core.boot_table(PhysAddr::new(RAM), bits(12));
            let target = core.slot(table, 2).unwrap();
            // The second block lies in the middle of it.
            core.boot_untyped(target, PhysAddr::new(0x80_0000), bits(20), true);
        });
    }

    #[test]
    fn boot_accepts_device_memory_next_to_the_window() {
        boot_one(START - 0x1000, true);
        boot_one(START + 0x8000, true);
    }

    #[test]
    #[should_panic(expected = "would be copied into itself")]
    fn a_slot_cannot_be_attached_to_itself() {
        with_program(|mut program| {
            let thread = program.slot(2);
            let own = program.core.thread_slot(thread, 1).unwrap();
            let _ = program.core.attach(thread, 1, own);
        });
    }
}
