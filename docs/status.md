# Status

**M0 to M2 are finished.** The kernel boots in QEMU, sets up its own memory protection and starts one test program with all free RAM. That program creates, shares and takes back objects through system calls. Next is M3.

| Milestone | Adds |
|---|---|
| M0 | Code organisation, quality checks and documentation |
| M1 | Capabilities, and turning free RAM into kernel objects, tested without hardware |
| M2 | Booting into a first program |
| M3 | Threads and address spaces |
| M4 | Messages, signals and faults |
| M5 | Interrupts, I/O ports and device memory |

## Not done

- Everything in M3 to M5. [The design page](design/capabilities.md#what-later-milestones-have-to-add) lists what they must add to the core before it is safe to run programs on it.
- Threads, Endpoints, Notifications, Replies and PageTables can be created and destroyed, but do nothing.
- There is one program. Nothing can interrupt it, and a fault in it stops the computer.
- Programs cannot use floating point: trying to is a fault.

## What the checks do not cover

- **The proofs are about small parts.** Kani proves where new objects go, that a copy gains no rights, how a capability is stored, and that every tree of four slots stays a tree. It also covers parts of planning RAM and of reading a program's file. That `retype`, `copy` and `revoke` use these parts correctly rests on tests.
- **The random tests are small:** 28 KiB of RAM and at most 60 calls in a row. Under Miri there is one sequence of up to 12 calls.
- **Use of an object after its end** shows only in debug builds and under Miri, not in release builds.
- **`check_all` runs once in the kernel,** at boot. Only the tests of the core run it after every step.
- **The kernel's own fault handling has no automatic test:** overflowing a kernel stack, a fault while reporting one, and hardware errors. The first two worked when tried by hand at the end of M2.
- **Only the debug build of the kernel is booted,** with 512 MiB of RAM, in QEMU without hardware virtualisation. `check_all` takes longer with more RAM: 0.6 s for 4 GiB outside QEMU, and much more inside.
- **A finished PageTable is not marked as dead,** so its later use would go unnoticed.
- No check runs Verus. [Decision 28](decisions/index.md) describes a trial.

## Assumed

- The CI workflow has never run, because the branch has not been pushed.
- The kernel runs in QEMU: the serial port needs no setup there, and the exit device is present.

## Known problems

- The old kernel in `legacy/` sometimes hangs while booting. Our checks build it but do not run it.

## Tried and failed

- Nothing yet.
