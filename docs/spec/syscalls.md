# System calls

A system call is how a program asks the kernel to do something. This page specifies the five calls that work on capabilities.

**Not specified yet:** thread control and mapping (M3), messages and signals (M4), interrupts and I/O ports (M5).

## Naming a slot

A call names a slot by two numbers, written `table:index`.

- `table` is the index of a slot in the caller's own CapTable that holds a CapTable capability. The value 0 means the caller's own CapTable, which slot 1 of its Thread names.
- `index` is the slot in that table.

So `0:5` is the caller's slot 5, and `8:5` is slot 5 of the table that the caller's slot 8 names.

No call can name a slot of a Thread this way. M3 adds calls that fill them.

The kernel looks at `table` first: whether that index exists, then what the slot holds. Only then does it look at `index`. So `9:0` fails with `EmptySlot` if slot 9 is empty.

**Finding a slot can fail**, in every call, with:

| Error | When |
|---|---|
| `InvalidSlot` | An index is past the end of its table, or `index` is 0. For `retype`, the same goes for every slot after `target` that it needs |
| `EmptySlot` | The slot `table` is empty, or `table` is 0 and the caller has no CapTable |
| `WrongKind` | The slot `table` holds something other than a CapTable, or `table` is 0 and slot 1 of the caller's Thread does |

## Errors

| Error | Meaning |
|---|---|
| `InvalidSlot`, `EmptySlot`, `WrongKind` | As above. The last two also apply to the capability a call works on |
| `SlotInUse` | A slot that must be empty holds a capability |
| `InvalidType` | There is no object type with this number |
| `InvalidSize` | The size is not allowed for this object type |
| `InvalidCount` | The number of objects is 0 or more than 256 |
| `NotEnoughRam` | The new objects do not fit in the Untyped |
| `DeviceMemory` | Device memory cannot become this type of object |
| `CannotCopy` | This kind of capability cannot be copied |
| `InvalidBadge` | A badge was given for a capability that has one, or that cannot have one |

If several apply, the call returns the first one in this order: errors in the numbers it was given, errors of finding its slots in the order they are listed, then the other checks in the order below. A call that returns an error has changed nothing a program can observe. There are two exceptions. `revoke` can stop with part of its work done, and `retype` can empty dying containers before it fails.

## retype

`retype(source, type, size, count, target)` turns part of the Untyped in slot `source` into `count` new objects. It puts a capability for each into the slot `target` and the slots after it.

`type` is a number: 0 Untyped, 1 CapTable, 2 Thread, 3 Endpoint, 4 Notification, 5 Reply, 6 PageTable, 7 Page.

`size` is the power of two that is each object's size in bytes. For types with one fixed size it must be 0.

Checks, in order:

1. `type` exists, `size` is allowed for it, and `count` is from 1 to 256: `InvalidType`, `InvalidSize`, `InvalidCount`.
2. `source` holds an Untyped: `EmptySlot`, `WrongKind`.
3. For device memory, `type` is Page or Untyped: `DeviceMemory`.
4. All `count` slots from `target` on are empty: `SlotInUse`.
5. The objects fit: `NotEnoughRam`.

The objects are placed one after another at multiples of their size. Where they start depends on the Untyped's children:

| Children | What happens |
|---|---|
| None | The kernel resets the Untyped, unless `used` is already 0. The objects start at its beginning |
| Some, and the objects fit in the free part | The objects start there |
| Some, and the objects do not fit in the free part | The kernel empties dying children, from the first child on, until it meets a live one. If none is left, it continues as in the first row. Otherwise check 5 fails |

If the objects are too large for the whole Untyped, check 5 fails at once. A call that fails later may have emptied some dying children. The kernel would have done that anyway.

One of those dying children can hold the last capability for the calling Thread. The Thread then dies, and the call never returns to it.

The new capabilities are children of the Untyped, after its existing children.

## copy

`copy(source, target, rights, badge)` puts a second capability for the same object into an empty slot. The copy is a child of the source.

- The copy has the rights that are in both the source and `rights`. Asking for a right the source lacks is not an error: the copy does not get it. For kinds without rights, `rights` is ignored.
- `badge` 0 means the copy gets the source's badge. Any other value sets the copy's badge. This works only for an Endpoint or Notification capability without a badge.
- A copy of a Page capability starts unmapped.

The badge tells a receiver which copy a message came through. Whoever has a copy *without* a badge can make copies with any badge, and so pose as someone else. Give programs only copies that already have one.

Checks, in order:

1. `source` holds a capability: `EmptySlot`.
2. It is not an Untyped: `CannotCopy`.
3. The badge is allowed: `InvalidBadge`.
4. `target` is empty: `SlotInUse`.

## move

`move(source, target)` moves a capability to an empty slot. Its parent, children, rights and badge stay the same. The source becomes empty.

Checks, in order: `source` holds a capability (`EmptySlot`), `target` is empty (`SlotInUse`). Moving a capability to its own slot fails with `SlotInUse`.

## delete

`delete(slot)` empties a slot. Copies of the capability keep working. Its children become children of its parent, in the same place among the parent's children.

If it was the last capability for its object, the object dies, as [Objects](objects.md) describes. The call does not wait until a dying container is empty.

Deleting an empty slot succeeds. The only errors are those of finding the slot.

## revoke

`revoke(slot)` deletes all descendants of a capability, and empties the dying containers among them. The capability itself stays. If the slot is empty, the error is `EmptySlot`.

When the call succeeds, nothing made from the capability is left. After revoking an Untyped, all its RAM can be used again.

**Revoke from outside.** A capability can lie in a CapTable that is itself one of its descendants. Revoking it then destroys that table, and the capability with it. The call stops with `EmptySlot`, and descendants it has not reached stay. If the calling thread is a descendant, the call stops as soon as the thread dies. seL4 has the same limits. To avoid them, revoke from a thread and a table that do not descend from the capability. If the capability was for an Untyped made at boot, its RAM is lost for good, as [Objects](objects.md#losing-ram-for-good) explains.

**Revoke is sure to finish only if it is faster than the copying.** Another thread that holds a descendant can copy it or retype it between two steps. A caller with a higher priority than those threads always finishes.

## Long calls

`retype` and `revoke` can take many steps. Interrupts stay off inside the kernel, so these calls work in steps of bounded length. When an interrupt is waiting, the kernel handles it and then runs the same call again from the start, with the same arguments. Each run continues where the last one stopped, because the finished part is already done: fewer descendants are left, or `used` is lower.

Other threads can run in between. If one of them deletes the capability being revoked, the next run fails with `EmptySlot`, and the remaining descendants stay. If it also puts another capability into the slot, the next run revokes that one. Threads that share a CapTable must agree on who uses which slot.

`copy`, `move` and `delete` always finish in one run.

## Example: taking memory back

A memory server gave the shell a shared Page. The server's slot 50 holds the original capability, a child of the Untyped in slot 90. The shell's slot 7 holds a copy with only the Read right.

```text
slot 90 (server)   Untyped at 0x4a2000
  slot 50 (server)   Page at 0x4a2000, Read Write Extra
    slot 7 (shell)     Page at 0x4a2000, Read
```

| The server calls | Result |
|---|---|
| `revoke(0:50)` | The shell's slot 7 is empty. The server still has the Page |
| `delete(0:50)` instead | The shell keeps its copy, now a child of slot 90. The Page lives on |
| `revoke(0:90)` instead | Slots 50 and 7 are empty and the Page is destroyed. The RAM can be reused |

## Open questions

- **For M4:** a sender may already be waiting at an Endpoint when its capability is revoked. seL4 has a separate call to remove such senders by badge. Whether locOS needs one is not decided.
