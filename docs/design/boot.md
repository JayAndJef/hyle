# Design: booting into the first program

This page says how the kernel gets from the bootloader to the first instruction of a program. [Calling the kernel](../spec/abi.md) says what that program finds.

What happens on every later entry into the kernel is in [Threads and address spaces](threads.md).

## What the kernel starts with

Limine, the bootloader, loads the kernel, the first program and the [archive](../spec/archive.md) into RAM and switches the processor to 64-bit mode. It leaves a list of which RAM is free, and its own page tables, stack and descriptor tables. The kernel replaces all of these before it runs a program, because it cannot check them.

## Steps

1. Set up the serial port, so that errors can be reported.
2. Load the processor's tables: segments (GDT), interrupt and fault handlers (IDT), and the stacks for them (TSS). From here on a fault is reported.
3. Read what Limine left: the list of RAM, where the kernel is, the two files, the screen, and [from which disk](#the-boot-disk) the files are.
4. Read [the tables of the firmware](devices.md#finding-the-controllers): where the interrupt controllers, the IOMMUs and the settings of the PCI devices are, and [how to switch the computer off](../spec/abi.md#switching-off). Then [use the screen](#text-on-the-screen), and only after that stop if a table is damaged.
5. Take RAM for the kernel's own page tables, and build them.
6. If the firmware describes IOMMUs, [take and fill the RAM for them](iommu.md#switching-them-on).
7. Take RAM for the first program: its CapTable, its Thread, its page tables, its Pages. Copy the program into the Pages. Map the archive where Limine has put it. Then switch to its page tables, and choose the kinds of caching that they rely on.
8. Set up the timer and the interrupt controllers, and then switch the IOMMUs on. From here on they block all devices.
9. Split what is left into Untypeds.
10. Create the `Core` with these objects, and fill in the boot information.
11. Run `check_all`. If a rule is broken, stop.
12. Add [the text of the kernel](../spec/kernel-text.md#the-text) to the boot information, leave the screen to the program, and jump to it.

Steps 5 to 7 take RAM from the largest free piece in which the object fits. Nothing ever gives it back. The CapTable is taken before the smaller objects of step 7, because it is the hardest to find room for.

Step 7 still reaches RAM through Limine's page tables. The kernel switches to the top table of the first program, which contains the kernel's half, after step 7. Everything after that uses only the kernel's own mappings. What Limine left has the type `Answers`, whose lifetime ends before the switch. So the compiler refuses a later use.

## The boot disk

Limine says for each file which number the disk has from which it comes, if the disk has a [GPT](../spec/partitions.md). The kernel looks at its own file and at the two others. If none has a number, or if two of them have different ones, it passes on 0, which means "not known". It keeps the order of the 16 bytes, and does not look at any disk itself.

## The archive

Limine puts each file at a multiple of 4,096, into RAM that its list calls "kernel and modules". The kernel never hands that RAM out as free RAM or as device memory. So the archive needs no copy: the kernel maps the Pages where they are, for the program and only for reading. It refuses an archive that does not start at a multiple of 4,096.

These Pages lie outside the `Window`, so `kcore` cannot read or write them. It never needs to: the entries count as made at boot, like those for the program's own Pages.

The limit of 512 MiB comes from the layout below. The page tables for so much take about 2 MiB, because each has a second half for the back links.

## Text on the screen

[What the kernel says](../spec/kernel-text.md) specifies the text. `report!` writes a line, and `stop!` writes the last one and ends everything. `kcore::text` decides which lines are remembered, which screens work and where a character goes. `kernel/src/text.rs` only writes pixels.

| When | Where the kernel draws |
|---|---|
| Before the end of step 4 | Nowhere. It remembers the lines, and they appear then |
| Up to the switch in step 7 | In Limine's mapping of the screen. Nowhere if Limine's list of memory does not name the whole screen, because then it may not be mapped |
| A few instructions around the switch | Nowhere. A fault there is only on the serial port |
| Up to step 12 | In its own mapping |
| Afterwards | Nowhere, until the computer stops |

**The own mapping uses [Combine](../spec/address-spaces.md#access).** Which bits of a page table mean that is a setting of the processor. The kernel changes it directly after the switch, before it draws, and then loads the page tables once more. Otherwise the processor could still know an entry with its old meaning.

**The kernel never reads from the screen,** because that is slow. If the text has to move up, it draws all of it again. A large screen has room for more than the 2,048 bytes that the kernel remembers. So it keeps up to 8 KiB of text from the start a second time, for the screen alone. It writes about 50 lines there at most, so that is enough.

**One variable says that the kernel is writing or drawing.** If a fault, a panic or an interrupt that nothing can hold back finds it set, the kernel sends the fixed line `ERROR fault or panic while reporting` to the serial port and stops.

**If the tables of the firmware are damaged,** the kernel does not know where the registers of the interrupt controllers and the IOMMUs are. It cannot check then that the screen is somewhere else, and draws its reason all the same.

## The first program's address space

| Address | What | Access |
|---|---|---|
| `0x1000` to `0x7fff_0000_0000` | The program's file | As its segments say |
| `0x7fff_3fff_0000` to `0x7fff_4000_0000` | The stack | Read and write |
| `0x7fff_8000_0000` | The boot information, two Pages | Read |
| `0x7fff_c000_0000` and up | The archive, at most 512 MiB | Read |

## The kernel's address space

| Address | What | Access |
|---|---|---|
| Below `0x8000_0000_0000` | The running program | As its page tables say |
| `0xffff_8000_0000_0000` + physical address | All free RAM, and the tables and objects taken from it | Read and write |
| `0xffff_ffff_8000_0000` and up | The kernel's code | Read and execute |
| After the code | Constants | Read |
| After the constants | Variables and stacks | Read and write |
| `0xffff_ffff_c000_0000` and up | The registers of the interrupt controllers for devices, a page for each of up to 8 | Read and write, not cached |
| `0xffff_ffff_c000_8000` and up | The registers of the IOMMUs, 32 KiB for each of up to 8. Only the pages that the kernel needs are mapped: the first and the third for AMD, and at most the first five for Intel | Read and write, not cached |
| `0xffff_ffff_d000_0000` and up | The screen, if the kernel can use it: at most 256 MiB. Its distance from this address is that from a multiple of 2 MiB in physical memory, so that large pages fit | Read and write, with Combine |

No mapping is both writable and executable. The kernel can still write to a program's code, through its mapping of all RAM. Below each stack is a page that is not mapped, so a stack that grows too far causes a fault instead of overwriting something.

The upper half is the same in every address space and never changes after boot. The top table of each address space points to the same lower tables for it. So a change to one address space never has to be copied into another.

Two processor features back this up. **SMEP** stops the kernel from executing a program's memory, and **SMAP** from reading or writing it. The kernel never has a reason to do either. If the processor lacks one of them, the kernel says so on the serial port and continues.

The kernel sets the control registers `cr0` and `cr4` completely, clears the register for extra segments (LDT), and turns `sysenter` off. What the firmware left in them could otherwise open a way into the kernel.

**No defence:** the kernel maps all RAM in every address space. On processors with the Meltdown flaw, a program can read it. Newer ones do not have this flaw. The kernel [accepts no untrusted programs](../spec/untrusted-programs.md#if-the-processor-cannot-do-this) on those that have it.

**Guesses of the processor** can lead the kernel to places that a program has chosen. `limit_guesses` switches on what the processor has against that for all programs. `kcore` says [what that is](threads.md#which-processors-are-good-enough), from the answers of `cpuid`:

| Processor | Setting |
|---|---|
| AMD with automatic IBRS (Zen 4 and later) | Bit 21 of `EFER` |
| Intel with enhanced IBRS | Bit 0 of MSR 48H |
| AMD where `lfence` does not always wait, unless it is a virtual computer | Bit 1 of MSR C001_1029H |

All else is done only [for untrusted programs](threads.md#untrusted-programs). A line at boot says whether the kernel can do it, or why not.

## RAM with holes

The free RAM of a computer is not one block. A 16 GiB machine typically has one below 3 GiB and one above 4 GiB, and device registers in between. So a `Window` covers up to 16 blocks, and an address in a hole is outside it. If there are more than 16 blocks, the kernel uses the 16 largest. The others are usually a few pages each, and stay unused.

RAM that Limine used for itself also stays unused. It is a few MiB. The QEMU gate boots twice with half of the RAM above 4 GiB, through BIOS and through UEFI.

## Entering the kernel

There is one kernel stack, because only one thing happens in the kernel at a time. Both ways in, `syscall` and a fault, save all registers of the program on it in the same layout. The handler gets them as one `Registers` structure and may change them. Then the kernel loads them back and returns.

**The return always uses `iretq`.** The faster `sysretq` has a known trap: if the program's next address is not a valid one, the processor faults while it is still in kernel mode but already uses the program's stack. Checking every address would avoid that, and a mistake there would be a security hole. `sysretq` can come later, if measurements show a need.

**Faults that can strike at any moment** get stacks of their own: the non-maskable interrupt, the double fault, the machine check and the debug exception. The first three stop the kernel. A program can cause a debug exception on purpose, so that one stops only its Thread, unless it happened in the kernel.

**A fault in the kernel itself** is a bug. The kernel prints which fault it was and where, and stops. If printing or drawing causes another fault, it [sends one fixed line](#text-on-the-screen) and stops.

**The linker script must place every section.** Boot maps only what lies between `kernel_start` and `kernel_end`. The linker puts sections that the script does not name after the end, where using them causes a fault.

Interrupts are on while a program runs, and off in the kernel. Before the first program starts, boot turns off the old interrupt controller and sets up the [timer](threads.md#the-timer).

## The speed of the clock

Programs read the time with `rdtsc`, which the processor allows them. The boot information says how fast this counter runs. The kernel gets the number in the same way as the speed of its timer: from the processor (`cpuid` leaf `0x15`), if that says all of it, and otherwise by measuring both in the same 10 ms of the old PC timer. As for the timer, the middle one of three results counts. A leaf that gives only a part is ignored.

If the processor promises that this counter is steady, it is also [the clock of the kernel](threads.md#the-clock).

## Kernels for tests

The feature `testing` of the `kernel` crate adds what only tests may do: the three debug calls, and the write to QEMU's exit port when the kernel stops. Without it, the kernel only halts then, because on a real computer another device could be at that port. The feature does not depend on the kind of build, so the tests run on a debug and on a release kernel.

**A test can make the kernel stop during the boot,** to see what it says then. A line `cmdline: stop=early` in `limine.conf` chooses the place:

| Name | Where | What happens |
|---|---|---|
| `early` | After step 4, with Limine's page tables | The kernel gives up |
| `switched` | Directly after the switch in step 7 | The same |
| `panic` | After step 8 | A panic |
| `fault` | After step 11 | A page fault at `0xffff_ffff_cfff_f000`, which is never mapped |
| `still` | After the last line of the start | The kernel sleeps for ever and says nothing. So a test can look at the text of the start |
| `end` | The same | The kernel gives up |

With any other name, the kernel does not start. Without the feature, it does not look at its command line.

Release builds check arithmetic for overflow too. `kcore` has none that could overflow, because a lint forbids it. The `kernel` crate has no such lint.

## Handling a call

The `kernel` crate passes the registers on. `kcore` does the rest:

```rust,ignore
// kcore::ops
impl Core {
    /// Boot only. Makes a Thread or AddressSpace by hand at `object`. Clears the
    /// RAM of a Thread and gives it its first registers. The tables of an
    /// AddressSpace must be filled already. It marks their entries as made at boot.
    pub fn boot_object(&mut self, target: SlotAddr, kind: BootObject, object: PhysAddr);
    /// Boot only. Gives a Thread its priority and starts it.
    pub fn boot_start(&mut self, thread: SlotAddr, priority: Priority) -> Result<(), Error>;
    /// Returns the current Thread, or `None` if it has stopped, given up its turn
    /// or died.
    pub fn current(&self) -> Option<PhysAddr>;
    /// Finds the slot that the current Thread calls `name`.
    pub fn find(&self, name: SlotName) -> Result<SlotAddr, Error>;
}
pub enum BootObject { Thread, AddressSpace }

// kcore::calls
pub enum Outcome {
    /// Put this into `rax`: 0, or the number of an error.
    Return(u64),
    /// Let interrupts in, then make the same call again.
    Again,
    /// The caller is not the current Thread any more: the call destroyed or
    /// stopped it, or it let others run.
    NotCurrent,
}
pub fn call(core: &mut Core, budget: &mut Budget) -> Outcome;
```

**The current Thread can die** during any call, also through the background emptying. `Core` therefore remembers its address and forgets it in the step that deletes its last capability. After every entry the kernel asks which Thread runs next.

`call` handles the five calls on capabilities. The `kernel` crate handles the three debug calls itself, because they are about hardware.

## Planning the use of RAM

Which RAM becomes what is arithmetic, so it lives in `kcore`, where tests can try unusual memory maps:

```rust,ignore
// kcore::boot
/// A block of free RAM.
pub struct Block { pub start: PhysAddr, pub len: u64 }

/// The free blocks, and what has been taken from them.
pub struct FreeRam { /* up to 16 blocks */ }
impl FreeRam {
    /// Starts without any RAM.
    pub const fn new() -> Self;
    /// Adds a block, cut down to whole pages. Keeps the 16 largest. Refuses a
    /// block that overlaps one it has, and any block after the first `take`.
    pub fn add(&mut self, block: Block) -> Result<(), BootError>;
    /// Returns the blocks in address order, including what was taken from them.
    pub fn blocks(&self) -> &[Block];
    /// Takes `size` bytes at a multiple of `size`, from the largest piece in
    /// which they fit.
    pub fn take(&mut self, size: SizeBits) -> Result<PhysAddr, BootError>;
    /// Splits all that is left into the largest possible aligned powers of two,
    /// of at least 4 KiB, and returns them one by one, largest first.
    pub fn next_untyped(&mut self) -> Option<(PhysAddr, SizeBits)>;
}

/// The size of the first program's CapTable for this much RAM.
pub fn table_size(ram: u64) -> SizeBits;
```

`take` leaves a gap if the block does not start at a multiple of `size`. The gap stays free: `take` splits the block, and the part before the object remains available. There can be at most 32 free pieces. A `take` that would make more fails and changes nothing. Taking large objects first avoids this.

`next_untyped` has no limit of its own. The kernel stops asking when the boot information or the CapTable is full. Only the smallest pieces are lost then, because the largest come first.

## Reading the first program

`kcore::elf` reads an ELF file. The file comes from the same disc as the kernel and is trusted like it, but a damaged file must lead to a clear error and never to an access outside it.

```rust,ignore
// kcore::elf
pub struct Program<'a> { /* the file */ }
impl<'a> Program<'a> {
    /// Checks the header and every segment.
    pub fn new(file: &'a [u8]) -> Result<Self, BootError>;
    /// Returns the address of the first instruction.
    pub fn entry(&self) -> u64;
    /// Returns segment number `index`, or `None` after the last one.
    pub fn segment(&self, index: usize) -> Option<Segment<'a>>;
}
/// A part of the program that goes to one place with one kind of access.
pub struct Segment<'a> {
    pub address: u64, pub bytes: &'a [u8], pub size: u64,
    pub writable: bool, pub executable: bool,
}
```

Checks: 64-bit, little-endian, x86-64, format version 1, segment table entries of 56 bytes, fixed addresses. Each segment starts at a multiple of 4,096, lies between `0x1000` and `0x7fff_0000_0000`, shares no page with another one, and is not both writable and executable. The entry point lies in an executable segment.

**A program needs its own linker script** to pass these checks. It must list three segments under `PHDRS` (code, constants, variables) and align each to 4,096. Without that, the linker starts segments in the middle of a page. `user/runtime/linker.ld` does that for all our programs. `user/runtime/link.rs` has the options that keep the start code and the C library of Linux out.

## A `Window` with several blocks

`Window::new` describes one block, so a `Window` always has at least one. A second function adds more:

```rust,ignore
impl Window {
    /// Adds another block. Returns `false` and changes nothing if there are 16
    /// already, or if it overlaps one of them.
    ///
    /// # Safety
    /// As for `Window::new`.
    pub unsafe fn add(&mut self, base: *mut u8, start: PhysAddr, len: u64) -> bool;
}
```

An access must lie completely in one block, even if two blocks touch.

Every access searches the blocks one after the other, so their order decides how long that takes. `FreeRam::blocks` gives them in address order, and on a PC the lowest one has less than 640 KiB. So `add` keeps the blocks sorted by length, the largest first. That one usually holds most of the objects, because boot takes RAM from the largest piece and makes the largest Untypeds from it.

An example with three blocks, added in address order:

| Added | Start | Length | Place in the `Window` |
|---|---|---|---|
| First | `0x1000` | 636 KiB | 3 |
| Second | `0x10_0000` | 3,071 MiB | 2 |
| Third | `0x1_0000_0000` | 13 GiB | 1 |

An access at `0x1_2345_6000` finds its block at the first place. One at `0x2000` compares three blocks.
