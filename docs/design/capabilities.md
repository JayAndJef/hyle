# Design: capabilities and RAM

This page says how `kcore` implements [retype, copy, move, delete and revoke](../spec/syscalls.md). It fixes the types and function signatures, so that the code and its tests can be written separately.

**Status:** under review. Nothing here is written yet.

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

`delete(slot)` has two parts:

1. **Remove.** Check whether this is the last capability for its object. Splice the slot out of the tree and make it empty. If it was the last, destroy the object: a container goes onto the list of dying containers, and every other object is finished.
2. **Drain.** While the list is not empty, take the first dying container and remove the capability in its next slot. When all its slots are empty, take it off the list.

The list uses each dying container's own header for its link, so it needs no extra RAM. New entries go to the front. A dying container that contains the last capability to another container is therefore paused while the inner one is emptied. Its header remembers which slot is next.

`revoke(slot)` removes the first child until there is none, then drains. It does not drain earlier, because draining could delete the very capability being revoked.

## Stopping halfway

Interrupts are off while the kernel runs, so no call may take long. `retype`, `delete` and `revoke` take a `Budget`: a number of steps. A step is one capability removed, one empty slot skipped, or at most 4,096 bytes cleared. When the budget runs out, the call returns `Progress::Unfinished`. The kernel then lets a waiting interrupt in, and repeats the call later.

A budget is easier to test than checking for interrupts inside `kcore`: a test can stop after every possible number of steps.

## RAM

`Window` is the only way to reach RAM that holds kernel objects. It knows where a range of physical addresses is visible: through the kernel's own mapping on a real computer, or in a buffer in a test. Every access is checked against the range. An access outside it is a kernel bug, and the kernel stops.

When an object is finished, `Window::retire` marks its RAM as dead. Under Miri the bytes become uninitialised, so any later read is reported. In other debug builds its first 64 bytes are overwritten with `0xa5`, which no valid slot or header contains.

## Modules

| File | Holds | Unsafe code |
|---|---|---|
| `addr.rs` | `PhysAddr`, `SizeBits` | No |
| `mem.rs` | `Window` | Yes, only here |
| `cap.rs` | `Cap`, `Rights`, `ObjectType`, and how a capability is stored | No |
| `slot.rs` | `SlotAddr`, loading and storing slots | No |
| `tree.rs` | Inserting, removing and moving slots in the tree | No |
| `untyped.rs` | Where new objects go: arithmetic only | No |
| `container.rs` | Headers of CapTables and Threads, and the dying list | No |
| `ops.rs` | `Core` and the operations | No |
| `invariants.rs` | `check_all` | No |

`abi` holds `Error`, because programs see it.

## Types and signatures

```rust,ignore
// abi
pub enum Error {
    InvalidSlot, EmptySlot, SlotInUse, WrongKind, InvalidSize,
    InvalidCount, NotEnoughRam, DeviceMemory, CannotCopy, InvalidBadge,
}

// kcore::mem
impl Window {
    /// # Safety
    /// `base` must be valid for reads and writes of `len` bytes for as long as
    /// the window exists, aligned to 4,096 bytes, and used only through it.
    pub const unsafe fn new(base: *mut u8, start: PhysAddr, len: u64) -> Self;
}

// kcore::cap
pub struct Rights { pub read: bool, pub write: bool, pub extra: bool }
impl Rights { pub const ALL: Self; pub const NONE: Self; }

pub enum ObjectType {
    Untyped(SizeBits), CapTable(SizeBits),
    Thread, Endpoint, Notification, Reply, PageTable, Page,
}

pub enum Cap {
    Empty,
    Root,
    Untyped { start: PhysAddr, size: SizeBits, used: u64, device: bool },
    CapTable { object: PhysAddr, size: SizeBits },
    Thread { object: PhysAddr },
    Endpoint { object: PhysAddr, rights: Rights, badge: u64 },
    Notification { object: PhysAddr, rights: Rights, badge: u64 },
    Reply { object: PhysAddr },
    PageTable { object: PhysAddr },
    Page { object: PhysAddr, rights: Rights, device: bool },
}

// kcore::ops
pub struct Budget { /* steps left */ }
impl Budget { pub const fn new(steps: u32) -> Self; }

pub enum Progress { Done, Unfinished }

impl Core {
    // Boot only.
    /// Takes over `mem` and writes the root slot at `root`.
    pub fn new(mem: Window, root: PhysAddr) -> Self;
    /// Builds a CapTable by hand at `object`, with a capability to itself in its
    /// slot 1. Returns the address of that slot.
    pub fn boot_table(&mut self, object: PhysAddr, size: SizeBits) -> SlotAddr;
    /// Puts an Untyped whose RAM has unknown contents into an empty slot.
    pub fn boot_untyped(&mut self, target: SlotAddr, start: PhysAddr, size: SizeBits, device: bool);

    /// Finds slot `index` of the table that the capability in `table` names.
    pub fn slot(&self, table: SlotAddr, index: u64) -> Result<SlotAddr, Error>;
    /// Returns the capability in a slot.
    pub fn cap(&self, slot: SlotAddr) -> Cap;

    pub fn retype(&mut self, untyped: SlotAddr, kind: ObjectType, table: SlotAddr,
        first: u64, count: u64, budget: &mut Budget) -> Result<Progress, Error>;
    pub fn copy(&mut self, source: SlotAddr, target: SlotAddr,
        rights: Rights, badge: u64) -> Result<(), Error>;
    pub fn move_cap(&mut self, source: SlotAddr, target: SlotAddr) -> Result<(), Error>;
    pub fn delete(&mut self, slot: SlotAddr, budget: &mut Budget) -> Progress;
    pub fn revoke(&mut self, slot: SlotAddr, budget: &mut Budget) -> Result<Progress, Error>;
}

// kcore::invariants
/// Returns the first broken rule found.
pub fn check_all(core: &Core) -> Result<(), Violation>;
pub struct Violation { pub rule: u8, pub place: PhysAddr }
```

`ObjectType` already contains a valid size, so the kernel reports `InvalidSize` when it decodes the call's arguments: `ObjectType::new(type, size)` does this in `cap.rs`. The minimum sizes, 6 for Untyped and 7 for CapTable, are checked there too.

**A `SlotAddr` goes stale.** It is the address of a slot, not a capability. After `retype`, `delete` or `revoke`, the table it was in may be gone, so the caller looks the slot up again.

## How check_all works

It needs no extra memory, so a debug kernel can run it too.

1. It walks the whole tree from the root, following the links. At each slot it checks rules 1, 4, 7, 8, 9, 10 and 11 against the parent and the neighbours. Because siblings are in address order, comparing neighbours is enough to find any overlap.
2. It counts the capabilities it visits. Separately it counts the non-empty slots of all live and dying containers. The two must be equal, or some slot is missing from the tree (rule 7).
3. It walks the list of dying containers (rule 12).
4. It checks that the free part of every Untyped is zero (rule 3).

Rule 2 is about a change, not a state, so `check_all` cannot see it. Rule 3 and the tests against the reference model cover its effects.
