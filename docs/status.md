# Status

**M0 is finished. M1 is in progress:** its specification is written and reviewed, and the code is being written. The kernel prints one line in QEMU and stops.

| Milestone | Adds |
|---|---|
| M0 | Code organisation, quality checks and documentation |
| M1 | Capabilities, and turning free RAM into kernel objects, tested without hardware |
| M2 | Booting into a first program |
| M3 | Threads and address spaces |
| M4 | Messages, signals and faults |
| M5 | Interrupts, I/O ports and device memory |

## Not done

- Everything in M1 to M5. The specification names code that does not exist yet, such as `mem.rs` and `invariants.rs`.
- No check runs Verus yet, although the compiler version was chosen for it. M1 includes a trial.

## Assumed

- The CI workflow has never run, because the branch has not been pushed.
- The kernel runs in QEMU: the serial port needs no setup there, and the exit device is present.

## Known problems

- The old kernel in `legacy/` sometimes hangs while booting. Our checks build it but do not run it.

## Tried and failed

- Nothing yet.
