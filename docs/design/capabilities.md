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

`delete(slot)` takes a fixed number of steps:

1. Check whether this is the last capability for its object: compare it with `prev`, `next` and `first_child`.
2. If it is the last one for a container, **move its place in the tree to the container's header**. The header becomes a slot of kind Dying, and the container goes onto the list of dying containers.
3. Otherwise splice the slot out of the tree. If it was the last one, finish the object.
4. Make the slot empty.

```text
before:  U: A, T, C        T is the last capability for the table at 0x4000

after:   U: A, D, C        D is the header at 0x4000, of kind Dying
```

A header is 64 bytes, the same as a slot, so it needs no extra RAM. Since the header has the address of its object, the children of U stay in address order. While D is there, U has a child and cannot be reset.

**The list of dying containers** lets the kernel find them on a timer tick. A dying container has no children, so its header's two child links are free, and they hold the list's links. New entries go to the end.

**Emptying** a dying container deletes the capability in its next slot, as `delete` does. The header remembers which slot is next. When no slot is left, the kernel takes the header out of the tree and the list, and the container is finished. There is no recursion: a container that dies on the way gets its own place in the tree and the list.

`revoke(slot)` repeats this until the capability has no children:

- If the first child is a dying container, empty one of its slots.
- Otherwise delete the first child.

`retype` does the same with dying children only, and stops at the first live one.

## Stopping halfway

Interrupts are off while the kernel runs, so no call may take long. `retype`, `revoke` and `sweep` take a `Budget`: a number of steps. A step is one slot emptied or skipped, or at most 4,096 bytes cleared. A budget is easier to test than asking for interrupts inside `kcore`: a test can stop after every possible number of steps.

`retype` and `revoke` return `Progress::Unfinished` when they must run again. The kernel then lets a waiting interrupt in, **looks up all slots again**, and repeats the call. Two rules make this safe:

- **A run ends when it finishes a container.** That container may have held the slots the call was given, so their addresses must not be used any more.
- **A run of `retype` either prepares or creates.** If it had to empty a container or clear RAM, it returns `Unfinished`, even if budget is left. Only a run that needed no preparation creates the objects, all at once.

Every run makes progress if its budget is at least 1. A budget of 0 is not allowed.

## RAM

`Window` is the only way to reach RAM that holds kernel objects. It knows where a range of physical addresses is visible: through the kernel's own mapping on a real computer, or in a buffer in a test. Every access is checked against the range. An access outside it is a kernel bug, and the kernel stops.

When an object in ordinary RAM is finished, `Window::retire` marks its RAM as dead. Under Miri the bytes become uninitialised, so any later read is reported. In other debug builds its first 64 bytes are overwritten with `0xa5`, which no valid slot contains. Device memory is outside the window and is never touched.

## Modules

| File | Holds | Unsafe code |
|---|---|---|
| `addr.rs` | `PhysAddr`, `SizeBits` | No |
| `mem.rs` | `Window` | Yes, only here |
| `cap.rs` | `Cap`, `Rights`, `ObjectType`, and how a capability is stored | No |
| `slot.rs` | `SlotAddr`, loading and storing slots | No |
| `tree.rs` | Inserting, removing and moving slots in the tree | No |
| `untyped.rs` | Where new objects go: arithmetic only | No |
| `container.rs` | Dying containers: their headers, their list and emptying them | No |
| `ops.rs` | `Core` and the operations | No |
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
    /// # Safety
    /// `base` must be valid for reads and writes of `len` bytes for as long as
    /// the window exists, aligned to 4,096 bytes, and used only through it.
    pub const unsafe fn new(base: *mut u8, start: PhysAddr, len: u64) -> Self;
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
    Thread, Endpoint, Notification, Reply, PageTable, Page,
}

pub enum Cap {
    Empty,
    Root,
    /// The header of a dying container with `slots` slots. `next` is the first
    /// that may still hold a capability.
    Dying { object: PhysAddr, slots: u64, next: u64 },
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
impl Budget { pub const fn new(steps: NonZeroU32) -> Self; }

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

    /// Finds `count` neighbouring slots, starting at `first`.
    pub fn slots(&self, table: SlotAddr, first: u64, count: Count) -> Result<Slots, Error>;

    pub fn retype(&mut self, source: SlotAddr, kind: ObjectType, target: Slots,
        budget: &mut Budget) -> Result<Progress, Error>;
    pub fn copy(&mut self, source: SlotAddr, target: SlotAddr,
        rights: Rights, badge: u64) -> Result<(), Error>;
    pub fn move_cap(&mut self, source: SlotAddr, target: SlotAddr) -> Result<(), Error>;
    pub fn delete(&mut self, slot: SlotAddr);
    pub fn revoke(&mut self, slot: SlotAddr, budget: &mut Budget) -> Result<Progress, Error>;
    /// Empties dying containers, oldest first. The kernel calls this on timer
    /// ticks and when no thread wants to run. `Done` means none is left.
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

**A Thread's slots.** `Core::thread_slot(thread: SlotAddr, index: u64)` finds slot 1 to 3 of the Thread that a capability names, as `slot` does for a CapTable. In M3 the thread calls use it. Until then only tests do.

## How check_all works

It needs no extra memory, so a debug kernel can run it too, on a small system.

1. It walks the whole tree from the root, following the links. At each slot it checks rules 1, 4, 7, 8, 10, 11, 12 and 13 against the parent and the neighbours. Because siblings are in address order and children lie inside their parent, comparing neighbours is enough to find any overlap.
2. For each container it meets, live or dying, it checks that every non-empty slot can reach the root by following the links upwards. It also counts those slots. The total must equal the number of slots the walk visited (rule 9).
3. It checks that the list of dying containers and the Dying headers in the tree match (rule 14), and that empty slots and live headers are zero (rule 15).
4. It checks that the free part of every Untyped is zero (rule 3).

Rule 2 is about a change, not a state, so `check_all` cannot see it. The tests against the reference model cover its effects.
