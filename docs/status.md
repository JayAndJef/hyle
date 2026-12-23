# Status

**M0 and M1 are finished, and M2 has begun.** The core can turn RAM into objects, share them and take them back, but only in tests: the kernel does not use it yet. It prints one line in QEMU and stops.

| Milestone | Adds |
|---|---|
| M0 | Code organisation, quality checks and documentation |
| M1 | Capabilities, and turning free RAM into kernel objects, tested without hardware |
| M2 | Booting into a first program |
| M3 | Threads and address spaces |
| M4 | Messages, signals and faults |
| M5 | Interrupts, I/O ports and device memory |

## Not done

- Everything in M2 to M5. [The design page](design/capabilities.md#what-later-milestones-have-to-add) lists what they must add to the core before it is safe to run programs on it.
- Threads, Endpoints, Notifications, Replies and PageTables can be created and destroyed, but do nothing.

## What the checks do not cover

- **The proofs are about small parts.** Kani proves where new objects go, that a copy gains no rights, how a capability is stored, and that every tree of four slots stays a tree. That `retype`, `copy` and `revoke` use these parts correctly rests on tests.
- **The random tests are small:** 28 KiB of RAM and at most 60 calls in a row. Under Miri there is one sequence of up to 12 calls.
- **Use of an object after its end** shows only in debug builds and under Miri, not in release builds.
- No check runs Verus. [Decision 28](decisions/index.md) describes a trial.

## Assumed

- The CI workflow has never run, because the branch has not been pushed.
- The kernel runs in QEMU: the serial port needs no setup there, and the exit device is present.

## Known problems

- The old kernel in `legacy/` sometimes hangs while booting. Our checks build it but do not run it.

## Tried and failed

- Nothing yet.
