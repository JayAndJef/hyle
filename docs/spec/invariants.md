# Invariants

These rules hold before and after every kernel operation, including an operation that stopped halfway to let an interrupt in. `check_all` in `kcore` tests them. **Not checked:** rule 2, which is about a change and not a state, and the rules marked M4, whose objects do nothing yet.

## Memory

1. **Objects do not overlap.** Two objects that are live or dying share no byte, unless one is an Untyped that the other was made from, directly or through further Untypeds.
2. **RAM in use is never reset.** `used` of an Untyped goes down only when the Untyped has no children.
3. **Free RAM is clear.** In an Untyped of ordinary RAM, every byte from `start + used` to its end is zero.
4. **A child lies inside its parent.** If a capability's parent is an Untyped, the object lies between that Untyped's `start` and `start + used`.
5. **Kernel objects are never mapped.** No program can read or write RAM that holds an object, other than a Page and the Untypeds around it. This follows from rules 1 and 6.
6. **Mappings match capabilities.** Each entry for programs in a PageTable or AddressSpace is empty, was made at boot, or belongs to exactly one capability. That capability records the entry, and the back link of the entry names the capability's slot. The entry points to the capability's object and allows no more than its rights. An empty entry has no back link.
7. **Device memory stays device memory.** A child has the same `device` value as its parent, if both kinds have one. Only Untypeds and Pages lie in device memory.

## Capabilities

8. **Links agree.** The links between slots form one tree below the root. If a slot names another as its neighbour, parent or child, that slot names it back.
9. **The tree is complete.** Besides the root, the tree holds exactly the non-empty slots of live and dying containers and the headers of dying containers, each once.
10. **Copies stay together.** A child of a capability that is neither an Untyped nor the root names the same object as its parent.
11. **Children are in address order.** Two neighbouring children of one parent either name the same object, which two Untypeds never do, or the first one's object ends at or before the start of the second one's.
12. **A copy never gains power.** A child that names the same object as its parent has no right that the parent lacks. If the parent has a badge, the child has the same badge.
13. **Capabilities name real objects.** Each capability's kind, address and size match an object that was made by retype or at boot, and that is not dying or finished.
14. **Dying containers are listed.** The kernel's list of dying containers holds exactly the containers that no capability names and that are not finished, each once.
15. **An empty slot is all zero.** So is the header of a live container.

## Threads and messages

16. **A thread is in the queue its state says,** or in none. A Ready Thread is in the queue of its priority, exactly once. No other Thread, and no dying one, is in any queue. The links of a queue agree in both directions. Exactly the current Thread is Running.
17. **An Endpoint's queue holds only senders or only receivers.** *(M4)*
18. **A Reply names at most one thread,** and that thread is waiting for a reply. *(M4)*

## Address spaces

19. **Tables have one level.** An entry of an AddressSpace leads to a PageTable. Going down from there, PageTables of levels 3 and 2 lead only to PageTables, and those of level 1 only to Pages. The same holds within a chain of PageTables that is not mapped in any AddressSpace: no table holds both Pages and PageTables.
20. **The kernel's half is the same everywhere.** The entries for the kernel in each AddressSpace are equal to those that boot made.

## What follows from them

- **Finding the last capability takes three comparisons.** Compare a capability with its previous neighbour, its next neighbour and its first child. If none names the same object, it is the last one. A copy further away would break rule 10 or 11. If the parent names the object, so do all siblings, and an only child has its parent as its neighbour.
- **An Untyped without children contains nothing.** Every live object has a capability in the tree (rule 9), and every dying container has its header there. By rules 4 and 11 they are below the Untyped they were made from. So it is safe to reset.
- **No old mapping survives.** A Page is finished only with its last capability, and deleting a capability removes its mapping (rule 6). So when RAM is reused, no entry points to it.
- **No old reference to a table survives.** When a table is finished, its back links lead to every capability that names one of its entries. Those capabilities then forget the entry.
- **Revoke is complete.** By rule 8 every descendant can be reached from the capability, so removing children until none is left removes them all.

## Example of a broken rule

Suppose `retype` forgot to move `used`, and a program retyped the same Untyped twice, first into a Thread and then into a Page. Both objects would be at 0x4a2000, breaking rule 1. By mapping the Page, the program could change the Thread's saved registers and its capabilities.
