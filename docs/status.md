# Status

**M0 to M16 are finished.** Hyle starts into a shell on its own screen. It has four terminals, a keyboard, files on a disk, an editor and [28 other tools](spec/tools.md). `cargo xtask run` opens it in a window. So far, it has only run in QEMU. [Start Hyle on a real computer](guide/real-computer.md) says how to try it elsewhere.

**Try this:** `help`, `ls -l /bin`, `edit a`, `cat a | wc`, `ps | grep shell`. Alt+2 shows the second terminal. Start `spin` there, and stop it with Ctrl+C. Then `reboot`, and `cat a` again. `log` shows what the kernel and the servers have written, and `shutdown` switches the computer off.

**If Hyle has to stop, the screen says why.** The kernel [draws the reason](spec/kernel-text.md) and its last lines there, also if the root program or `init` has ended.

**Files in `/home` stay on the disk,** also after a power cut. `cargo xtask run` keeps them in `disk.img` in the main folder. Each worktree of git has a disk of its own, and `git worktree remove` deletes it without a question. With `--nvme`, the disk is of the kind NVMe instead, as in most computers of today, with [a partition for Hyle](spec/partitions.md) between others. With `edit /home/settings.conf`, you can change [the font, the colours and more](spec/settings.md#settings-of-the-user).

**USB keyboards and sticks work,** also behind a hub, and while Hyle runs. The files of [a stick](how/usb-stick.md) with the file system FAT are in `/usb`. Try it with `cargo xtask run --usb --stick FILE`. **Hyle can also start from a stick and keep `/home` on it:** [`cargo xtask stick`](guide/real-computer.md#hyle-on-a-usb-stick) makes the image.

**The network works** with the card of a virtual computer: `net` shows the own address, and `ping`, `host` and `fetch` use it. [A page from the network](how/network.md) explains who takes part. Try it with `cargo xtask run --network`, which reaches the internet. Only programs with [a permission](spec/shell.md#programs-that-may-use-the-network) get a connection. There is no encryption yet, and no driver for the card of a real computer.

**Unix programs work, if they are compiled for Hyle.** `bash`, `make`, `vim`, `nano`, `less`, the C compiler `tcc`, and more than 100 small commands are there. `cargo xtask unix` gets the sources from the internet and builds them. Then try `cargo xtask run --unix`, and there `bash` or `vim a`. [Unix programs](spec/unix.md) says what they can rely on, and [a page about the inside](design/unix.md) how it works. The usual image does not contain them. [In the browser](try-it.md), a button of its own starts Hyle with them. Programs that you compile there do not start, because Hyle [cannot protect the others](how/protection.md) from them on a processor that is imitated.

A second image boots the kernel with a program that tests the kernel alone.

**No program can hold up the computer.** The kernel divides the processor's time into [shares](design/processor-time.md). `init` gives one to [each server and each shell](spec/init.md#what-it-starts), and all that a shell starts uses that of the shell. So `spin` in one terminal, or a server that hangs, leaves time for the others. `ps` shows who has how much, and who has used it.

**An IOMMU limits what devices reach,** if the computer has one of AMD or Intel that the kernel [can use](spec/device-spaces.md). The disk then reaches only the RAM that its driver has asked for. `cargo xtask run` imitates one of AMD, `--iommu intel` one of Intel, and `--iommu none` none.

**Programs that do not come from `/bin` are [untrusted](spec/untrusted-programs.md).** The processor forgets its guesses around them, so they cannot use it to spy on others. `ps` shows a `!` behind their state. Try `cp /bin/spin a`, then `./a` in terminal 2 and `ps` in terminal 1. If the processor cannot protect others, the shell refuses such programs.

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
| M9 | [Four terminals](design/terminal.md) on the screen, with a keyboard. [Files](spec/files.md) in RAM, [a shell](spec/shell.md) that is a strict part of bash, and tools. [`init`](spec/init.md) starts all of it, and starts again what crashes |
| M10 | Files on [a disk](design/disk.md), which survive [a power cut](design/disk-files.md). The servers for [PCI Express](spec/pci.md) and [pipes](design/pipes.md), pipelines in the shell, [an editor](spec/tools.md#edit), more tools, and [settings](spec/settings.md) in text files |
| M11 | Hardening: guaranteed [shares of the processor's time](spec/processor-time.md), [a timer for one program](spec/devices.md#the-timer) that is exact to 2 ms, protection from [untrusted programs](spec/untrusted-programs.md), and [limits for devices](spec/device-spaces.md) by the IOMMUs of AMD and Intel |
| M12 | Ready for a real computer: [text of the kernel on the screen](spec/kernel-text.md), old lines of [the log](spec/log-server.md) with `log`, [switching off](spec/power.md) with `shutdown`, and [a folder for the EFI partition](guide/real-computer.md) |
| M13 | Drivers: [NVMe disks](design/nvme.md) with [partitions](spec/partitions.md), [USB](design/usb.md) with keyboards, hubs and [sticks](design/stick.md), also with [`/home`](design/stick-disk.md) on one. Disks take several requests at once |
| M14 | [The network](design/net.md): a driver for virtual cards, TCP/IP, names, [random numbers](spec/random.md), permissions for each program, and the tools `net`, `ping`, `host` and `fetch` |
| M15 | A look at [what a user waits for](#how-long-you-wait), and [larger requests for files](decisions/index.md#112-a-change-to-a-file-is-stored-when-its-answer-comes-and-requests-are-larger) |
| M16 | [Unix programs](spec/unix.md): the C library `musl` with [a layer for Hyle](design/unix.md), [copies of programs](spec/copies.md) and signals, `/usr` and `/tmp`, links, and a terminal that knows what `vim` needs |

## How long you wait

`cargo xtask measure --waiting` measures these times in a virtual computer, here on a laptop. For a line of the shell, the time goes from the key Enter to the next prompt on the screen, and is the middle one of five. The key was pressed 20 times, and the computer switched on once. The old and the new system ran in turns, three and five times, and the table shows the middle of these runs.

| What | Before M15 | Now |
|---|---|---|
| From power on to the prompt | 0.8 s | 0.8 s |
| From a key to its character | 7 ms | 7 ms |
| `echo` alone | 8 ms | 7 ms |
| `ls`, 10 times | 26 ms | 27 ms |
| `cat` prints 1 MiB | 27 ms | 30 ms |
| **`cp` of 10 MiB** | **923 ms** | **313 ms** |
| `cat` of 10 MiB to `wc` | 41 ms | 36 ms |
| `cp` of 10 files with 64 bytes | 114 ms | 125 ms |
| **`fetch` of 4 MiB into a file** | **572 ms** | **427 ms** |
| `fetch` of 25 bytes | 18 ms | 19 ms |

**What still feels slow is many small files,** with about 12 ms for each. About half of that is waiting, because [each change is stored at once](design/disk-files.md#what-it-costs). A real disk can take longer to store something, and nobody has measured that.

**Scripts are slow:** `bash` needs 10 to 18 ms to start a program, and about 6 ms for a subshell. Linux needs about 1 ms for each on the same computer. [Where the time goes](design/unix.md#what-it-costs) says why.

**How long a call takes,** as `cargo xtask measure` shows it in a virtual computer with Zen 4:

| | Before M11 | Now | An untrusted program |
|---|---|---|---|
| Call and answer between two programs | 60,250 cycles | 12,519 cycles, or 2.7 µs | 25,280 cycles, or 5.3 µs |
| A call that returns at once | 7,375 cycles | 2,523 cycles | 6,666 cycles |

Most of the time before went into trips to the host, for the timer and for AVX-512. seL4 needs [about 1,450 cycles](https://sel4.systems/performance.html) for call and answer on a real processor of Intel, because it has a short way for the most common messages. Hyle has none yet.

`user/runtime` is the library on which programs are built, with [one loop for all servers](design/runtime.md) and a stand-in for the kernel in tests. [Write your first server](guide/first-server.md) shows how to use it.

## Not done

- Without an IOMMU that the kernel can use, nothing limits a device that writes to RAM by itself. Whoever controls one must then be trusted like the kernel. Today that is `disk`, `virtio-net` and each driver for USB, and `init` says so in the log. The kernel writes why it uses no IOMMU, and `log` shows it.
- With an IOMMU too, [a device can lie about its place](spec/device-spaces.md#what-a-device-can-reach).
- **NVMe disks work only in QEMU so far.** The driver follows the public specification, but nobody has tried it with a real one. SATA disks do not work.
- Hyle cannot format a disk, or repair a damaged file system. `cargo xtask run --new-disk` makes a new one.
- If a virtio disk of the same size takes the place of another one while Hyle runs, nobody notices. NVMe disks have a number.
- Some computers have devices on interrupts 0 to 15 that work in another way than the kernel assumes. Their drivers may never hear of them.
- If an interrupt is connected but every Thread that could wait for it is gone, the kernel sleeps for ever and reports nothing.
- A Thread cannot send without waiting, or stop waiting after some time.
- A handler learns about a fault, but cannot read the registers of the Thread. Nobody can set all registers of a Thread either.
- The kernel tells nobody when a Thread ends.
- If the root program crashes, nobody can go on for long: each program stops at its next request or its next new Page. One that only computes goes on. If `init` ends, all other programs end too.
- **Only `init` can give away [processor time](spec/process-server.md#processor-time).** A shell cannot divide its own among its tools. So a line that computes slows down the other programs of the same terminal.
- What `init` can give away is all given. A new server needs a part of what another one has.
- If the share of a program is used up, the servers that it asks [pay with their own](spec/processor-time.md). So a program that prints without end also uses up the share of its terminal, but no other one.
- A program has one Thread. Only Unix programs can learn their own number.
- **What a Unix program has started ends with it.** So there is no `nohup`, and a script must `wait` for what it starts with `&`. That also goes for each side of a pipe: `for f in *; do cat "$f" & done | wc -l` loses text in Hyle without a `wait` before `done`.
- **Unix programs need much RAM,** because [copies share nothing](design/unix.md). A copy of `bash` counts about 3 MB, and all programs of one line in the shell together can have about 1/12 of the RAM. The test with the most programs at once, 41, runs with 3 GiB.
- If the server `pipes` or a terminal crashes, a Unix program that waits for it [notices only at its next signal](spec/unix.md#who-does-what).
- Unix programs have no network yet. Stopping them with Ctrl+Z, and debugging them, does not work.
- Our own shell cannot start programs in the background, and does not know `/dev/null`. `bash` does.
- The root program keeps 7 to 11 % of the RAM that it gets from the kernel. Most of it is for slots, of which each 4 KiB need two.
- If a server hangs before it offers its service, `init` waits for 30 seconds and goes on without it. If it hangs later, in the middle of a request of `init`, then `init` waits for it for ever.
- **The network works only in QEMU so far,** and with one card at a time. On a real computer, `log` says that there is no driver for its card. A stranger who sends about 80 beginnings of connections in each second can [keep others](spec/network.md#limits) from a program that listens. If `random` hangs, `net` hangs too.
- **Hyle needs 160 MiB of RAM, and 200 MiB with a disk, USB and a network card,** measured in QEMU with a release build. With less, tools are missing in `/bin`. With 96 MiB, the shell appears, but cannot start a program, and the disk is not used.
- A shell that ends at once without a crash is started again without limit.
- **Switching off** works only on computers that name the numbers for it in [a simple form](spec/abi.md#switching-off). The kernel does not run the program of the firmware. On all others, you hold the power button.
- If a server or `init` waits for ever before the shell appears, the screen shows only the last line of the kernel.
- **USB keyboards work only in QEMU so far.** [The driver](spec/usb.md) follows the public specifications, but nobody has tried it with a real controller. It knows only controllers with xHCI, and besides keyboards only [sticks](spec/stick.md). There are [six layouts](spec/settings.md#settings-of-the-user) for all keyboards.
- **Nobody has tried a real USB stick.** Only one at a time works, and only with the file system FAT. A stick with [`/home`](spec/stick-disk.md) that was pulled out comes back only after a restart, and until then programs start only after `cd /`. Many small writes are slow, because each one is stored at once. [The page about it](spec/stick.md) lists which tables of partitions Hyle does not read.
- The larger fonts lack some characters, such as `Ω`, `λ` and `π`. A box appears instead.
- One program can keep its terminal busy for up to 0.1 s with a single request, by clearing the screen thousands of times in it. Measured on the host.
- [A disk with very many gaps](design/disk-files.md#what-it-costs) holds up all who use `files` for seconds at a time.
- If the file server has only a few MiB of RAM left, it can refuse to read or remove files on a disk with many gaps.
- One program can use up all of the room for files, and all pipes. The file server also never gives back the memory for names and admissions, so it can serve fewer programs after somebody has used much of it.
- `sleep` begins again if the clock server crashes meanwhile.
- When no Thread can run and no interrupt is connected, the kernel stops the computer. The timer counts only while a time is running.

## What the checks do not cover

- **The longest checks have not run on the final state of M16:** Miri, Kani, the long random sequences, and the long comparison of the root program with its model, which has never come to its end. The laptop had no charger. Miri passed shortly before. Since then, only the reader of ELF files has moved out of `kcore`, and its own tests have passed under Miri.
- **The proofs are about small parts.** Kani proves where new objects go, that a copy gains no rights, and how a capability is stored. It also covers parts of planning RAM and of reading a program's file. That `retype`, `copy` and `revoke` use these parts correctly rests on tests.
- **One step about device memory is an argument, not a proof.** Kani proves that keeping a range takes exactly its pages away, and that each piece of the rest starts where the last one ended. A comment in `boot.rs` argues that therefore no device memory touches RAM. The proofs also allow at most three gaps before each range, while the kernel allows 128. Tests try the whole.
- **Shares are tested, not proven.** Random tests compare the kernel with a model on paper: 14 Threads, 3 shares and 7 Endpoints, with `check_all` after each step. No proof covers who pays or who runs.
- **Tests of shares in real time have wide limits:** a share of 200 thousandths must get 120 to 350. Only two are exact, and only with hardware virtualisation: one Thread against 100 gets its share within 2 %, and one alone gets more than 90 %. A smaller mistake would show only in the tests of `kcore`, which use a clock on paper.
- **More than 64 servers of a used up share** appear only in the tests of `kcore`, and there with a smaller limit than 64. No test in QEMU has so many.
- **Trees and queues are tested up to a size:** every derivation tree of up to 6 slots, and every way to fill a queue with 3 Threads and take one out. Larger ones appear only in single examples and in random tests.
- **The random tests are small:** 28 KiB of RAM and at most 60 calls in a row, or 256 KiB and 80 calls with Threads and address spaces. Under Miri there is one sequence of up to 12 calls, without Threads. They try only what their authors thought of. A fuzzer that watches which code it reaches could find more.
- **Use of an object after its end** shows only in debug builds and under Miri, not in release builds.
- **`check_all` runs once in the kernel,** at boot. It cannot see whether the processor has forgotten old translations (rule 22). Tests in QEMU cover that. Only the tests of the core run it after every step.
- **The kernel's own fault handling has no automatic test:** overflowing a kernel stack, a fault while reporting one, and hardware errors. The first two worked when tried by hand at the end of M2. M12 has changed how the second one works, and nobody has tried it since.
- **Only a real processor faults in the kernel** if it returns to an invalid address. QEMU does not. The kernel replaces such an address, which `ktest` checks.
- **Some mistakes with devices would not show in QEMU:** it ignores whether a line is active high or low, and whether a Page is cached. Nor is there a test for two interrupts that come at nearly the same moment while the processor sleeps.
- **Nobody can test that nothing leaks** to an untrusted program. The tests show that the processor forgets at the right moments, and only with hardware virtualisation. So far, that was one processor of AMD, with Zen 4. The list of processors that are [good enough](spec/untrusted-programs.md#if-the-processor-cannot-do-this) is tested on paper only.
- **The tests of USB use controllers and sticks on paper,** written from the specifications, and stricter than QEMU. Random tests compare the driver with a model: 300 runs with 400 cases each before the merge. What a real controller or stick does differently, nobody knows yet.
- **The gates `nvme`, `usb`, `stick` and `home-stick` cut the power by ending QEMU,** or pull out the stick there. What QEMU has written by then survives. That a missing command for the cache would lose files shows only in the tests on the host.
- **The tests of the network have two other computers,** both written for Hyle from the public specifications: one on the host, whose TCP was written by hand, and one for the gate `network` with `smoltcp`, the library that `net` uses too. A third one is a part of QEMU, with a TCP that has nothing in common with both. No test has reached a real network, a real web server or a real router, and none knows how fast that is.
- **That a program which sends without end takes no time from others** is tried once, with one such program: another one needs at most 1.4 times as long as before, and 0.3 s more, and `fetch` still works. How much longer the packets of others wait then is not measured.
- **No real IOMMU has been tried.** QEMU imitates one of AMD and one of Intel, and it is laxer than the manuals. It never shows that the kernel has not written a table back to RAM, it has only one IOMMU, and its tables from the firmware name no areas of RAM for devices. Tests on the host cover that, with IOMMUs on paper that were written from the manuals.
- **Some of M7 is tested only on a computer with AVX-512,** in the boots with hardware virtualisation: AVX-512 itself, fault 19, most cases of fault 16, and bad bases of `fs` and `gs`. QEMU cannot imitate them. Without such a processor, the last line of the gate says that AVX-512 was not tested.
- **The kernel measures time in two ways,** and each boot tests only one. A [steady counter](design/threads.md#the-clock) exists only in the boots with hardware virtualisation. All others test the way without one. This includes the [timer for programs](spec/devices.md#the-timer). No test in QEMU lets the counter jump.
- **Some old processors are not tried:** those that do not save the record of the last x87 instruction, and those without instructions for the bases of `fs` and `gs`.
- **All other boots use QEMU without hardware virtualisation,** and those have 512 MiB of RAM. Those with it have 2 GiB. A release build runs only the test program, and not the programs that do something forbidden. `check_all` takes longer with more RAM: 0.6 s for 4 GiB outside QEMU, and much more inside.
- **The kernel that the user gets has few tests of its own.** It lacks the feature `testing`, so it cannot report a result. The gate `laptop` starts it with UEFI, and uses the shell, `log` and `shutdown`. The gate `stops` lets it stop because there is no `init`. All other tests use a kernel with that feature.
- **The text of the kernel on the screen** is read in QEMU with two sizes of the screen, during the start and after a stop. Both sizes are whole numbers of characters, and the start never fills the screen. Tests on the host cover the rest. The tests do not look at the time in which the last program and the kernel could both draw.
- **Only QEMU has switched off so far.** Tests on the host cover other computers, with tables on paper that were written from the manual. Firmware of real computers may do it in a way that nobody has thought of.
- **The largest archive tried is the one with the Unix programs.** Archives that the kernel must refuse are not tried. Neither is a computer without a screen.
- **The random tests of the root program use a kernel on paper,** `Fake`. It refuses what the real kernel would refuse, as far as its authors thought of it. The code that makes the real system calls is tested only by `user/system-test` in QEMU.
- **That a server can be late** because its share is used up is tested on the host: each one offers its service only after a while, and `init` must wait. In QEMU, it depends on the speed of the computer whether that ever happens.
- **The test that presses keys shows that others go on,** and not that each one gets exactly its share. There are at most 21 programs that compute, in three terminals. Only a terminal hangs there, and no other server.
- **The test of the root program has 160 MiB of RAM,** and the one that presses keys has 512 MiB, always with BIOS, and with hardware virtualisation if the computer allows it. The real system was tried by hand with 96 MiB to 4 GiB, with UEFI, and without virtualisation. It was never tried with 4,096 programs at once.
- **The test that presses keys** knows only the characters on the screen, and not their colours. It tries each part once in each build, and nothing that happens at a bad moment, such as a crash while another program starts. Only tests on the host cover that. Its power cut only ends QEMU, so what the disk still had in its cache is not lost there. Of the settings of the user, it tries `time-zone` and a wrong `font`.
- **The page on which Hyle runs in a browser** has one test, `web/test.mjs`, which no gate runs. GitHub runs it before it publishes the site. It uses only Chrome, while Firefox was tried by hand, and shows that Hyle starts, that the shell hears the keys, and that `bash` runs. It does not look at the picture, and `vim` and `make` were tried there only by hand.
- **GitHub runs only `cargo xtask check`,** and only after a merge into `main`. Miri, the proofs, the random sequences and QEMU run only when somebody starts `cargo xtask ci` locally.
- **`bash` is compared with the one of the computer that runs the test.** The gate `unix` runs 32 scripts on both, and the output must be the same. Its tools can have other versions than those in Hyle, so on another computer the gate could fail without a mistake in Hyle. It has only run on one, with Arch Linux.
- **`vim`, `nano` and `less` are tried once in each run,** with about 10 steps each: write, change, store, search, leave. The test reads the characters on the screen, and not the colours.
- **The gate `posix` checks what the page says about each function,** with tests written for Hyle. None of the known collections of tests for POSIX has run yet.
- **The random test of the runtime uses a stand-in for the kernel,** with 3 Replies, 4 programs and up to 40 steps. It knows no priorities and no rights. In QEMU, a server on the runtime runs in one fixed sequence. A Thread that ends in the middle of its request appears there once.
- **Miri does not run the tests of the runtime.** Its unsafe code is assembly, which Miri cannot run.
- **Fast access to the memory of the screen is tested only for the right bits** in the PageTables, and that what was written can be read back. QEMU ignores caching, so whether it is fast shows only on a real computer.
- **The speed of the clock is not exact:** the kernel measures it at boot, against another timer. All pauses are too long or too short by the same part.
- No check runs Verus. [Decision 28](decisions/index.md) describes a trial.

## Later, on a real computer

Nothing waits for this, but only a real computer can show it:

- Whether NVMe disks, USB keyboards, hubs and sticks work there.
- Whether Hyle starts there at all, and whether the screen, the keyboard, `log` and `shutdown` work.
- Whether the kernel finds the numbers for switching off in the tables of real firmware. Such tables can contain serial numbers, so they stay out of the repository.
- How long a call takes there. Until then, nobody [optimises](decisions/index.md) calls any further.

## Assumed

- The serial port needs no setup, as in QEMU. Kernels with the feature `testing` also assume QEMU's exit device.
- The processor says how fast its timer runs, or the old PC timer works. Otherwise the kernel does not start. Only the second way has been tried.
- Programs without a mark trust each other. Only [untrusted programs](spec/untrusted-programs.md) are kept from spying with the guesses of the processor, and only on some processors. That page lists what stays open.

## Known problems

- **One request can hold up all other programs for longer than the protocol wants.** Programs that work together can copy a capability for one Page or Endpoint into all their slots. A single request, or a step after the end of a program, then makes the kernel remove all copies, and only the root program runs meanwhile. Each copy takes about 1 µs on a laptop: 30 ms for 32,000 of them, as measured. With 4,096 programs, about a million copies are possible, which would take about a second. That needs 1.25 GiB of RAM for one family.

## Tried and failed

- Nothing yet.
