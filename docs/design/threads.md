# Design: threads and address spaces

This page says how the kernel does what [Threads](../spec/threads.md) and [Address spaces](../spec/address-spaces.md) specify: where it keeps what, and which part of the code decides.

## Who does what

`kcore` decides which Thread runs and what is mapped, and writes both into its objects. `kernel` moves registers between the processor and the current Thread, loads the address space that `kcore` names, and removes old translations when `kcore` says so. `kcore` never learns what the registers mean.

## Every entry into the kernel

1. The assembly code saves the program's registers on the kernel stack, and clears them. If the Thread is [untrusted](#entry-and-return), the processor forgets its guesses.
2. The kernel copies them into the current Thread: `save_registers`. If the instruction address is not one that programs can have, it stores one that is never mapped instead. `iretq` would fault in the kernel otherwise.
3. It reads [the clock](#the-clock), once for the whole entry, and tells `kcore` what time it is: `advance`. The current Thread pays for the time since the last entry. This only takes the time from its turn and its [share](processor-time.md#counting), and can begin a period. It comes before the next step, because a Thread that starts to wait there would get its time for nothing. If the time is over that a program has [asked for](devices.md#the-timer), it also gets its signal here.
4. It handles the cause, as the table below says. If a whole turn of 10 ms has passed since it last did so, it then calls `sweep` for one budget of steps, and looks for [accesses of devices that were blocked](iommu.md#reports-about-blocked-accesses). This cannot be left to the end of a turn: there is none if every Thread gives up its turn early.
5. It asks who runs now: `schedule`. This also ends the turn of a Thread that has used it up. Without an answer, the kernel calls `sweep` until there is one, because that can wake a Thread. If nothing is left to empty, it [waits for an interrupt](devices.md#waiting-for-interrupts), or stops if none is connected that can come.
6. It exchanges the [vector registers](#vector-registers), if another Thread runs now than the one they belong to. Then it [tells the IOMMUs](iommu.md#when-the-kernel-tells-them-and-how-it-waits) what has changed, if there are any. It gets the Thread's address space, and then always calls `take_flush`. If the answer is yes, or if another address space is loaded, it loads the Thread's. Nothing may use the `Core` between the question and the loading.
7. It asks for the `deadline`, which is [the end of the Thread's turn, a moment of its share](processor-time.md#counting), or the end of the time that a program has asked for. It sets [the timer](#the-timer) only if that would fire later. The time that the kernel has taken since step 3 is charged at the next entry, to the Thread that runs now. Otherwise two Threads that only wake each other would get most of their time for nothing.
8. It clears `ds`, `es`, `fs` and `gs`, sets the bases of the last two to those of the Thread, copies the Thread's registers to the stack, and asks `protect_next` what the next Thread needs. Then it [returns to the program](#entry-and-return).

| Cause | From a program | From the kernel |
|---|---|---|
| System call | `calls::handle` | Cannot happen |
| Non-maskable interrupt, double fault, machine check | Report and stop the computer | The same |
| Any other fault, also a debug exception | `fault`, which [tells a handler](messages.md#faults) or stops the Thread. The kernel reports it if nobody is told | Report and stop the computer |
| Timer | Remember that it has fired, and acknowledge | Only [while the kernel sleeps](devices.md#waiting-for-interrupts), and then handled as if from a program. At any other time interrupts are off, so the kernel reports it and stops the computer |
| A device's interrupt | [`interrupt`](devices.md#what-to-do-with-an-interrupt), then acknowledge | The same |
| Spurious interrupt of the controller | Acknowledge only if it was a real one | The same |
| Any other interrupt | Acknowledge, and report in debug builds | The same |

An entry from the kernel itself never saves registers into a Thread and never touches `Core`, which may be in use. The three debug calls do not reach step 2 either: they answer at once and return. Before that, they put back the bases of `fs` and `gs`, which some processors clear together with the segments.

Between steps 2 and 8 the Thread's object holds the truth. So stopping, killing or restarting the current Thread needs no special case. The cost is copying 192 bytes twice.

**The loaded address space can die** in step 4. The kernel then still runs on its table, and `kcore` marks its RAM as dead. For a PageTable or AddressSpace the mark goes into the back links, so it never looks like an entry. The kernel's half stays in place until the RAM is used for something else, and that cannot happen before step 6. If the next Thread has no address space, step 6 loads the kernel's own table.

## Restarting a call

When `retype` or `revoke` uses up its steps, `kcore` moves the saved instruction address back by the length of `syscall`, which is 2 bytes, and leaves the call's number in place. The program then makes the same call again by itself, after any waiting interrupt. The kernel keeps no record of unfinished calls.

## The bytes of a Thread

| Bytes | Hold |
|---|---|
| 0 to 63 | The header, all zero while the Thread lives |
| 64 to 255 | Slots 1 to 3 |
| 256 | State: 0 Stopped, 1 Ready, 2 Running, and [seven for waiting](messages.md#one-waiting-place-per-thread) |
| 264 | Priority |
| 272, 280 | The next and the previous Thread in its [ring](#queues), stored like the links of a slot |
| 288 to 479 | 24 words of saved registers. On x86-64, the last two are the bases of `fs` and `gs` |
| 480 | The rest of its turn, in ticks of the clock |
| 488 to 551 | [What it waits for](messages.md#one-waiting-place-per-thread) |
| 552 | Its size: 0 for 2,048 bytes, 1 for 4,096. Written when the Thread is made, and never changed. `load_vectors` reads it here, because the queues and the owner name a Thread only by its address |
| 560 | The [share](processor-time.md#counting) that it uses, or 0 |
| 568 to 599 | The [request](processor-time.md#requests) that it works on |
| 600 | Its [ticket](#queues) while it is Ready, otherwise 0 |
| 608 | The number of its [group](#queues) plus 1 while it is Ready, otherwise 0 |
| 616 | Its [mark](#untrusted-programs): 1 if it is untrusted, otherwise 0 |
| 624 to 639 | Not used, all zero |
| 640 to the end | The [vector registers](#vector-registers), and zeros after them. The end is 2,048 or 4,096 |

A Thread made by retype starts as zeros, which means Stopped, with priority 0 and no capabilities. Its registers are not valid then. So `retype` and `boot_object` write its size, and the initial registers from the `RegisterFormat` below. Otherwise `start` without `set_registers` would load segment numbers of 0, and returning to the program would fault in the kernel. They also write the first settings for floating point: with all zeros, every inexact result would be a fault.

## Queues

There is one queue of Ready Threads for each of the 64 priorities. The code is in `queue.rs`.

**A queue consists of rings,** one for each **group** of Threads. A group is the Threads for which the [same share](processor-time.md#finding-the-next-thread) of the processor's time stands. Without shares, all Threads are in one group. In a ring, the last Thread's `next` is the first one, and the first one's `previous` is the last. So one word for each ring is enough to find both ends. The links are in the Threads. `ring.rs` changes them, also for the [rings of waiting Threads](messages.md#three-small-objects).

**A ticket says where a Thread is in the whole queue.** Joining at the back takes the next higher number, and joining at the front the next lower one. Both counters start at 2^63. So the tickets rise in each ring, and the Thread that runs next is the one with the lowest ticket among the first ones of the rings.

**Marks** say which rings are not empty: 129 bits for each priority, and one more bit for the whole queue. So the highest priority with a Ready Thread is found in one instruction. Whether a [covered](processor-time.md#finding-the-next-thread) one is there takes a look at the marks of each priority.

The current Thread is in no queue. When a Thread dies, `start_dying` takes it out of its queue, in the same step in which it leaves the derivation tree, and sets its state to Stopped. So no queue ever names a dying Thread.

`start`, `set_registers`, `set_priority`, `stop` and `attach` also work on Threads that other programs use. That needs no care: there is one processor, so every Thread except the current one is outside the kernel.

## Tables

A PageTable or AddressSpace is 8 KiB. Entry `i` is the 64-bit number at byte `8 × i`. Its **back link** is at byte `4,096 + 8 × i`: 0 if the entry is empty, the slot of the capability that is mapped there, stored like the links of a slot, or all ones if the entry was made at boot.

The capability for a mapped Page or PageTable stores the address of its entry in its third word, plus 1 if the processor reads this entry, or plus 2 if [an IOMMU does](iommu.md#tables-for-devices). So:

```text
slot 60: Page 0x5000, mapped at 0x8a018 ----> 0x8a018: 0x5000 + access bits
      ^                                       0x8b018: back link to slot 60
      '---------------------------------------'
```

| Operation | What it does to the links |
|---|---|
| `map_page`, `map_table` | Sets entry, back link and mapping |
| `unmap`, `delete` | Clears all three. For a PageTable, also those of everything mapped in it |
| `move` | Points the back link to the new slot |
| `copy` | Leaves the copy unmapped |
| The last capability for an AddressSpace is deleted | Clears the links of everything mapped in it |

**No recursion:** emptying a table does not finish or empty what is mapped in it. It has 512 entries, so this takes at most 512 short steps. That would make a `revoke` of many tables too long for one run. So `container::delete` and `empty_next_slot` report whether they emptied a table, and `revoke`, `retype` and `sweep` then use up 32 more steps of the `Budget`, or what is left of it.

**Boot's tables:** boot takes and clears 8 KiB for each table of the first program and fills only the entries. `boot_object` then walks through the program's half and writes the all-ones back links. No capability names the lower tables, so they are never finished. When the AddressSpace is finished, its all-ones entries are skipped.

**The kernel's half** has few entries: one for each 512 GiB of RAM, and one for the kernel itself. `Core` keeps a list of them and writes them into each new AddressSpace. So creating 256 AddressSpaces at once stays cheap.

**The processor writes to entries too.** It sets bits that say that an entry was used, at any moment, also while the kernel runs. So `mem.rs` gets `read_entry` and `write_entry`, which use atomic accesses. Every comparison ignores the bits in `set_by_processor`. An entry is empty if its back link is 0.

## Old translations

The processor remembers translations it has used (in its TLB), and also tables on the way to them. `kcore` sets a flag whenever it clears an entry, or finishes an AddressSpace. The kernel asks for it with `take_flush` before it returns to any program, and then loads the address space again. That forgets all translations, because the kernel uses neither global pages nor address space numbers (PCID). Filling an empty entry needs nothing, because the processor does not remember that an entry was empty.

**RAM is not reused before that.** The processor may write to a table it still remembers, to mark an entry as used. So a run of `retype` does not clear RAM while the flag is set. It ends with `Unfinished`, the kernel removes the old translations, and the next run continues. So whoever repeats an unfinished call must call `take_flush` in between, or a `retype` never gets further. Tests must do the same.

**The IOMMUs remember translations too,** and have [a flag of their own](iommu.md#what-an-iommu-may-still-remember). A `retype` waits for both.

## Vector registers

"Vector registers" here means all registers for floating point and vectors: x87, MMX, SSE, AVX and AVX-512. The kernel is built without them, so only programs change them. They stay in the processor until another Thread runs.

**`kcore` remembers their owner,** the Thread whose values the processor holds, or none. It decides what happens, and never learns what the bytes mean:

| Event | What `kcore` does |
|---|---|
| The current Thread is the owner | Nothing. So a call that returns to the same Thread costs nothing extra |
| Another Thread is current | Lets the kernel save the owner's values, then load those of the current one, which is the owner now |
| No Thread can run | Nothing. The owner stays, and can be the next one to run |
| The owner starts to die | Forgets it. Its values are lost, and nothing is written into it |
| `set_registers` for the owner | Forgets it, and writes the first values into the Thread |

The kernel never waits for the first use of such a register to exchange them. Processors can calculate with values that they must not use yet, and leak them. That flaw is known as LazyFP.

**The exchange,** in `kernel`, uses one buffer at a multiple of 64 in the kernel's own variables:

1. `vectors_to_save` names the size of the owner, if it is not the current Thread. The kernel saves the registers into the buffer with `xsave`, and `save_vectors` copies them into the owner.
2. `load_vectors` copies those of the current Thread into the buffer, and returns its size. The kernel loads them with `xrstor`, and then sets `XCR0` to what this size allows.

`XCR0` is the register that says which of these registers exist for a program. Setting it is slow in a virtual machine, so the kernel does it only if the value changes. **After a Thread of 4,096 bytes, `XCR0` allows everything while the next one is loaded.** The saved values of a small Thread say nothing about AVX-512, and `xrstor` then clears those registers. So nothing is left of the Thread before. From then on, no small Thread can change them. So between two small Threads, `XCR0` stays as it is.

| Processor | Saves with | `XCR0` for 2,048 bytes | For 4,096 bytes |
|---|---|---|---|
| Without XSAVE or AVX | `fxsave`, 512 bytes | Does not exist | Not possible |
| With AVX | `xsave`, 832 bytes | x87, SSE, AVX | Not possible |
| With AVX-512 | `xsave`, about 2,700 bytes | x87, SSE, AVX | Also AVX-512 |

Processors place the parts of AVX-512 differently, so the kernel asks `cpuid` for the position and size of each one. If the last one ends after 3,456 bytes, which is what a Thread of 4,096 bytes has room for, the kernel does without AVX-512.

**AMD's x87 addresses.** Processors of AMD do not save the record of the last x87 instruction (its opcode, its address and that of its data), unless it has caused a fault. Older ones leave the old bytes in the buffer and in the processor. The kernel therefore clears the bytes 6 to 23 of the buffer before it saves. Before it loads, it sets the record in the processor to 0 with `fninit`. Otherwise a Thread could see where another one has calculated. The kernel does this on every processor, because it costs little.

**`fninit` is not enough** for a new Thread. It marks the x87 registers as empty but leaves their old values, which MMX instructions can read. So the first values of a new Thread are loaded from its RAM like any others. There, zeros mean "empty and 0" to `xrstor` and `fxrstor`. Only the control word and `mxcsr` are not 0.

**The bases of `fs` and `gs`** are ordinary words of a Thread. The kernel reads them at every entry. It writes them in step 8, after it has cleared `fs` and `gs`: on some processors that sets the base to 0, and on others it leaves the one of the Thread before. A processor without the instructions for that is reported at boot, and the words stay 0. The kernel itself uses neither `fs` nor `gs`.

**Setting it up,** in `cpu.rs`: `cr0` keeps `MP` and `NE`, and loses `TS`, which made every use a fault. `cr4` gets `OSFXSR`, `OSXMMEXCPT`, and where it exists `FSGSBASE`. It gets `OSXSAVE` only if the processor has both XSAVE and AVX, so that `cpuid` tells programs the truth. `EFER` loses `FFXSR`, a setting of AMD with which `fxsave` leaves out the registers of SSE. The bases of `fs` and `gs` become 0, whatever the firmware has left there. `vectors.rs` then asks for the positions and sets `XCR0`, and the kernel reports what programs can use.

**Programs** are built for `x86_64-unknown-linux-gnu`, without the standard library and with a linker script of their own. The target `x86_64-unknown-none`, which the kernel stays on, cannot use SSE.

## Untrusted programs

[Untrusted programs](../spec/untrusted-programs.md) says what the processor must forget, and when. This section says which part of the code decides that.

**`kcore` keeps the mark** in the Thread. `distrust` writes it, and `start` and `attach` copy it from the current Thread. Nothing else writes there, and retype clears the RAM of a new Thread. So a new one at the same address has no mark.

**`kcore` also remembers which Thread ran last.** The kernel calls `protect_next` once after `schedule` has chosen, and gets two answers:

| Field | True if | What the kernel does |
|---|---|---|
| `forget` | The Thread is marked, and it was not the last one that ran | Lets the processor forget its guesses before the program runs |
| `is_marked` | The Thread is marked | Notes it for the next entry, and for each return |

`start_dying` forgets the last Thread if that is the one that dies, like the owner of the vector registers. Otherwise a new Thread at the same address would count as the same one. While the processor sleeps, no Thread is current. Then `protect_next` changes nothing.

**Example:** Threads 20 and 21 are marked, and 5 is not. They run in the order 5, 20, 20, 5, 20, 21. `forget` is true for the first 20, for the one after 5, and for 21.

### Entry and return

The assembly code in `entry.rs` does the work. It reads the first four of these variables, which are in `protection.rs`. It never looks at the Thread: that can be stopped or dead when the kernel is entered next.

| Variable | Set | Says |
|---|---|---|
| `IS_MARKED` | In `choose` | A marked Thread runs |
| `FORGETS` | In `choose`, cleared after use | The processor must forget before this return |
| `CLEARS` | In `choose` | Each return to this Thread clears the buffers |
| `NEEDS_CALLS` | At boot | 32 calls follow each forgetting |
| `HAS_BUFFERS` | At boot | `choose` sets `CLEARS` for a marked Thread |

**At every entry:**

1. Save the registers, and clear the flags and all general registers.
2. If `IS_MARKED`: write 1 to MSR 49H, then make the 32 calls if this processor needs them.
3. `lfence`, for all programs. The processor can guess wrongly that step 2 is not needed, and work ahead without it. Nothing after `lfence` starts before that guess has been checked.
4. The first `call` to Rust code. Before this, there is no `ret`, and no jump to an address from a register or from RAM.

**At every return:**

1. If `FORGETS`: clear it, and forget in the same way. This is not done in Rust, because its returns and jumps would come after it, and the processor would learn them.
2. Load the program's registers.
3. If `CLEARS`: `verw` with a selector in RAM that nobody can write to.
4. `iretq`. It waits for all jumps before it, so no `lfence` is needed for a wrong guess in steps 1 and 3.

`verw` changes the flags, and `iretq` loads those of the program. The test in step 3 compares a byte in RAM with 0, because no register is free any more.

**`choose` clears `IS_MARKED` and `CLEARS` first.** An interrupt that wakes the kernel uses the same code. Then it does not forget: no program has run since the last entry. The debug calls and that interrupt return without `choose`, so the variables stay right for the Thread that goes on.

An `int3` stands after each jump that ends a piece of this code, so that the processor does not work ahead into what follows.

**Example:** program 20 is marked and calls the file server, which is not.

| Step | `IS_MARKED` before | What happens | `FORGETS` | `CLEARS` |
|---|---|---|---|---|
| 20 calls | Yes | Forget at the entry. `choose` takes the server | No | No |
| The server answers | No | Nothing at the entry. `choose` takes 20 | Yes | Yes |
| Return to 20 | | Forget, load the registers, clear the buffers | Cleared | Stays |

In kernels for tests, the same code counts both for `debug_forgotten`.

### Which processors are good enough

`processor.rs` decides whether `distrust` can succeed at all, from the numbers that the kernel reads at boot. `Facts` holds them as they are. `protection` returns either what the kernel must do, or the first reason why it cannot protect others:

| Field of `Protection` | True on |
|---|---|
| `clears_buffers` | Every processor that does not say that it has none of the flaws TSA (AMD), MDS, TAA, RFDS and "MMIO stale data" (Intel) |
| `needs_calls` | Processors of AMD before Zen 4, where forgetting leaves the guesses about returns. Also those of Intel that do not say that they never use an old one (`PBRSB_NO`) |

`settings` returns what the kernel switches on for all programs. `has_capabilities` and `has_version` say which registers it may read for `Facts`: reading one that is missing would stop the kernel.

**The rule is strict.** A processor of Intel that has no flaw, but was made before Intel gave that flaw a bit, is refused until newer microcode sets the bit. One flaw is left out, because no bit says that a processor is free of it: SRBDS, with which a program can learn random numbers that another one got from `rdrand`.

### Numbers that choose a place

A program names calls, slots, shares and interrupts by number. The kernel checks each number, but the processor can guess that the check succeeds, and read behind the end of a table meanwhile. So `limit` in `mem.rs` turns a number that is too large into 0, without a jump. It comes after the check, in the functions that make a checked number: `Interrupt::new`, `Priority::new`, `slot_in` for slots, `Number::new` for shares, `carry_out` for the number of the call, and `ObjectType::new` for the `type` of `retype`.

**One gap is left:** the compiler can make several tables of places in the code from the numbers of the calls. After a wrong guess, a call can then take a place up to 33 entries beside one of them. These are constants of the kernel, so the program can choose among a few of them, but never what is in them.

It is written in assembly. The compiler knows that the number is small enough after the check, and would remove the same steps in Rust. The place of a device needs no `limit`: the core compares it with those of the connected devices, and the tables of the IOMMUs have an entry for each of the 65,536 places.

## Types and signatures

```rust,ignore
// kcore::machine
/// How many words of registers a Thread holds.
pub const REGISTERS: usize = 24;
/// The first address that programs cannot use.
pub const PROGRAM_END: u64 = 0x7fff_ffff_f000;

/// What the processor wants its tables and registers to look like.
#[derive(Clone, Copy)]
pub struct Machine {
    pub tables: TableFormat,
    /// How the entries look that an IOMMU reads.
    pub device_tables: DeviceFormat,
    pub registers: RegisterFormat,
    /// How often the kernel's clock ticks in one second: from 10,000 to 10,000 million.
    pub ticks_per_second: u64,
    /// The length of a turn, in ticks of this clock.
    pub turn: u64,
}

/// The bits of page table entries besides the address, which uses bits 12 to 51.
#[derive(Clone, Copy)]
pub struct TableFormat {
    /// For an entry that leads to a PageTable.
    pub table: u64,
    /// For an entry that maps a Page: readable, plus 1 for writable, plus 2 for
    /// executable.
    pub pages: [u64; 4],
    /// Bits that the processor sets by itself.
    pub set_by_processor: u64,
    /// The entries for the kernel that every AddressSpace gets: position, from
    /// 256 to 511, and value. A value of 0 marks an unused place in this list.
    pub kernel: [(usize, u64); 8],
}

/// Where the kernel puts which register.
#[derive(Clone, Copy)]
pub struct RegisterFormat {
    /// The registers of a new Thread.
    pub initial: [u64; REGISTERS],
    /// Positions of the next instruction, the stack pointer, and the number of
    /// a call, which also takes its result.
    pub instruction: usize, pub stack: usize, pub number: usize,
    /// Positions of the five arguments. The first is also the argument of
    /// `set_registers`.
    pub arguments: [usize; 5],
    /// The length of the instruction that makes a call.
    pub call_length: u64,
}

/// How the processor saves its vector registers.
#[derive(Clone, Copy)]
pub struct VectorFormat {
    /// How many bytes they take in a Thread of 2,048 bytes, and in one of 4,096. The
    /// second is 0 if there are no such Threads. Both are multiples of 8.
    pub small: usize, pub large: usize,
    /// The first values: words that are not 0, by their position.
    pub initial: [(usize, u64); 2],
}
// `Machine` gets the field `vectors: VectorFormat`.

// kcore::cap
/// Whether a Thread has 2,048 or 4,096 bytes.
pub enum ThreadSize { Small, Large }
pub enum Cap {
    // ...
    Thread { object: PhysAddr, size: ThreadSize },
    PageTable { object: PhysAddr, mapped: Option<Mapping> },
    AddressSpace { object: PhysAddr },
    DeviceSpace { object: PhysAddr },
    Page { object: PhysAddr, rights: Rights, device: bool, mapped: Option<Mapping> },
}
/// Where a capability is mapped, and who reads the entry there.
pub struct Mapping { pub entry: PhysAddr, pub reader: Reader }
pub enum Reader { Processor, Iommu }

// kcore::thread
pub struct Priority(/* 0 to 63 */);
impl Priority { pub const HIGHEST: Self; pub fn new(raw: u64) -> Result<Self, Error>; pub const fn get(self) -> u64; }
pub enum State { Stopped, Ready, Running }

// kcore::ops
impl Core {
    /// Now also takes the formats. Stops the kernel if a position in them is out
    /// of range.
    pub fn new(mem: Window, root: PhysAddr, machine: Machine) -> Self;
    /// Boot only. Gives a Thread this priority and starts it. The kernel calls
    /// `attach` and `set_registers` before, and `schedule` after. Replaces
    /// `set_current`.
    pub fn boot_start(&mut self, thread: SlotAddr, priority: Priority) -> Result<(), Error>;

    // The calls, on slots that were looked up already.
    /// `access` includes Read: `calls` checks that, and that no bit is unknown.
    pub fn map_page(&mut self, page: SlotAddr, space: SlotAddr, address: ProgramAddr, access: Rights) -> Result<(), Error>;
    pub fn map_table(&mut self, table: SlotAddr, space: SlotAddr, address: ProgramAddr) -> Result<(), Error>;
    pub fn unmap(&mut self, slot: SlotAddr) -> Result<(), Error>;
    pub fn attach(&mut self, thread: SlotAddr, index: u64, source: SlotAddr) -> Result<(), Error>;
    pub fn set_registers(&mut self, thread: SlotAddr, entry: ProgramAddr, stack: u64, argument: u64) -> Result<(), Error>;
    /// Does not compare with the caller's priority: `calls` does that.
    pub fn set_priority(&mut self, thread: SlotAddr, priority: Priority) -> Result<(), Error>;
    pub fn start(&mut self, thread: SlotAddr) -> Result<(), Error>;
    pub fn stop(&mut self, thread: SlotAddr) -> Result<(), Error>;
    /// Marks a Stopped Thread as untrusted.
    pub fn distrust(&mut self, thread: SlotAddr) -> Result<(), Error>;
    pub fn yield_now(&mut self);

    // For the kernel, on every entry.
    /// Stores the registers in the current Thread. Does nothing without one.
    pub fn save_registers(&mut self, registers: &[u64; REGISTERS]);
    /// Says what the kernel must do to protect others from the current Thread.
    pub fn protect_next(&mut self) -> Protect;
    /// It is `now`, in ticks since boot. The current Thread pays for the time since the
    /// last call, and at least 1. Without one, nobody pays. Only subtracts. Then signals
    /// for a time that is over, see "The timer" in "Devices".
    pub fn advance(&mut self, now: u64);
    /// Returns the time of the last `advance`.
    pub const fn now(&self) -> u64;
    /// Returns when the kernel must look at the time again at the latest: at the end of
    /// the current Thread's turn, or when the time of `set_timer` is over, whichever comes
    /// first. `None` if there is neither.
    pub fn deadline(&self) -> Option<u64>;
    // `fault`: see "Messages".
    /// Chooses who runs now, and makes it the current Thread. The one that is
    /// current stays, unless a Thread with a higher priority is Ready.
    pub fn schedule(&mut self) -> Option<PhysAddr>;
    /// Returns the registers of the current Thread.
    pub fn registers(&self) -> Option<[u64; REGISTERS]>;
    /// Returns the top table of the current Thread, if it has an address space.
    pub fn top_table(&self) -> Option<PhysAddr>;
    /// Reports whether old translations must go, and forgets it.
    pub fn take_flush(&mut self) -> bool;
    /// Returns the size of the Thread whose vector registers the processor holds, if
    /// that is not the current one. The kernel must then save them.
    pub fn vectors_to_save(&self) -> Option<ThreadSize>;
    /// Stores the saved vector registers in their owner, and forgets it. Does nothing
    /// without one. Later bytes of the buffer are ignored.
    pub fn save_vectors(&mut self, buffer: &[u8; VECTOR_BYTES]);
    /// Copies the vector registers of the current Thread to the start of the buffer,
    /// and makes it their owner. Returns `None` if it is the owner already, or if there
    /// is no current Thread. Call `save_vectors` before: with another owner, this stops
    /// the kernel.
    pub fn load_vectors(&mut self, buffer: &mut [u8; VECTOR_BYTES]) -> Option<ThreadSize>;
}
pub enum BootObject { Thread, AddressSpace }

// kcore::clock
/// The time since boot, and the moment at which the timer fires.
pub struct Clock { /* ... */ }
impl Clock {
    /// The clock is a steady counter, which shows `shown` now.
    pub fn with_counter(per_second: u64, timer_per_second: u64, shown: u64) -> Self;
    /// The clock is the timer, which does not run yet.
    pub fn with_timer(per_second: u64) -> Self;
    /// Returns the time, if the counter or the timer shows this now.
    pub fn read(&mut self, shown: u64) -> u64;
    /// The timer's interrupt has arrived.
    pub const fn fired(&mut self);
    /// Whether the timer can stay as it is.
    pub fn is_set_for(&self, deadline: Option<u64>) -> bool;
    /// Returns the number from which the timer must count down now.
    pub fn set(&mut self, deadline: Option<u64>) -> u32;
}

// kcore::calls
/// Handles the call whose registers are saved in the current Thread, and puts the
/// result there. Prepares the call to be repeated if it is not finished.
pub fn handle(core: &mut Core, budget: &mut Budget);
```

`calls::call` gets the new numbers. Its outcome `CallerDied` becomes `NotCurrent`, because `stop` and `yield` also leave no current Thread. `handle` is built on it:

1. Read the call's number and arguments from the current Thread.
2. Store the result 0. A Thread that stops itself is not current any more afterwards, but must find a result when it is started again.
3. Make the call.
4. If it returned an error, store that. The caller is still current then, because a call that fails changes nothing. The two exceptions, `retype` and `revoke`, can kill the caller, and then the outcome is `NotCurrent`.
5. If it must be repeated, store the number again and move the instruction address back.

| File | Holds |
|---|---|
| `machine.rs` | The formats, `REGISTERS`, `PROGRAM_END` |
| `thread.rs` | The fields of a Thread, choosing the next Thread, and who pays for the time |
| `queue.rs` | The queues of Ready Threads |
| `ring.rs` | The rings, of which all queues consist |
| `clock.rs` | What time it is, and whether the timer has to be set. `clock.rs` in `kernel` reads the clock and sets the timer |
| `paging.rs` | Walking down the tables, mapping, unmapping, finishing a table |

## The clock

The kernel looks at its clock once at each entry. There are two kinds of clock, and the line about the clock that the kernel prints at boot says which one it uses:

| Clock | Used if | To read it | To set the timer |
|---|---|---|---|
| The counter that `rdtsc` reads | `cpuid` promises that it is steady ("invariant TSC") | One instruction | One access to the timer |
| The timer itself, which counts down | Otherwise. The counter could then change its speed or stand still | One access to the timer | Two: read it, and set it |

**An access to the timer is slow in a virtual machine:** each is a trip to the host, of about 7,000 cycles. A call with its answer has two entries, so it needs no access with a steady counter, and two without one. From time to time the timer is set too, as described below.

**The time never goes back.** It starts near 0 at boot, and each look adds what has passed since the last one. If the counter jumps back, for example when a computer wakes up, that one look adds nothing, and the next one goes on from there. If the time stood still until the counter has caught up, no turn would end meanwhile.

**If the timer is the clock, it must always run,** also while the processor sleeps. Once it has reached 0, time stands still until the kernel looks. That happens at once if a program runs. If the kernel works at that moment, the rest of this step is lost, and nobody pays for it. So time can only pass too slowly, and never too fast.

## The timer

The kernel uses the timer in the processor's own interrupt controller (APIC), through its x2APIC registers. It counts down and fires once. A repeating timer could fire again before the program had executed anything.

**The deadline** is the moment at which the kernel must look at the time again: the end of the turn of the Thread that runs, or the end of the time that a program has asked for with [`set_timer`](devices.md#the-timer), whichever comes first.

**The kernel sets the timer only if it would fire too late.** It remembers for which moment it has set the timer. If that is not after the deadline, the timer stays as it is. When it then fires too early, the kernel looks, finds nothing to do, and sets it for the deadline.

**Example:** A and B have 10 ms and 8 ms left of their turns, and call each other all the time. Each uses half of the time.

| Time | What happens | Deadline | Timer fires at |
|---|---|---|---|
| 0 ms | A runs, and the timer is set | 10 ms | 10 ms |
| 0.01 ms | A calls B. The timer would fire too late, so it is set | 8.01 ms | 8.01 ms |
| 0.02 ms | B answers. A has 9.99 ms left | 10.01 ms | Still 8.01 ms |
| 0.03 ms | A calls B, which has 7.99 ms left | 8.02 ms | Still 8.01 ms |
| ... | About 800 changes, without an access to set the timer | | |
| 8.01 ms | The timer fires while B runs, which has 4 ms left | 12.01 ms | 12.01 ms |

What is left halves each time: the next early interrupts come after 4 ms, 2 ms and 1 ms. So there are about ten of them before the turn of B ends.

**Why no timer is missed.** A missed one would let a program run for ever, and the computer would freeze. Before a program runs and before the processor sleeps, one of these is always true: the timer counts down and fires at the deadline or before, or its interrupt waits already and arrives at once. These are the cases that could break this:

| Case | Why it does no harm |
|---|---|
| The timer fires while the kernel runs | Interrupts are off, so the interrupt waits. It arrives as soon as the program runs. The program may not even execute one instruction, but it pays for at least 1 tick |
| The kernel has set the timer again while an old interrupt waits | When that arrives, the kernel takes the timer as not set, and sets it once more |
| It fires exactly at the deadline, or the deadline has passed already | A turn whose end is reached is over. The timer never gets the number 0, which would stop it, but at least 1 |
| It was set for a Thread that does not run any more | It fires early, or is still early enough for the next one |
| The deadline moves earlier, because another Thread runs | The kernel compares before each return to a program, whoever runs |
| The processor sleeps | No turn can end then, but the time of a program can. So the kernel compares also before it sleeps. If the timer fires meanwhile, the kernel remembers that, and compares again |
| A program asks for a time that ends before the turn | The call is an entry like any other, so the kernel compares before it returns to a program |
| The time until the deadline does not fit into 32 bits | The timer is set for one second at most. The kernel then looks and sets it again |
| The counter jumps | The timer does not depend on it, so it still fires. After a jump back, the kernel sets it again, and after a jump forward the turn ends early |
| The time for which the timer was set has passed, but no interrupt has arrived | The kernel does not rely on it, and sets it again at the next entry |

**A timer that is a little too fast** fires before the deadline, because its speed is measured. The kernel then sets it for what is left, which is less each time. The number is rounded up, because otherwise it would fire a tick too early again and again. A timer that is too slow makes a turn longer by the same part.

The kernel does not use the way in which the timer waits for a value of the counter ("TSC deadline"): the laptop on which locOS is developed has a processor of AMD, which does not offer it.

**Measuring the speeds.** If the processor reports the frequency (CPUID leaf 0x15), the kernel uses that. Otherwise it measures 10 ms with the old PC timer (PIT), whose speed is fixed, three times, and takes the middle result. If something outside the kernel holds up the processor, a result can be too large or too small. Some computers have the PIT switched off, so the kernel gives up with an error if it does not count.

**Turning the controller on**, in this order, because the processor refuses or ignores other orders:

1. Stop with an error if the processor has no x2APIC.
2. In `IA32_APIC_BASE`, set the bit that enables the APIC, and only then the one for x2APIC. Keep all other bits.
3. Set the bit that enables it in software, together with the number of the spurious interrupt, 255.
4. Set the task priority to `0x10`. That lets the timer through, but no interrupt with a number below 32, which would look like a fault.
5. Mask all local interrupt sources, the one for errors first.
6. Acknowledge interrupts that the firmware left unfinished, because they block others.
7. Set up the timer.

The old interrupt controller (PIC) is moved to the numbers 32 to 47, away from those of faults, and then masked. The timer uses number 48. All 256 numbers get a handler, so that an unexpected interrupt is not mistaken for a fault of the running Thread. The debug registers are cleared, so that no old breakpoint can hit in the kernel.

Programs can use the handler for breakpoints (3) with the instruction `int3`. For every other number, `int` is fault 13.
