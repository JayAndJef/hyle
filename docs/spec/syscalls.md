# System calls

A system call is how a program asks the kernel to do something. This page specifies the five calls that work on capabilities.

**Not specified yet:** thread control and mapping (M3), messages and signals (M4), interrupts and I/O ports (M5).

## Naming a slot

A call names a slot by two numbers, written `table:index`.

- `table` is the index of a slot in the caller's own CapTable that holds a CapTable capability. The value 0 means the caller's own CapTable.
- `index` is the slot in that table.

So `0:5` is the caller's slot 5, and `8:5` is slot 5 of the table that the caller's slot 8 names.

## Errors

A call that returns an error has changed nothing a program can observe.

| Error | Meaning |
|---|---|
| `InvalidSlot` | An index is 0 or past the end of the table |
| `EmptySlot` | A slot that must hold a capability is empty |
| `SlotInUse` | A slot that must be empty holds a capability |
| `WrongKind` | The capability is for a different kind of object than the call needs |
| `InvalidSize` | The size is not allowed for this object type |
| `InvalidCount` | The number of objects is 0 or more than 256 |
| `NotEnoughRam` | The new objects do not fit in the Untyped |
| `DeviceMemory` | Device memory cannot become this type of object |
| `CannotCopy` | This kind of capability cannot be copied |
| `InvalidBadge` | A badge was given for a capability that has one, or that cannot have one |

If several apply, the call returns the first one in the order of its checks below.

## retype

`retype(untyped, type, size, table, first, count)` turns part of an Untyped into `count` new objects. It puts a capability for each into the slots `first`, `first + 1` and so on of `table`.

`size` is the power of two that is each object's size in bytes. For types with one fixed size it must be 0.

Checks, in order:

1. `untyped` names a slot that holds an Untyped: `InvalidSlot`, `EmptySlot`, `WrongKind`.
2. `size` is allowed for `type`: `InvalidSize`.
3. `count` is from 1 to 256: `InvalidCount`.
4. For device memory, `type` is Page or Untyped: `DeviceMemory`.
5. `table` names a CapTable, all slots from `first` to `first + count − 1` exist, and all are empty: `InvalidSlot`, `EmptySlot`, `WrongKind`, `SlotInUse`.
6. The objects fit: `NotEnoughRam`. If the Untyped has no children, all of it counts as free. Otherwise the RAM after `used` does.

Then, if the Untyped has no children and `used` is not 0, the kernel finishes pending destruction and resets the Untyped. The objects are placed one after another, each at a multiple of its size. The new capabilities are children of the Untyped, after its existing children.

## copy

`copy(source, target, rights, badge)` puts a second capability for the same object into an empty slot. The copy is a child of the source.

- The copy has the rights that are in both the source and `rights`. Asking for a right the source lacks is not an error: the copy does not get it. For kinds without rights, `rights` is ignored.
- `badge` 0 means the copy gets the source's badge. Any other value sets the copy's badge. This works only for an Endpoint or Notification capability without a badge.
- A copy of a Page capability starts unmapped.

Checks, in order: `source` holds a capability (`InvalidSlot`, `EmptySlot`), it is not an Untyped (`CannotCopy`), the badge is allowed (`InvalidBadge`), `target` is empty (`InvalidSlot`, `SlotInUse`).

To give away part of an Untyped, retype it into smaller Untypeds.

## move

`move(source, target)` moves a capability to an empty slot. Its parent, children, rights and badge stay the same. The source becomes empty.

Checks, in order: `source` holds a capability (`InvalidSlot`, `EmptySlot`), `target` is empty (`InvalidSlot`, `SlotInUse`).

## delete

`delete(slot)` empties a slot. Copies of the capability keep working. Its children become children of its parent, in the same place among the parent's children.

If it was the last capability for its object, the object is destroyed, as [Objects](objects.md) describes. The call returns when all destruction is finished, including any that an earlier call left pending.

Deleting an empty slot succeeds. The only error is `InvalidSlot`.

## revoke

`revoke(slot)` deletes all descendants of a capability. The capability itself stays.

It deletes the descendants first, then finishes all pending destruction. The errors are `InvalidSlot` and `EmptySlot`.

A program can revoke a capability that its own thread or CapTable descends from. The capability, the caller or its table may then be destroyed along with the rest.

## Long calls

`retype`, `delete` and `revoke` can take many steps. Interrupts stay off inside the kernel, so these calls work in steps of bounded length. When an interrupt is waiting, the kernel handles it and then runs the same call again from the start, with the same arguments. Each run continues where the last one stopped, because the finished part is already done:

| Call | What is already done when it runs again |
|---|---|
| `delete` | The slot is empty, so only pending destruction is left |
| `revoke` | Fewer descendants are left |
| `retype` | Less destruction is pending, and `used` is lower |

Other threads can run in between. If one of them deletes the capability being revoked, the repeated call fails with `EmptySlot`. The remaining descendants then stay, as children of the deleted capability's parent.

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
