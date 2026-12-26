# Design: capabilities and RAM

This page says how `kcore` implements [retype, copy, move, delete and revoke](../spec/syscalls.md). It fixes the types and function signatures, so that the code and its tests can be written separately.

**Status:** implemented in `kcore`. The tests compare it with a model written separately from the specification.

## The derivation tree

The kernel must answer three questions in a few steps, however many capabilities exist:

1. Does this Untyped have children? If not, its RAM can be reset.
2. Is this the last capability for its object? If so, the object must be destroyed.
3. What descends from this capability? Revoke deletes all of it.

Each slot therefore has four links:

| Link | Points to |
|---|---|
| `first_child`, `last_child` | The first and last child, or nothing |
| `prev` | The previous sibling. For a first child: its parent |
| `next` | The next sibling. For a last child: its parent |

```text
U ── first_child ──▶ A ◀──▶ B ◀──▶ C ◀── last_child ── U
                     │             │
                   prev = U      next = U
```

A slot `s` is a first child exactly when `s.prev.first_child` is `s`. It is a last child exactly when `s.next.last_child` is `s`.

**Why only the first and last child point to the parent.** Deleting a capability hands its children to its parent. If every child stored its parent, that would mean changing every one of them, and there could be thousands. Here it takes at most four changes: the child list is spliced in where the deleted capability was.

```text
delete B, which has children X and Y:

before:  U: A, B, C      B: X, Y
after:   U: A, X, Y, C
```

**The root.** One extra slot, in RAM that belongs to the kernel, has kind Root. The capabilities made at boot are its children. So every real slot has a parent, and no link has a special case for "no parent". No program can name the root, and it is never deleted.

**Where new capabilities go.** A copy becomes the first child of its source. A retyped object becomes the last child of its Untyped, which keeps children in address order. Capabilities made at boot are inserted in address order.

## Deleting

`delete(slot)` takes a fixed number of steps:

1. Check whether this is the last capability for its object: compare it with `prev`, `next` and `first_child`.
2. If it is the last one for a container, **move its place in the tree to the container's header**. The header becomes a slot of kind Dying, and the container goes onto the list of dying containers.
3. Otherwise splice the slot out of the tree. If it was the last one for another kind of object, finish the object. An Untyped is never finished this way: its RAM still holds live objects.
4. Make the slot empty.

```text
before:  U: A, T, C        T is the last capability for the table at 0x4000

after:   U: A, D, C        D is the header at 0x4000, of kind Dying
```

A header is 64 bytes, the same as a slot, so it needs no extra RAM. Since the header has the address of its object, the children of U stay in address order. While D is there, U has a child and cannot be reset.

**The list of dying containers** lets the kernel find them again later. The header holds the list's links in two fields of its own. Its child links stay empty, because a dying container has no children. Mixing the two kinds of link would break the test for a last child. New entries go to the end.

**Emptying** a dying container deletes the capability in its next slot, as `delete` does. The header remembers which slot is next. The step that empties the last slot also takes the header out of the tree and the list, and the container is finished. Deleting a capability can change the links of the very header being worked on, so the kernel stores the new position first and never writes the whole header back.

There is no recursion: a container that dies on the way gets its own place in the tree and the list.

`revoke(slot)` repeats this until the capability has no children:

- If the first child is a dying container, empty one of its slots.
- Otherwise delete the first child.

Emptying a dying container can delete the capability being revoked. So after every step `revoke` checks that its slot still holds one, and fails with `EmptySlot` if not. An empty slot also has no children, and must not be mistaken for a finished revoke.

`retype` empties dying children in the same way when it needs room, and stops at the first live child.

## Stopping halfway

Interrupts are off while the kernel runs, so no call may take long. `retype`, `revoke` and `sweep` take a `Budget`: a number of steps. A step is one slot emptied or skipped, or at most 4,096 bytes cleared. A budget is easier to test than asking for interrupts inside `kcore`: a test can stop after every possible number of steps.

`retype` and `revoke` return `Progress::Unfinished` when they must run again. The kernel then lets a waiting interrupt in, **looks up all slots again**, and repeats the call. Two rules make this safe:

- **A run of `retype` or `revoke` ends when it finishes a container,** and returns `Unfinished`. That container may have held the slots the call was given, so their addresses must not be used any more. `sweep` is given no slots, so it continues.
- **A run of `retype` either prepares or creates.** If it had to empty a container or clear RAM, it returns `Unfinished`, even if budget is left. Only a run that needed no preparation creates the objects, all at once. That costs no budget, because there are at most 256 and each takes a fixed number of steps.

Every run makes progress if its budget is at least 1. A budget of 0 is not allowed.

## RAM

`Window` is the only way to reach RAM that holds kernel objects. It knows where up to 16 blocks of physical addresses are visible: through the kernel's own mapping on a real computer, or in buffers in a test. Every access is checked against the blocks, the largest first. An access outside them is a kernel bug, and the kernel stops.

The blocks also hold RAM that is not the core's, such as the kernel's page tables and the Pages of the first program. Whoever creates the `Window` promises that nothing else changes a kernel object, or RAM that an Untyped covers.

When an object in ordinary RAM is finished, `Window::retire` marks its RAM as dead. Under Miri the bytes become uninitialised, so any later read is reported. In other debug builds its first 64 bytes are overwritten with `0xa5`, which no valid slot contains. Device memory is never touched, even where the window happens to cover it.

For a PageTable, AddressSpace or DeviceSpace, the mark goes into the second half, which neither the processor nor an IOMMU reads. They can still be using the first half at that moment, as [Threads and address spaces](threads.md#old-translations) explains.

## Modules

| File | Holds | Unsafe code |
|---|---|---|
| `addr.rs` | `PhysAddr`, `ProgramAddr`, `SizeBits` | No |
| `mem.rs` | `Window`, and [`limit`](threads.md#numbers-that-choose-a-place) | Yes, only here |
| `cap.rs` | `Cap`, `Rights`, `ObjectType`, and how a capability is stored | No |
| `slot.rs` | `SlotAddr`, loading and storing slots | No |
| `tree.rs` | Inserting, removing and moving slots in the tree | No |
| `untyped.rs` | Where new objects go: arithmetic only | No |
| `container.rs` | Dying containers: their headers, their list and emptying them | No |
| `ops.rs` | `Core` and the operations | No |
| `calls.rs` | Turning the registers of a system call into an operation, and its result into a number | No |
| `boot.rs` | Which RAM becomes what at boot: arithmetic only | No |
| `elf.rs` | Reading the file of the first program | No |
| `machine.rs`, `thread.rs`, `queue.rs`, `ring.rs`, `paging.rs`, `clock.rs` | [Threads and address spaces](threads.md) | No |
| `processor.rs` | [Whether untrusted programs are possible](threads.md#which-processors-are-good-enough) | No |
| `share.rs`, `request.rs` | [Processor time](processor-time.md) | No |
| `message.rs` | [Messages](messages.md) | No |
| `device.rs`, `acpi.rs`, `bytes.rs` | [Devices](devices.md) | No |
| `iommu.rs` and the folder `iommu` | [What a device can reach](iommu.md) | No |
| `invariants.rs` | `check_all` | No |

`abi` holds `Error`, because programs see it.

## Types and signatures

```rust,ignore
// abi
pub enum Error {
    InvalidSlot, EmptySlot, SlotInUse, WrongKind, InvalidType, InvalidSize,
    InvalidCount, NotEnoughRam, DeviceMemory, CannotCopy, InvalidBadge,
}

// kcore::mem
impl Window {
    // Both are unsafe. The comments in `mem.rs` say what the caller promises.
    pub const unsafe fn new(base: *mut u8, start: PhysAddr, len: u64) -> Self;
    pub unsafe fn add(&mut self, base: *mut u8, start: PhysAddr, len: u64) -> bool;
}

// kcore::cap
pub struct Rights { pub read: bool, pub write: bool, pub extra: bool }
impl Rights { pub const ALL: Self; pub const NONE: Self; }

impl ObjectType {
    /// Decodes the arguments of a retype call.
    pub fn new(kind: u64, size: u64) -> Result<Self, Error>;
}
pub enum ObjectType {
    Untyped(SizeBits), CapTable(SizeBits),
    Thread(ThreadSize), Endpoint, Notification, Reply, PageTable, Page, AddressSpace,
    DeviceSpace,
}

/// An object with slots inside.
/// The last two have no slots. They are here only when they die while Threads
/// wait there.
pub enum Container { CapTable(SizeBits), Thread(ThreadSize), Endpoint, Notification }

pub enum Cap {
    Empty,
    Root,
    /// The header of a dying container. Slots before `position` are empty.
    /// `newer` and `older` are its neighbours in the list of dying containers.
    Dying { container: Container, position: u64,
        older: Option<SlotAddr>, newer: Option<SlotAddr> },
    Untyped { start: PhysAddr, size: SizeBits, used: u64, device: bool },
    CapTable { object: PhysAddr, size: SizeBits },
    Thread { object: PhysAddr, size: ThreadSize },
    Endpoint { object: PhysAddr, rights: Rights, badge: u64 },
    Notification { object: PhysAddr, rights: Rights, badge: u64 },
    Reply { object: PhysAddr },
    PageTable { object: PhysAddr, mapped: Option<Mapping> },
    AddressSpace { object: PhysAddr },
    DeviceSpace { object: PhysAddr },
    Page { object: PhysAddr, rights: Rights, device: bool, mapped: Option<Mapping> },
}

// kcore::ops
pub struct Budget { /* steps left */ }
impl Budget { pub const fn new(steps: NonZeroU32) -> Self; pub const fn left(&self) -> u32; }

pub enum Progress { Done, Unfinished }

impl Core {
    // Boot only.
    /// Takes over `mem` and writes the root slot at `root`.
    pub fn new(mem: Window, root: PhysAddr, machine: Machine) -> Self;
    /// Builds a CapTable by hand at `object`, with a capability to itself in its
    /// slot 1. Returns the address of that slot.
    pub fn boot_table(&mut self, object: PhysAddr, size: SizeBits) -> SlotAddr;
    /// Puts an Untyped whose RAM has unknown contents into an empty slot.
    pub fn boot_untyped(&mut self, target: SlotAddr, start: PhysAddr, size: SizeBits, device: bool);

    // `boot_object`, `boot_start`, `current` and `find`: see "Booting into the
    // first program".

    /// Finds slot `index` of the table that the capability in `table` names.
    pub fn slot(&self, table: SlotAddr, index: u64) -> Result<SlotAddr, Error>;
    /// Finds slot 1, 2 or 3 of the Thread that the capability in `thread` names.
    pub fn thread_slot(&self, thread: SlotAddr, index: u64) -> Result<SlotAddr, Error>;
    /// Returns the capability in a slot.
    pub fn cap(&self, slot: SlotAddr) -> Cap;

    // Reading the tree and the list, for checks and tests.
    pub fn root(&self) -> SlotAddr;
    pub fn first_child(&self, slot: SlotAddr) -> Option<SlotAddr>;
    pub fn next_sibling(&self, slot: SlotAddr) -> Option<SlotAddr>;
    pub fn oldest_dying(&self) -> Option<SlotAddr>;

    // The contents of a Page in ordinary RAM. Only tests use
    // these so far.
    pub fn read_page(&self, page: SlotAddr, offset: u64, bytes: &mut [u8]) -> Result<(), Error>;
    pub fn write_page(&mut self, page: SlotAddr, offset: u64, bytes: &[u8]) -> Result<(), Error>;

    /// Finds `count` neighbouring slots, starting at `first`.
    pub fn slots(&self, table: SlotAddr, first: u64, count: Count) -> Result<Slots, Error>;

    pub fn retype(&mut self, source: SlotAddr, kind: ObjectType, target: Slots,
        budget: &mut Budget) -> Result<Progress, Error>;
    pub fn copy(&mut self, source: SlotAddr, target: SlotAddr,
        rights: Rights, badge: u64) -> Result<(), Error>;
    pub fn move_cap(&mut self, source: SlotAddr, target: SlotAddr) -> Result<(), Error>;
    pub fn delete(&mut self, slot: SlotAddr);
    pub fn revoke(&mut self, slot: SlotAddr, budget: &mut Budget) -> Result<Progress, Error>;
    /// Empties dying objects in turns, one step each. The kernel calls this once per
    /// turn. `Done` means none is left.
    pub fn sweep(&mut self, budget: &mut Budget) -> Progress;
}

// kcore::invariants
/// Returns the first broken rule found.
pub fn check_all(core: &Core) -> Result<(), Violation>;
pub struct Violation { pub rule: u8, pub place: PhysAddr }
```

Two more small types keep wrong values out. `Count` is a number from 1 to 256. `Slots` is a range of neighbouring slots in one table, which `Core::slots` has checked to exist, but not to be empty.

**The order of checks.** The kernel decodes `type`, `size` and `count` first, then finds the slots `source` and `target`, then calls `Core::retype` for the remaining checks. This is the order the specification asks for.

**A `SlotAddr` goes stale.** It is the address of a slot, not a capability. Every `SlotAddr` passed in must lie in a live container. After a call that takes a budget, the table it was in may be gone, so the caller looks the slot up again.

**A Thread's slots** are filled by `attach`, which deletes what was there and puts in a copy. No call can name them in another way.

**Reading or writing a Page** fails with `EmptySlot` or `WrongKind` for a wrong slot, `DeviceMemory` for a device Page, and `InvalidSize` if the bytes do not lie inside the Page.

## How check_all works

It needs no extra memory. It is slow, because step 2 takes time that grows with the square of the number of siblings: about 1.5 seconds for 16,000 in a prototype. So it is for tests and for small systems, and the kernel does not run it routinely.

1. It walks the whole tree from the root, following the links. At each slot it checks rules 1, 4, 7, 8, 10, 11, 12 and 13 against the parent and the neighbours. Because siblings are in address order and children lie inside their parent, comparing neighbours is enough to find any overlap.
2. For each container it meets, live or dying, it follows the links upwards from every non-empty slot. It must reach the root, and at every link on the way the other slot must point back. A limit on the number of links stops it if they form a loop. It looks into a live container only at the topmost and first of its capabilities, so that each is visited once.
3. It compares two totals: the slots the walk visited, and the slots found in step 2 plus the Dying headers plus the root. They must be equal (rule 9).
4. It follows the list of dying containers. Every entry must be a Dying header whose neighbours in the list point back, and there must be as many entries as Dying headers in the tree (rule 14).
5. It checks that empty slots and the headers of live containers are zero (rule 15), and that the free part of every Untyped is zero (rule 3).
6. It compares the list of [connected devices](iommu.md#connections) with its CapTable, and with what the IOMMUs were told (rules 22 and 30).

**What it cannot see:**

- What the IOMMUs remember, and what is in their tables. It only knows what `kcore` has asked for (rule 31).
- What the processor has forgotten (rule 32). It only sees that the last Thread that ran is live.
- Rule 2 is about a change, not a state.
- A capability for an object without slots, such as an Endpoint, still looks valid if the object was finished too early.
- A copy that became a sibling of its source instead of a child looks like an ordinary tree.

The tests against the reference model cover the first and the last. For the second they notice only Pages, whose contents they compare. A unit test checks the comparison that decides it, for every kind of object.

**The layout of a Thread:** its 64-byte header stays zero while it lives, and its slots end at byte 256. [Threads and address spaces](threads.md#the-bytes-of-a-thread) lists the rest. A Thread of 4,096 bytes has the same layout, with more room at the end for the registers of AVX-512.
