# Status

**M0 to M8 are finished.** The kernel boots in QEMU and starts the root program, which runs other programs. Each of them has its own memory, gets RAM when it first uses it, and can crash without harm to the rest. Programs find servers by name and share memory with them. The first one, `init`, is a test of all this for now. So there is no shell yet, and nothing to use.

**M9 has begun:** the terminal, files in RAM and the first tools. The kernel and the root program have what these need: fast access to the memory of the screen, device memory for programs, and requests that list all programs. The pages for the new servers are written: [streams](spec/streams.md), [files](spec/files.md), [the terminal](spec/terminal.md), [the screen](spec/screen.md) and those behind them.

A second image boots the kernel with a program that tests the kernel alone.

| Milestone | Adds |
|---|---|
| M0 | Code organisation, quality checks and documentation |
| M1 | Capabilities, and turning free RAM into kernel objects, tested without hardware |
| M2 | Booting into a first program |
| M3 | Threads and address spaces |
| M4 | Messages, signals and faults |
| M5 | Interrupts, I/O ports and device memory |
| M6 | What servers need: waiting for a message and a signal at once, an archive with more programs, and more facts about the computer |
| M7 | Floating point and vectors in programs: x87, MMX, SSE and AVX, and AVX-512 in Threads of 4,096 bytes. Bases of `fs` and `gs` for each Thread |
| M8 | [The protocol for servers](spec/protocol.md), the library for programs, and the root program: [the memory server](spec/memory-server.md) and [the process server](spec/process-server.md). [The log server](spec/log-server.md) prints for all programs |

`user/runtime` is the library on which programs are built, with [one loop for all servers](design/runtime.md) and a stand-in for the kernel in tests. [Write your first server](guide/first-server.md) shows how to use it.

## Not done

- Nothing limits a device that writes to RAM by itself. Whoever controls one must be trusted like the kernel.
- No call returns the physical address of a Page, which such devices need. A server can work it out from the boot information.
- Some computers have devices on interrupts 0 to 15 that work in another way than the kernel assumes. Their drivers may never hear of them.
- If an interrupt is connected but every Thread that could wait for it is gone, the kernel sleeps for ever and reports nothing.
- A Thread cannot send without waiting, or stop waiting after some time.
- A handler learns about a fault, but cannot read the registers of the Thread. Nobody can set all registers of a Thread either.
- The kernel tells nobody when a Thread ends.
- If the root program crashes, nobody can go on for long: each program stops at its next request or its next new Page. One that only computes goes on. If `init` ends, all other programs end too.
- **Nothing limits processor time.** A program that always computes keeps all with a lower priority from running, and one that always prints holds up those with [the same priority](spec/log-server.md#write).
- A program has one Thread, and cannot learn its own number.
- The root program keeps 7 to 11 % of the RAM that it gets from the kernel. Most of it is for slots, of which each 4 KiB need two.
- When no Thread can run and no interrupt is connected, the kernel stops the computer.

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
- **Some of M7 is tested only on a computer with AVX-512,** in one boot with hardware virtualisation: AVX-512 itself, fault 19, most cases of fault 16, and bad bases of `fs` and `gs`. QEMU cannot imitate them. Without such a processor, the last line of the gate says that AVX-512 was not tested.
- **Some old processors are not tried:** those that do not save the record of the last x87 instruction, and those without instructions for the bases of `fs` and `gs`.
- **All other boots use QEMU without hardware virtualisation,** and those have 512 MiB of RAM. The one with it has 2 GiB. A release build runs only the test program, and not the programs that do something forbidden. `check_all` takes longer with more RAM: 0.6 s for 4 GiB outside QEMU, and much more inside.
- **No kernel without the feature `testing` is booted,** because it cannot report a result. The quick checks only compile it.
- **The largest archive tried has 18 KB.** Archives that the kernel must refuse are not tried, and neither is a computer without a screen.
- **The random tests of the root program use a kernel on paper,** `Fake`. It refuses what the real kernel would refuse, as far as its authors thought of it. The code that makes the real system calls is tested only by `init` in QEMU.
- **The whole system is booted with 160 MiB of RAM.** Its start has been tried by hand with 32 MiB to 2.9 GiB, and never with 4,096 programs at once.
- **GitHub runs only `cargo xtask check`,** and only after a merge into `main`. Miri, the proofs, the random sequences and QEMU run only when somebody starts `cargo xtask ci` locally.
- **The random test of the runtime uses a stand-in for the kernel,** with 3 Replies, 4 programs and up to 40 steps. It knows no priorities and no rights. In QEMU, a server on the runtime runs in one fixed sequence. A Thread that ends in the middle of its request appears there once.
- **Miri does not run the tests of the runtime.** Its unsafe code is assembly, which Miri cannot run.
- **Fast access to the memory of the screen is tested only for the right bits** in the PageTables, and that what was written can be read back. QEMU ignores caching, so whether it is fast shows only on a real computer.
- **The speed of the clock is not exact:** the kernel measures it at boot, against another timer.
- No check runs Verus. [Decision 28](decisions/index.md) describes a trial.

## Assumed

- The serial port needs no setup, as in QEMU. Kernels with the feature `testing` also assume QEMU's exit device.
- The processor says how fast its timer runs, or the old PC timer works. Otherwise the kernel does not start. Only the second way has been tried.
- Nothing protects against Meltdown, Spectre and similar flaws of processors.

## Known problems

- **One request can hold up all other programs for longer than the protocol wants.** Programs that work together can copy a capability for one Page or Endpoint into all their slots. A single request, or a step after the end of a program, then makes the kernel remove all copies, and only the root program runs meanwhile. Each copy takes about 1 µs on a laptop: 30 ms for 32,000 of them, as measured. With 4,096 programs, about a million copies are possible, which would take about a second. That needs 1.25 GiB of RAM for one family.
- The old kernel in `legacy/` sometimes hangs while booting. Our checks build it but do not run it.

## Tried and failed

- Nothing yet.
