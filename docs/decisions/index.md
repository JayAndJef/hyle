# Decisions

Each entry says what was decided, why, and what it costs. A change to a decision is a commit of its own, and the milestone report mentions it. "Owner" means the person who runs the project; "proposed" decisions were suggested by an agent and approved by the owner. The [glossary](../spec/glossary.md) explains the terms.

## 1. The kernel never allocates memory after boot

Programs supply the RAM for every kernel object, as in seL4. The kernel cannot run out of memory, and one program cannot use up another's share. The cost is that starting a program takes several steps. *Owner.*

## 2. The code is written with formal verification in mind

Adding proofs to finished code usually means rewriting it. Two tools check proofs about Rust code here. **Kani** tries every input up to a chosen size. **Verus** proves a statement for all inputs, but needs more help and supports only part of Rust. The core therefore avoids Rust features that proof tools handle badly. No proof of the whole kernel is promised. *Owner.*

## 3. New code follows strict lint and documentation rules

`legacy/` is exempt, because it is being replaced. *Owner.*

## 4. The USB code is deleted

Nothing called it. It stays in git under the tag `legacy-monolith`. *Owner.*

## 5. The new kernel is written beside the old one

Almost nothing in the old kernel can be swapped for a new part one piece at a time, because every part assumes a shared kernel heap. *Proposed.*

## 6. The old kernel gets only build fixes

Known bugs in `legacy/` stay. Effort goes into the replacement. *Proposed.*

## 7. One kernel stack, one CPU, and no interrupts inside the kernel

Nothing else runs while the kernel is working, so it needs no locks and cannot deadlock on one. The cost is that long operations delay interrupts. They therefore work in short steps and let interrupts in between two steps. *Proposed.*

## 8. The kernel never follows a pointer from a program

A message is a label, four 64-bit words in registers, and at most one capability. Larger data goes through pages that two programs share. This removes a whole class of bugs. If four words prove too few, each thread can get a buffer page, as in seL4. *Proposed.*

## 9. Capability tables are flat

A table is an array of 64-byte slots, with a fixed size chosen when it is created. Slot 0 is the table's header, so index 0 is never valid. This is simpler than seL4's nested tables. The cost is that a table cannot grow, and a memory server keeps one capability for each 4 KiB page it hands out, so that it can take the page back. Its slots use about 1.6% of that RAM. *Proposed.*

## 10. Deleting a capability leaves its copies working

A copy of a capability works on its own. The object is destroyed when its last capability is deleted. `revoke` deletes every copy made from a capability, and every copy of those. This follows seL4, so a server that dies does not take down everything it handed out. The cost is that the kernel must detect the last capability correctly. *Proposed.*

## 11. Large objects are destroyed step by step

Destroying a CapTable means deleting every capability in it, which can destroy further tables. The kernel puts such an object on a list and empties it one slot at a time. This handles tables that contain each other without recursion, which could overflow the kernel stack. Whoever owns the RAM can finish the job by revoking it, and the kernel does the rest in the background. A review showed that one shared queue, which every caller had to finish, would let one program block the others. *Proposed.*

## 12. Replies go through Reply objects

When a server receives a request, the kernel records the waiting caller in a Reply object that the server supplies. The server can then answer later, or answer several callers in any order. *Proposed.*

## 13. Scheduling uses 64 fixed priorities

The highest priority runs first, and threads of equal priority take turns. No thread has a limit on its CPU time, and messages have no timeout at first, so a server that hangs can block its callers. Servers must have a higher priority than their clients. *Proposed.*

## 14. New crates use stable Rust

The workspace uses Rust 1.100.1, the version Verus is built for. Two checks use other compilers, so they test the same source but not the same compiled program: Miri, which finds undefined behaviour, needs a nightly one, and Kani brings its own beta. The old kernel keeps its own nightly. *Proposed.*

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

## 22. RAM is cleared when an Untyped is reset, not during each retype

The plan was to clear each new object during retype. Clearing a 16 MiB table that way would keep interrupts off for milliseconds. A reset can work in small steps and continue later, so retype itself stays short. seL4 also clears during the reset. *Changed during M1.*

## 23. Long operations take a budget of steps

`kcore` does not ask whether an interrupt is waiting. It stops when its budget is used up and can be called again. A test can therefore stop an operation at every possible point. *Added in M1.*

## 24. A copy is always a child of what it was copied from

seL4 allows one level of copies, plus one for badges: a copy of a copy is a sibling. Here copies can be nested to any depth, so whoever hands out a copy can also take it back. *Differs from seL4; added in M1.*

## 25. An Untyped cannot be copied

Exactly one capability names each Untyped, so there is one `used` mark and no question of who may retype. To lend free RAM and be able to take it back, retype it into a smaller or equal Untyped and give that away. *Differs from seL4, which allows a copy while the Untyped has no children; added in M1.*

## 26. Smaller differences from seL4

- The size of a CapTable is given in bytes, as for an Untyped. seL4 counts slots.
- A size given for a type with a fixed size is an error. seL4 ignores it.
- The third right, Extra, also decides whether a Page can be executable. seL4 has no such right for Pages.
- There is no separate right for sending only a reply capability, because replies use Reply objects.
- There are no calls that move and change a capability at once, or swap two.
- Deleting a CapTable does not wait until it is empty.

*Added in M1.*

## 27. `proptest` for the tests of the core

The tests in `crates/kcore/tests` use the crate `proptest` to make random sequences of calls and to shorten one that fails. Writing that ourselves would be more code to trust. It is a dependency of the tests only, and never part of the kernel.

*Added in M1.*

## 28. The coding style suits Verus

As a trial, Verus proved that new objects lie in free RAM, start at a multiple of their size, and never overlap, for every size and count. It took about a second and rejected a false claim. The functions needed no change beyond writing two `?` as `match`.

**This does not protect the code.** The proof was about a copy of `untyped.rs`, made with Verus 0.2026.12.20, and no check runs it. Kani checks the same claims on the real functions in every full check. Moving Verus into the repository is worth it when a proof is needed that Kani cannot do, such as one about trees of any size.

*Added in M1.*

## 29. A slot name is one 64-bit number

The upper 32 bits name a table and the lower 32 bits a slot in it. All calls then fit into five registers. The cost is a limit of 2^32 slots that can be named in one table, which would need a table of 256 GiB.

*Added in M2.*

## 30. The kernel returns to programs with `iretq`

`sysretq` is faster, but faults in kernel mode on the program's stack if the return address is invalid. Several operating systems had security holes because of this. `iretq` has no such case. It can change once there are measurements.

*Added in M2.*

## 31. The first program's own objects come from no Untyped

Its CapTable, Thread, page tables and Pages are children of the root and lie outside every Untyped. So their RAM can never be turned into something else while the program still uses it. The cost is that this RAM, a few MiB plus 1/64 of all RAM for the CapTable, can never be reused.

*Added in M2.*
