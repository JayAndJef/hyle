# Decisions

Each entry says what was decided, why, and what it costs. A change to a decision is a commit of its own, and the milestone report mentions it. "Owner" means the person who runs the project; "proposed" decisions were suggested by an agent and approved by the owner.

## 1. The kernel never allocates memory after boot

Programs supply the RAM for every kernel object, as in seL4. The kernel cannot run out of memory, and one program cannot use up another's share. The cost is that starting a program takes several steps. *Owner.*

## 2. The code is written with formal verification in mind

Adding proofs to finished code usually means rewriting it. The core therefore avoids Rust features that proof tools handle badly. No proof of the whole kernel is promised. *Owner.*

## 3. New code follows strict lint and documentation rules

`legacy/` is exempt, because it is being replaced. *Owner.*

## 4. The USB code is deleted

Nothing called it. It stays in git under the tag `legacy-monolith`. *Owner.*

## 5. The new kernel is written beside the old one

Almost nothing in the old kernel can be swapped for a new part one piece at a time, because every part assumes a shared kernel heap. *Proposed.*

## 6. The old kernel gets only build fixes

Known bugs in `legacy/` stay. Effort goes into the replacement. *Proposed.*

## 7. One kernel stack, one CPU, and no interrupts inside the kernel

No system call can be interrupted halfway, so the kernel needs no locks and cannot deadlock on one. The cost is that long operations delay interrupts, so they work in bounded steps. *Proposed.*

## 8. The kernel never follows a pointer from a program

A message is a label, four 64-bit words in registers, and at most one capability. Larger data goes through pages that two programs share. This removes a whole class of bugs. If four words prove too few, each thread can get a buffer page, as in seL4. *Proposed.*

## 9. Capability tables are flat

A table is an array of 64-byte slots, with a fixed size chosen when it is created. Slot 0 is the table's header, so index 0 is never valid. This is simpler than seL4's nested tables. The cost is that a table cannot grow, and a memory server needs one slot for each 4 KiB page it hands out: about 1.6% of that RAM. *Proposed.*

## 10. Deleting a capability leaves its copies working

An object is destroyed with its last capability. `revoke` removes everything derived from a capability. This follows seL4, so a server that dies does not take down everything it handed out. The cost is that the kernel must detect the last capability correctly. *Proposed.*

## 11. Destruction uses a worklist

The kernel clears the slot, queues the object, and empties it step by step. This handles tables that contain each other without recursion, which could overflow the kernel stack. *Proposed.*

## 12. Replies go through Reply objects

A server passes a Reply object when it receives a message. It can then answer later, or in a different order. *Proposed.*

## 13. Scheduling uses 64 fixed priorities

The highest priority runs first, and threads of equal priority take turns. There are no time budgets and no message timeouts at first, so a server that hangs can block its callers. Servers must have a higher priority than their clients. *Proposed.*

## 14. New crates use stable Rust

Proof tools each need a specific compiler. The workspace uses 1.100.1, the version Verus pins. Only Miri, which finds undefined behaviour, uses a nightly compiler. *Proposed.*

## 15. CPU-specific code lives only in `kernel/src/arch`

`kcore` and `abi` must also compile for ARM, which keeps a port possible. *Proposed.*

## 16. seL4's manual is a reference; its kernel source is not copied

seL4's kernel code is licensed under GPLv2, and locOS under GPLv3 or later. The two cannot be mixed. *Proposed; licence confirmed on 2026-12-23.*

## 17. Memory allocators belong in the future memory server

The kernel needs only a small allocator during boot. *Follows from decision 1.*

## 18. The kernel has no processes, files or shared regions

Servers build those from kernel objects. A server tells its callers apart by badge: a number the kernel attaches to every message sent through a given capability. *Follows from decision 1.*

## 19. The documentation is a local website

`cargo xtask docs` builds it. It is not published. *Owner.*

## 20. Agents are used mainly to check each other

At most three run at once. The core is small and tightly connected, so more would get in each other's way. *Owner.*

## 21. All documentation follows one writing guide

See the [writing guide](../style.md). *Owner.*
