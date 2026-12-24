# Status

**M0 to M5 are finished, and with them the plan for the kernel.** The kernel boots in QEMU and starts one test program with all free RAM. That program creates objects, builds address spaces and runs several Threads, which take turns. They pass messages, wait for signals, and handle the faults of others. It also drives two devices through ports, device memory and interrupts.

| Milestone | Adds |
|---|---|
| M0 | Code organisation, quality checks and documentation |
| M1 | Capabilities, and turning free RAM into kernel objects, tested without hardware |
| M2 | Booting into a first program |
| M3 | Threads and address spaces |
| M4 | Messages, signals and faults |
| M5 | Interrupts, I/O ports and device memory |

## Not done

- Nothing limits a device that writes to RAM by itself. Whoever controls one must be trusted like the kernel.
- A driver cannot learn the physical address of a Page, which such devices need.
- Some computers have devices on interrupts 0 to 15 that work in another way than the kernel assumes. Their drivers may never hear of them.
- If an interrupt is connected but every Thread that could wait for it is gone, the kernel sleeps for ever and reports nothing.
- A Thread cannot wait for a message and a signal at the same time, send without waiting, or stop waiting after some time.
- A handler learns about a fault, but cannot read the registers of the Thread.
- When no Thread can run and no interrupt is connected, the kernel stops the computer.
- Programs cannot use floating point: trying to is a fault.

## What the checks do not cover

- **The proofs are about small parts.** Kani proves where new objects go, that a copy gains no rights, and how a capability is stored. It also covers parts of planning RAM and of reading a program's file. That `retype`, `copy` and `revoke` use these parts correctly rests on tests.
- **One step about device memory is an argument, not a proof.** Kani proves that keeping a range takes exactly its pages away, and that each piece of the rest starts where the last one ended. A comment in `boot.rs` argues that therefore no device memory touches RAM. The proofs also allow at most three gaps before each range, while the kernel allows 128. Tests try the whole.
- **Trees and queues are tested up to a size:** every derivation tree of up to 6 slots, and every way to fill a queue with 3 Threads and take one out. Larger ones appear only in single examples and in random tests.
- **The random tests are small:** 28 KiB of RAM and at most 60 calls in a row, or 256 KiB and 80 calls with Threads and address spaces. Under Miri there is one sequence of up to 12 calls, without Threads. They try only what their authors thought of. A fuzzer that watches which code it reaches could find more.
- **Use of an object after its end** shows only in debug builds and under Miri, not in release builds.
- **`check_all` runs once in the kernel,** at boot. It cannot see whether the processor has forgotten old translations (rule 22). Tests in QEMU cover that. Only the tests of the core run it after every step.
- **The kernel's own fault handling has no automatic test:** overflowing a kernel stack, a fault while reporting one, and hardware errors. The first two worked when tried by hand at the end of M2.
- **Only a real processor faults in the kernel** if it returns to an invalid address. QEMU does not. The kernel replaces such an address, which `ktest` checks.
- **Some mistakes with devices would not show in QEMU:** it ignores whether a line is active high or low, and whether a Page is cached. Nor is there a test for two interrupts that come at nearly the same moment while the processor sleeps.
- **Only the debug build of the kernel is booted,** with 512 MiB of RAM, in QEMU without hardware virtualisation. `check_all` takes longer with more RAM: 0.6 s for 4 GiB outside QEMU, and much more inside.
- **GitHub runs only `cargo xtask check`,** and only after a merge into `main`. Miri, the proofs, the random sequences and QEMU run only when somebody starts `cargo xtask ci` locally.
- No check runs Verus. [Decision 28](decisions/index.md) describes a trial.

## Assumed

- The kernel runs in QEMU: the serial port needs no setup there, and the exit device is present.
- The processor says how fast its timer runs, or the old PC timer works. Otherwise the kernel does not start. Only the second way has been tried.
- Nothing protects against Meltdown, Spectre and similar flaws of processors.

## Known problems

- The old kernel in `legacy/` sometimes hangs while booting. Our checks build it but do not run it.

## Tried and failed

- Nothing yet.
