# Invariants

These rules hold before and after every kernel operation, including an operation that stopped halfway to let an interrupt in. `check_all` in `kcore` tests them. **Not checked:** rule 2, which is about a change and not a state, whether a caller is at the Endpoint through which its message came (rule 17), because nothing else records that one, and the rules under "Rules that `check_all` cannot see". Of rule 26 it checks a part.

## Memory

1. **Objects do not overlap.** Two objects that are live or dying share no byte, unless one is an Untyped that the other was made from, directly or through further Untypeds.
2. **RAM in use is never reset.** `used` of an Untyped goes down only when the Untyped has no children.
3. **Free RAM is clear.** In an Untyped of ordinary RAM, every byte from `start + used` to its end is zero.
4. **A child lies inside its parent.** If a capability's parent is an Untyped, the object lies between that Untyped's `start` and `start + used`.
5. **Kernel objects are never mapped.** No program and no connected device can read or write RAM that holds an object, other than a Page and the Untypeds around it. This follows from rules 1, 6, 13, 19, 21 and 30.
6. **Mappings match capabilities.** Each entry in a PageTable or DeviceSpace, and each one for programs in an AddressSpace, is empty, was made at boot, or belongs to exactly one capability. That capability records the entry, and the back link of the entry names the capability's slot. The entry points to the capability's object, allows no more than its rights, and its caching fits the Page: RAM is cached, and device memory is either not cached or marked for Combine. The other way round, every capability that records a mapping names such an entry, in a live PageTable, AddressSpace or DeviceSpace or in a table made at boot, and the back link of that entry names the capability's slot. An entry is empty exactly if its back link is 0, and then the entry itself is 0 too, apart from the bits that the processor sets.
7. **Device memory stays device memory.** A child has the same `device` value as its parent, if both kinds have one. Only Untypeds and Pages lie in device memory.

## Capabilities

8. **Links agree.** The links between slots form one tree below the root. If a slot names another as its neighbour, parent or child, that slot names it back.
9. **The tree is complete.** Besides the root, the tree holds exactly the non-empty slots of live and dying containers and the headers of [dying objects](objects.md#who-empties-a-dying-object), each once.
10. **Copies stay together.** A child of a capability that is neither an Untyped nor the root names the same object as its parent. A PageTable has no children, because it cannot be copied. For Interrupts, Ports, Shares and Devices, which name no object: a child is of the same kind, and its range lies within that of its parent.
11. **Children are in address order.** This is about capabilities that name an object. Interrupts, Ports, Shares and Devices are never below an Untyped, and below the root only as its last children. Two neighbouring children of one parent either name the same object, which two Untypeds or two PageTables never do, or the first one's object ends at or before the start of the second one's.
12. **A copy never gains power.** A child that names the same object as its parent has no right that the parent lacks. If the parent has a badge, the child has the same badge.
13. **Capabilities name real objects.** Each capability's kind, address and size match an object that was made by retype or at boot, and that is not dying or finished. A range of Interrupts lies within 0 to 176, one of Ports within 0 to 65,535, one of Shares within 0 to 63, one of Devices within 0 to 65,535, and none is empty.
14. **Dying objects are listed.** The kernel's list of dying objects holds exactly the containers, and the Endpoints and Notifications that had a Thread in their queue or list of callers when their last capability was deleted, that no capability names and that are not finished, each once.
15. **An empty slot is all zero.** So is the header of a live container, and every live Endpoint, Notification and Reply apart from the fields that rules 17, 18 and 29 describe.

## Threads and messages

16. **A thread is in the queue its state says,** or in none. A Ready Thread is in the queue of its priority, exactly once. No other Thread, and no dying one, is in the queue of a priority. The links of a queue agree in both directions, its ends are the ones the kernel remembers, and the kernel's mark for "not empty" is right. A Thread in no queue and in no list of callers has no links. The current Thread is Running, and no other one is. A dying Thread is Stopped. Every priority is at most 63. The rest of a turn is at most a whole turn, and for a Ready Thread at least 1.
17. **A waiting Thread is where its state says.** A Thread that waits to send or receive is in the queue of one Endpoint, and one that waits in `wait` in that of one Notification, exactly once. One that waits for an answer is in the **list of callers** of one Endpoint, exactly once: the one through which its message came. The Thread names that object, which is live or dying. No other Thread names one, or is in such a queue or list. The queue of an Endpoint holds only senders or only receivers, its list of callers only Threads that wait for an answer, and the queue of a Notification only Threads that wait in `wait`. In a dying Endpoint, the callers are at the end of the queue instead, behind all others. The links of a queue or list agree in both directions. While a Thread waits at a live Notification, or [uses it](messages.md#waiting-for-a-message-or-a-signal) in `recv`, none of its bits is set.
18. **A Reply and its Thread name each other.** A Reply names at most one Thread, and that Thread names the Reply. It waits for this Reply's answer, or it waits to receive and has passed this Reply. The other way round, a Thread that names a Reply is named by it, and that Reply is live. Every Thread that waits for an answer names one. **The same goes for a Notification and its receiver:** a Notification that a receiver uses names that Thread, has no queue and is live. The Thread names the Notification, and waits to receive. The other way round, a Thread that names a Notification in this way is named by it.

## Address spaces

19. **Tables have one level.** An entry of an AddressSpace or DeviceSpace leads to a PageTable. Going down from there, PageTables of levels 3 and 2 lead only to PageTables, and those of level 1 only to Pages. A PageTable that is not mapped can still hold entries, if the table above it was unmapped or finished. It then holds only Pages or only PageTables, and it cannot be mapped again before it is empty. All entries below an AddressSpace have the form that the processor reads, and all below a DeviceSpace the one that the IOMMU reads. So do those of a PageTable that is not mapped: all have one form. An entry for the IOMMU also names the level that it leads to, if its form has a place for that. It is always the right one.
20. **The kernel's half is the same everywhere.** The entries for the kernel in each AddressSpace are equal to those that boot made, and their back links are 0.
21. **Boot's RAM is apart.** The Pages and PageTables that boot made without a capability, the RAM for the queues of Threads with a share, and the tables, commands and reports of the IOMMUs overlap no object that a capability names, and no Untyped.

The processor sets some bits of an entry by itself, to record that it was used. Rules 6 and 20 ignore those bits.

## Rules that `check_all` cannot see

22. **Old translations are announced.** If the processor may remember an entry that was cleared, the kernel's flag for that is set, and it is set until the processor has forgotten them. The same goes for the IOMMUs, with a flag of its own. That one is also set for an entry that was empty before, because an IOMMU can remember that too, and for a connection that has ended or changed. While one of the flags is set, no RAM is reset and no program runs.
23. **Every Thread can be returned to.** The saved registers of a Thread have the segments of a program and only flags that a program can set, besides the one that lets interrupts in. Its `mxcsr` and its bases of `fs` and `gs` are values that the processor accepts.
31. **The IOMMUs know what the kernel knows.** Whenever a program runs, they let a device through only to its DeviceSpace if it is in the list, and to the areas that the firmware asks for if nobody has connected or disconnected it yet. They let only those interrupts through that belong to the device. Every access of a connected device goes through the processor's caches.

32. **An untrusted program finds and leaves no targets of jumps.** Before a marked Thread runs, the processor has forgotten where the returns and indirect jumps of other Threads lead. Before the kernel makes such a jump, or another Thread runs, it has forgotten those that a Thread has taught it while it was marked. At each return to a marked Thread, the buffers are clear, if that matters on this processor.

## Devices

24. **Device memory is apart from RAM.** No device Untyped and no Page made from one overlaps RAM that the kernel can reach.
25. **Connections are signals.** Each slot of the kernel's table for interrupts is empty or holds a capability for a Notification with the Write right. Slot 1 holds the one for the table itself, and no other capability names that table.
30. **Devices reach only what they were given.** Each entry in the kernel's list of connected devices names a place, no place comes twice, and its slot holds a capability for a live DeviceSpace. If the slot was emptied, the entry is removed before a program runs, and its numbers belong to nobody. Slot 1 of the list holds the capability for its table, and no other one names that table. Each number for messages belongs to no device or to one in the list. Without an IOMMU, the list is empty and no number belongs to a device. Everything mapped in a DeviceSpace is RAM, at an address that is not refused, and never executable.

## Processor time

27. **A share keeps its limits.** Its amount is at most 1,000 thousandths. What it has left is at most its amount of a period. A share is marked exactly if it has something left. After the kernel has looked at the time, the current period has begun and has not ended.
28. **The queues agree with the shares.** The queue of a priority consists of one ring for each group of Threads: two for each share, one for its own Threads and one for those that work on requests that it pays for, and one for Threads that no share stands for. A Ready Thread is in the ring of its priority and its group. There is one exception: while a `set_share` is unfinished, Threads that have lost this share can still be in its rings, and the share has the amount 0. The same goes for servers whose client's share is used up, until the kernel has moved them. The numbers that give each Thread its place in the queue rise from the first to the last in each ring, and lie between the kernel's two counters. The mark for "not empty" is right for every ring. Whenever a program runs, no Ready Thread is [better](processor-time.md#who-runs) than the current one.
29. **Requests agree with callers.** A Thread that works on a request names the Reply of that request, and this Reply names the Thread. A caller is connected to that Reply, and the Reply is live. No other Thread and no other Reply names one in this way, and a Reply without a caller names no Thread. Only a Thread that works on a request can name a client's share. It also names its place in the chain of that client, from 1 to 8. If the place is above 1, the caller is a server with the same client and a place that is one less. A Stopped or dying Thread, and one that waits to receive, works on no request. A Thread names a share only by its number and by how often that one had been set. If that is no longer right, no share stands for the Thread.

## Untrusted programs

33. **A mark means protection.** No Thread is marked if the kernel cannot protect others from it.

## Vector registers

26. **The processor's vector registers belong to one Thread, or to none.** If the kernel remembers a Thread as their owner, that Thread is live, and the kernel knows its right size. A dying or finished Thread is never the owner. So values are never stored into RAM that has become something else, and a new Thread never gets those of a dead one. While a Thread is the owner, the values in the processor count, and those in its RAM may be old. `check_all` sees that the owner is a live Thread of the right size. It cannot see the processor. There, one more thing must hold: whenever a program runs, its Thread is the owner.

## What follows from them

- **Finding the last capability takes three comparisons.** Compare a capability with its previous neighbour, its next neighbour and its first child. If none names the same object, it is the last one. Interrupts, Ports, Shares and Devices name no object, and never lie between two that do. A copy further away would break rule 10 or 11. If the parent names the object, so do all siblings, and an only child has its parent as its neighbour.
- **An Untyped without children contains nothing.** Every live object has a capability in the tree (rule 9), and every dying container has its header there. By rules 4 and 11 they are below the Untyped they were made from. So it is safe to reset.
- **No old mapping survives.** A Page is finished only with its last capability, and deleting a capability removes its mapping (rule 6). So when RAM is reused, no entry points to it.
- **No old reference to a table survives.** When a table is finished, its back links lead to every capability that names one of its entries. Entries made at boot have no capability and are skipped. Those capabilities then forget the entry.
- **Revoke is complete.** By rule 8 every descendant can be reached from the capability, so removing children until none is left removes them all.

## Example of a broken rule

Suppose `retype` forgot to move `used`, and a program retyped the same Untyped twice, first into a Thread and then into a Page. Both objects would be at 0x4a2000, breaking rule 1. By mapping the Page, the program could change the Thread's saved registers and its capabilities.
