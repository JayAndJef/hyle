# What Hyle is

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="pictures/logo-dark.svg">
  <img class="hyle-logo" width="230" alt="The logo: the letters of Hyle fill four of six blocks" src="pictures/logo-light.svg">
</picture>

Hyle is an operating system kernel for 64-bit x86 computers, written in Rust. It is a **microkernel**: only the parts that need the CPU's full privileges run in the kernel. Memory management, drivers and file systems are ordinary programs, called servers.

**The name** is pronounced HY-lee. It is Aristotle's word for matter that has not taken a form yet. The free RAM that the kernel hands out is like that, until a program turns it into an object. The logo shows six Pages of RAM: four have become letters, and two are still free.

The recording shows [Unix programs](spec/unix.md) in Hyle: `bash` starts, `vim` writes a small C program, `make` builds it, and other tools follow. At the end, Hyle's own tools `host`, `ping` and `fetch` use [the network](how/network.md). It plays 1.4 times as fast as it was typed. To try it, build these programs with `cargo xtask unix`, and then start Hyle with `cargo xtask run --unix --network`.

![Hyle in 70 seconds: bash starts, vim writes a small C program, make builds it, diff, find, awk and tar run, and fetch gets a page from the internet](pictures/unix-programs.gif)

**Not done:** most of it. [Status](status.md) says what exists today.

**New here?** [Try it out](try-it.md) starts it in your browser or in a window. [The big picture](how/index.md) then shows how it works, in short pages with pictures, and says which page answers which question.

The design follows [seL4](https://sel4.systems), a microkernel whose behaviour has been formally proven. Two ideas shape everything:

- **The kernel never allocates memory after boot.** A program that wants a kernel object, such as a thread, supplies the RAM for it. The kernel cannot run out of memory.
- **A program can only use what it holds a capability for.** A capability is an entry in a table that only the kernel can write. It names one object and says what its holder may do with it.

## Where things are

| Folder | What it holds |
|---|---|
| `crates/elf` | Reading a program from its file, for the kernel and for everybody who starts programs |
| `crates/kcore` | The kernel's logic. It touches no hardware, so its tests run on an ordinary computer |
| `crates/abi` | Definitions shared by the kernel and programs, such as system call numbers |
| `crates/archive` | Writing and reading the [archive](spec/archive.md), the file with other programs |
| `crates/partitions` | Reading the table of the [partitions](spec/partitions.md) on a disk, and deciding which one Hyle may use |
| `crates/protocol` | What all servers and clients share: [requests, answers and errors](spec/protocol.md) as Rust types |
| `crates/settings` | Reading the two files with [settings](spec/settings.md) |
| `kernel` | The kernel itself: boot, CPU-specific code, and the wiring around `kcore` |
| `user/runtime` | The library on which every program is built: its start, the system calls, [the requests to the root program, and the loop of a server](design/runtime.md) |
| `user/root` | The root program, the first one that the kernel starts. It holds [the memory server and the process server](design/root.md) |
| `user/example` | A small server with a client and tests, to copy. [Write your first server](guide/first-server.md) explains how |
| `user/log` | [The log server](spec/log-server.md), which writes the text of all programs to the serial port and keeps the last lines |
| `user/init` | [The first program](spec/init.md), which starts all others |
| `user/clock`, `user/power` | The servers for [date, time and pauses](spec/clock.md) and for [restarting and switching off](spec/power.md) |
| `user/random` | [The server for random numbers](spec/random.md), which checks the generator of the processor. |
| `user/net` | [The server for the network](spec/network.md): TCP/IP, DHCP, names and `ping`. [From a program to another computer](design/net.md) explains how it works |
| `user/keyboard`, `user/screen`, `user/terminal` | From the key to the text on the screen: [the keyboard](spec/keyboard.md), [the screen](spec/screen.md) and [the terminals](spec/terminal.md) |
| `user/pci` | The server for [the settings of devices](spec/pci.md) |
| `user/block-server`, `user/disk`, `user/nvme` | What all servers for [disks](spec/disk.md) have in common, the one for virtio, and [the one for NVMe](design/nvme.md) |
| `user/virtio` | What all drivers for virtio devices have in common: finding the registers, and getting a device ready |
| `user/stick` | [The server for USB sticks](spec/stick.md), which makes files out of [their sectors](design/stick.md) |
| `user/stick-disk` | [The server for `/home` on a USB stick](spec/stick-disk.md). It serves [the blocks of one partition](design/stick-disk.md) |
| `user/stick-common` | What `user/stick` and `user/stick-disk` have in common: commands for a stick, orders for `usb`, and waiting for both |
| `user/unix` | [The layer](design/unix.md) between the C library and the servers, for [Unix programs](spec/unix.md) |
| `ports` | [How to get and build](https://github.com/JayAndJef/hyle/blob/main/ports/README.md) the programs of others, such as `bash` and `vim`. Their sources are not in the repository |
| `user/usb` | [The driver for USB controllers](spec/usb.md) and the keyboards and sticks behind them. [From a USB keyboard to a key](design/usb.md) explains how it works |
| `user/virtio-net` | [The driver for the network card](spec/network-cards.md#virtio-net) of virtual computers, and [how a packet gets through it](design/virtio-net.md) |
| `user/driver-clock` | How a driver measures time and wakes itself, also while there is no clock |
| `user/files` | [The file server](spec/files.md) |
| `user/pipes` | [The server for pipes](spec/pipes.md) |
| `user/shell`, `user/tools`, `user/edit` | [The shell](spec/shell.md), [the programs in `/bin`](spec/tools.md) and [the editor](spec/tools.md#edit) |
| `user/system-test` | A test of the whole system: a first program that takes the place of `init`, and its helper |
| `user/ktest` | The program that tests the kernel in QEMU |
| `web` | The page on which Hyle [runs in a browser](try-it.md), its test, and the changes to QEMU for it |
| `xtask` | The tool behind `cargo xtask`, which builds, checks and runs everything |

The split matters for finding bugs. A mistake in `kcore` can be caught by a test in milliseconds. A mistake in `kernel` shows up only when the system boots, so that part stays small.

## Commands

| Command | What it does |
|---|---|
| `cargo xtask check` | Runs the quick checks |
| `cargo xtask ci` | Runs every check, including a boot in QEMU |
| `cargo xtask qemu` | Boots the kernel in QEMU with the program that tests it |
| `cargo xtask qemu --iommu amd` | The same on a computer with an IOMMU of AMD, where it also tests what a hostile device cannot do. `--iommu intel` has one of Intel, and `--iommu intel-without-snoop` one behind which nobody can connect a device |
| `cargo xtask run` | Opens Hyle in a window. What the log server prints appears in the terminal. Files are on the disk `disk.img` in the main folder, which is made at the first start and kept |
| `cargo xtask run --new-disk` | The same with a new disk. It asks before it deletes the files on the old one. `--no-disk` runs without one |
| `cargo xtask run --network` | The same with a network card. QEMU connects it with the network of your computer, and also with the internet. `fetch example.org` shows a page |
| `cargo xtask run --iommu none` | The same without an IOMMU. Usually, one of AMD keeps the disk from writing to the RAM of others. `--iommu intel` has one of Intel |
| `cargo xtask run --nvme` | The same with an NVMe disk, as in a laptop. Hyle has one partition of several on it. Its files are on a disk of their own, `disk-nvme.img` |
| `cargo xtask run --usb` | The same with a keyboard on USB, and no other one. `--stick FILE` plugs in a USB stick whose contents are in this file, and changes it |
| `cargo xtask run --unix` | The same with the Unix programs in `/usr`, such as `bash` and `sed`. `cargo xtask unix` builds them first, and gets their sources from the internet. It needs `bwrap` |
| `cargo xtask laptop` | Builds a folder with which [a real computer](guide/real-computer.md) starts Hyle, and prints how to install it |
| `cargo xtask stick` | Builds an image for a USB stick that holds [Hyle and your files](guide/real-computer.md#hyle-on-a-usb-stick), and prints how to write it. `--size` says how many MiB it has |
| `cargo xtask gate system` | Uses the whole system in QEMU, by pressing keys and reading the screen |
| `cargo xtask gate nvme` | Does that on computers with NVMe disks, where Hyle has one partition among others, and compares every byte outside of it afterwards |
| `cargo xtask gate home-stick` | The same with `/home` on a USB stick |
| `cargo xtask gate network` | The same with a network card. The other computer is a part of the test, so nothing reaches a real network |
| `cargo xtask gate posix` | Builds the Unix programs, and tests the C library in Hyle with programs in C |
| `cargo xtask gate unix` | Builds the Unix programs, and runs the same scripts with `bash` on this computer and in Hyle. Both must print the same |
| `cargo xtask qemu --os` | Boots the test of the root program in QEMU |
| `cargo xtask measure` | Measures how long system calls, messages, signals and mappings take, in a release build, also for an [untrusted](spec/untrusted-programs.md) program. The numbers come from a virtual computer, where some steps take longer than on a real one. It needs hardware virtualisation, and a computer that does nothing else |
| `cargo xtask measure --programs` | Measures how much of the processor's time each program of the whole system uses, at rest and during six activities. It asks QEMU several hundred times per second which program runs, and takes about two minutes |
| `cargo xtask measure --waiting` | Measures how long somebody at the screen waits: for the prompt after power on, for a character, and for lines such as `ls` and `cp`. It looks at pictures of the screen, and takes about a minute |
| `cargo xtask docs` | Builds this site into `target/site` |
| `cargo xtask web` | Builds the page on which Hyle runs in a browser, into `target/site/try`. `cargo xtask unix` comes before it. `cargo xtask docs` deletes it, so that one comes first. The first time, it builds QEMU too, which takes some minutes and 3 GB of room. `node web/test.mjs` then tries the page in Chrome |
| `cargo xtask trust` | Lists what the checks accept without proof: assumptions, skipped tests and silenced warnings |

## API reference

The reference is generated from the source code: [`kcore`](api/kcore/index.html), [`abi`](api/abi/index.html), [`archive`](api/archive/index.html), [`partitions`](api/partitions/index.html), [`protocol`](api/protocol/index.html), [`settings`](api/settings/index.html), [`runtime`](api/runtime/index.html), [`example`](api/example/index.html), [`log`](api/log/index.html), [`clock`](api/clock/index.html), [`pci`](api/pci/index.html), [`disk`](api/disk/index.html), [`nvme`](api/nvme/index.html), [`stick`](api/stick/index.html), [`stick-disk`](api/stick_disk/index.html), [`stick-common`](api/stick_common/index.html), [`usb`](api/usb/index.html), [`files`](api/files/index.html), [`pipes`](api/pipes/index.html), [`init`](api/init/index.html), [`keyboard`](api/keyboard/index.html), [`power`](api/power/index.html), [`random`](api/random/index.html), [`net`](api/net/index.html), [`screen`](api/screen/index.html), [`shell`](api/shell/index.html), [`terminal`](api/terminal/index.html), [`tools`](api/tools/index.html), [`edit`](api/edit/index.html), [`system-test`](api-system-test/system_test/index.html), [`ktest`](api-ktest/ktest/index.html) and [`kernel`](api-kernel/kernel/index.html).
