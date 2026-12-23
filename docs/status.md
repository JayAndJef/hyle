# Status

**M0 to M3 are finished.** The kernel boots in QEMU and starts one test program with all free RAM. That program creates objects, builds address spaces and runs several Threads, which take turns. A fault stops only the Thread that caused it. Next is M4.

| Milestone | Adds |
|---|---|
| M0 | Code organisation, quality checks and documentation |
| M1 | Capabilities, and turning free RAM into kernel objects, tested without hardware |
| M2 | Booting into a first program |
| M3 | Threads and address spaces |
| M4 | Messages, signals and faults |
| M5 | Interrupts, I/O ports and device memory |

## Not done

- Everything in M4 and M5. [The design page](design/capabilities.md#what-later-milestones-have-to-add) lists what they must add to the core before it is safe to run programs on it.
- Endpoints, Notifications and Replies can be created and destroyed, but do nothing. So Threads can share Pages, but cannot wait for each other.
- Nobody is told about a fault. The Thread stops, and debug builds print a line.
- When no Thread can run, the kernel stops the computer.
- Programs cannot use floating point: trying to is a fault.

## What the checks do not cover

- **The proofs are about small parts.** Kani proves where new objects go, that a copy gains no rights, how a capability is stored, and that every tree of four slots stays a tree. It also covers parts of planning RAM and of reading a program's file. That `retype`, `copy` and `revoke` use these parts correctly rests on tests.
- **The random tests are small:** 28 KiB of RAM and at most 60 calls in a row, or 256 KiB and 80 calls with Threads and address spaces. Under Miri there is one sequence of up to 12 calls, without Threads. They try only what their authors thought of. A fuzzer that watches which code it reaches could find more.
- **Use of an object after its end** shows only in debug builds and under Miri, not in release builds.
- **`check_all` runs once in the kernel,** at boot. It cannot see whether the processor has forgotten old translations (rule 22). Tests in QEMU cover that. Only the tests of the core run it after every step.
- **The kernel's own fault handling has no automatic test:** overflowing a kernel stack, a fault while reporting one, and hardware errors. The first two worked when tried by hand at the end of M2.
- **Only a real processor faults in the kernel** if it returns to an invalid address. QEMU does not, so the tests only look for the message of the check that prevents it.
- **Only the debug build of the kernel is booted,** with 512 MiB of RAM, in QEMU without hardware virtualisation. `check_all` takes longer with more RAM: 0.6 s for 4 GiB outside QEMU, and much more inside.
- No check runs Verus. [Decision 28](decisions/index.md) describes a trial.

## Assumed

- The CI workflow has never run, because the branch has not been pushed.
- The kernel runs in QEMU: the serial port needs no setup there, and the exit device is present.
- The processor says how fast its timer runs, or the old PC timer works. Otherwise the kernel does not start. Only the second way has been tried.
- The bootloader has turned off all device interrupts in the I/O APIC.
- Nothing protects against Meltdown, Spectre and similar flaws of processors.

## Known problems

- The old kernel in `legacy/` sometimes hangs while booting. Our checks build it but do not run it.

## Tried and failed

- Nothing yet.
