# Invariants

These rules hold before and after every kernel operation, including an operation that stopped halfway to let an interrupt in. `check_all` in `kcore` tests them. **Not checked yet:** rules marked M3 or M4, whose objects do not exist yet.

## Memory

1. **Objects do not overlap.** Two live or dying objects share no byte, unless one is an Untyped that the other was made from.
2. **RAM in use is never reset.** `used` of an Untyped goes down only when the Untyped has no children and no object is dying.
3. **Free RAM is clear.** In an Untyped of ordinary RAM, every byte from `start + used` to its end is zero.
4. **A child lies inside its parent.** If a capability's parent is an Untyped, the object lies between that Untyped's `start` and `start + used`.
5. **Kernel objects are never mapped.** No program can read or write RAM that holds an object other than a Page. *(M3)*
6. **Mappings match capabilities.** Every page table entry for a program belongs to exactly one Page capability and allows no more than its rights. Every mapped Page capability has such an entry. *(M3)*

## Capabilities

7. **Links agree.** The links between slots form one tree. If a slot names another as its neighbour, parent or child, that slot names it back. Every capability in a live or dying container is in the tree exactly once.
8. **Copies stay together.** A child of a capability that is not an Untyped names the same object as its parent. All capabilities for one object that have the same parent are next to each other.
9. **Children are in address order.** The objects of one parent's children never decrease in address from first child to last.
10. **A copy never gains power.** A child that names the same object as its parent has no right that the parent lacks. If the parent has a badge, the child has the same badge.
11. **Capabilities name real objects.** Each capability's kind, address and size match an object that was retyped or made at boot and has not been destroyed since. An Untyped is named by exactly one capability.
12. **Dying objects have no capabilities.** The kernel's list of dying containers holds only containers that no capability names, each once.
13. **A slot is empty or complete.** An empty slot is all zero.

## Threads and messages

14. **A thread is in the queue its state says,** or in none. *(M3)*
15. **An Endpoint's queue holds only senders or only receivers.** *(M4)*
16. **A Reply names at most one thread,** and that thread is waiting for a reply. *(M4)*

## What follows from them

- **Finding the last capability takes four comparisons.** By rule 8, another capability for the same object would be the parent, a child, or a direct neighbour. If none of them names the object, this capability is the last.
- **Revoke is complete.** By rule 7 every descendant can be reached from the capability, so deleting children until none is left deletes them all.

## Example of a broken rule

Suppose `retype` forgot to move `used`, and a program retyped the same Untyped twice, first into a Thread and then into a Page. Both objects would be at 0x4a2000, breaking rule 1. By mapping the Page, the program could change the Thread's saved registers and its capabilities.
