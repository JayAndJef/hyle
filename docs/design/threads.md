# Design: threads and address spaces

This page says how the kernel does what [Threads](../spec/threads.md) and [Address spaces](../spec/address-spaces.md) specify: where it keeps what, and which part of the code decides.

## Who does what

`kcore` decides which Thread runs and what is mapped, and writes both into its objects. `kernel` moves registers between the processor and the current Thread, loads the address space that `kcore` names, and removes old translations when `kcore` says so. `kcore` never learns what the registers mean.

## Every entry into the kernel

1. The assembly code saves the program's registers on the kernel stack.
2. The kernel copies them into the current Thread: `save_registers`. If the instruction address is not one that programs can have, it stores one that is never mapped instead. `iretq` would fault in the kernel otherwise.
3. It tells `kcore` how much time has passed since the program ran last: `charge`. This only subtracts from the turn. It comes before the next step, because a Thread that starts to wait there would get its time for nothing.
4. It handles the cause, as the table below says. Whenever a whole turn of 10 ms has passed since the last time, it then calls `sweep` for one budget of steps. This cannot be left to the timer: it never fires if every Thread gives up its turn early.
5. It asks who runs now: `schedule`. This also ends the turn of a Thread that has used it up. Without an answer, the kernel calls `sweep` until there is one, because that can wake a Thread. If nothing is left to empty, it [waits for an interrupt](devices.md#waiting-for-interrupts), or stops if none is connected.
6. It exchanges the [vector registers](#vector-registers), if another Thread runs now than the one they belong to. Then it gets the Thread's address space, and then always calls `take_flush`. If the answer is yes, or if another address space is loaded, it loads the Thread's. Nothing may use the `Core` between the question and the loading.
7. It sets the timer to the rest of the Thread's turn, unless it already shows that. The time that the kernel has taken since step 3 is kept and charged at the next entry. Otherwise two Threads that only wake each other would get most of their time for nothing.
8. It clears `ds`, `es`, `fs` and `gs`, sets the bases of the last two to those of the Thread, copies the Thread's registers to the stack, and returns to the program.

| Cause | From a program | From the kernel |
|---|---|---|
| System call | `calls::handle` | Cannot happen |
| Non-maskable interrupt, double fault, machine check | Report and stop the computer | The same |
| Any other fault, also a debug exception | `fault`, which [tells a handler](messages.md#faults) or stops the Thread. The kernel reports it if nobody is told | Report and stop the computer |
| Timer | Acknowledge | Only [while the kernel sleeps](devices.md#waiting-for-interrupts), and then handled as if from a program. At any other time interrupts are off, so the kernel reports it and stops the computer |
| A device's interrupt | [`interrupt`](devices.md#what-to-do-with-an-interrupt), then acknowledge | The same |
| Spurious interrupt of the controller | Acknowledge only if it was a real one | The same |
| Any other interrupt | Acknowledge, and report in debug builds | The same |

An entry from the kernel itself never saves registers into a Thread and never touches `Core`, which may be in use. The two debug calls do not reach step 2 either: they answer at once and return. Before that, they put back the bases of `fs` and `gs`, which some processors clear together with the segments.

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
| 272, 280 | The next and the previous Thread in the queue, stored like the links of a slot |
| 288 to 479 | 24 words of saved registers. On x86-64, the last two are the bases of `fs` and `gs` |
| 480 | The rest of its turn, in units of the timer |
| 488 to 551 | [What it waits for](messages.md#one-waiting-place-per-thread) |
| 552 | Its size: 0 for 2,048 bytes, 1 for 4,096. Written when the Thread is made, and never changed. `load_vectors` reads it here, because the queues and the owner name a Thread only by its address |
| 560 to 575 | Not used, all zero |
| 576 to the end | The [vector registers](#vector-registers), and zeros after them. The end is 2,048 or 4,096 |

A Thread made by retype starts as zeros, which means Stopped, with priority 0 and no capabilities. Its registers are not valid then. So `retype` and `boot_object` write its size, and the initial registers from the `RegisterFormat` below. Otherwise `start` without `set_registers` would load segment numbers of 0, and returning to the program would fault in the kernel. They also write the first settings for floating point: with all zeros, every inexact result would be a fault.

## Queues

`Core` holds the first and last Thread of each of the 64 queues, and one 64-bit number with a bit for each queue that is not empty. The highest set bit is found in one instruction. The links are in the Threads, so queues need no RAM of their own.

The current Thread is in no queue. When a Thread dies, `start_dying` takes it out of its queue, in the same step in which it leaves the derivation tree, and sets its state to Stopped. So no queue ever names a dying Thread.

`start`, `set_registers`, `set_priority`, `stop` and `attach` also work on Threads that other programs use. That needs no care: there is one processor, so every Thread except the current one is outside the kernel.

## Tables

A PageTable or AddressSpace is 8 KiB. Entry `i` is the 64-bit number at byte `8 × i`. Its **back link** is at byte `4,096 + 8 × i`: 0 if the entry is empty, the slot of the capability that is mapped there, stored like the links of a slot, or all ones if the entry was made at boot.

The capability for a mapped Page or PageTable stores the address of its entry in its third word, plus 1. So:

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

`XCR0` is the register that says which of these registers exist for a program. Setting it is slow in a virtual machine, so the kernel does it only if the value changes. **While loading, `XCR0` allows everything.** The saved values of a small Thread say nothing about AVX-512, and `xrstor` then clears those registers. So nothing is left of the Thread before.

| Processor | Saves with | `XCR0` for 2,048 bytes | For 4,096 bytes |
|---|---|---|---|
| Without XSAVE or AVX | `fxsave`, 512 bytes | Does not exist | Not possible |
| With AVX | `xsave`, 832 bytes | x87, SSE, AVX | Not possible |
| With AVX-512 | `xsave`, about 2,700 bytes | x87, SSE, AVX | Also AVX-512 |

Processors place the parts of AVX-512 differently, so the kernel asks `cpuid` for the position and size of each one. If the last one ends after 3,520 bytes, which is what a Thread of 4,096 bytes has room for, the kernel does without AVX-512.

**AMD's x87 addresses.** Processors of AMD do not save the record of the last x87 instruction (its opcode, its address and that of its data), unless it has caused a fault. Older ones leave the old bytes in the buffer and in the processor. The kernel therefore clears the bytes 6 to 23 of the buffer before it saves. Before it loads, it sets the record in the processor to 0 with `fninit`. Otherwise a Thread could see where another one has calculated. The kernel does this on every processor, because it costs little.

**`fninit` is not enough** for a new Thread. It marks the x87 registers as empty but leaves their old values, which MMX instructions can read. So the first values of a new Thread are loaded from its RAM like any others. There, zeros mean "empty and 0" to `xrstor` and `fxrstor`. Only the control word and `mxcsr` are not 0.

**The bases of `fs` and `gs`** are ordinary words of a Thread. The kernel reads them at every entry. It writes them in step 8, after it has cleared `fs` and `gs`: on some processors that sets the base to 0, and on others it leaves the one of the Thread before. A processor without the instructions for that is reported at boot, and the words stay 0. The kernel itself uses neither `fs` nor `gs`.

**Setting it up,** in `cpu.rs`: `cr0` keeps `MP` and `NE`, and loses `TS`, which made every use a fault. `cr4` gets `OSFXSR`, `OSXMMEXCPT`, and where it exists `FSGSBASE`. It gets `OSXSAVE` only if the processor has both XSAVE and AVX, so that `cpuid` tells programs the truth. `EFER` loses `FFXSR`, a setting of AMD with which `fxsave` leaves out the registers of SSE. The bases of `fs` and `gs` become 0, whatever the firmware has left there. `vectors.rs` then asks for the positions and sets `XCR0`, and the kernel reports what programs can use.

**Programs** are built for `x86_64-unknown-linux-gnu`, without the standard library and with a linker script of their own. The target `x86_64-unknown-none`, which the kernel stays on, cannot use SSE.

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
    pub registers: RegisterFormat,
    /// The length of a turn, in units of the timer.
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
    PageTable { object: PhysAddr, mapped: Option<PhysAddr> },
    AddressSpace { object: PhysAddr },
    Page { object: PhysAddr, rights: Rights, device: bool, mapped: Option<PhysAddr> },
}

// kcore::thread
pub struct Priority(/* 0 to 63 */);
impl Priority { pub const HIGHEST: Self; pub const fn new(raw: u64) -> Result<Self, Error>; pub const fn get(self) -> u64; }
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
    pub fn yield_now(&mut self);

    // For the kernel, on every entry.
    /// Stores the registers in the current Thread. Does nothing without one.
    pub fn save_registers(&mut self, registers: &[u64; REGISTERS]);
    /// The current Thread has used this much time, and at least 1. Only subtracts.
    pub fn charge(&mut self, used: u64);
    /// Returns the rest of the current Thread's turn. It can be 0 only between
    /// `charge` and `schedule`.
    pub fn time_left(&self) -> Option<u64>;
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
| `thread.rs` | The fields of a Thread, the queues, choosing the next Thread |
| `paging.rs` | Walking down the tables, mapping, unmapping, finishing a table |

## The timer

The kernel uses the timer in the processor's own interrupt controller (APIC), through its x2APIC registers. It fires once, when the turn of the running Thread is over. A repeating timer could fire again before the program had executed anything.

The kernel remembers what the timer showed when it last looked. Step 3 charges the difference. If the same Thread continues, the timer is left alone, so that no fraction of a unit is lost in each of many short calls. When another Thread runs, it is set again. An interrupt that was already waiting can then arrive early. That is harmless: hardly any time has passed, so the Thread continues.

**Measuring its speed.** If the processor reports the frequency (CPUID leaf 0x15), the kernel uses that. Otherwise it measures 10 ms with the old PC timer (PIT), whose speed is fixed, three times, and takes the middle result. If something outside the kernel holds up the processor, a result can be too large or too small. Some computers have the PIT switched off, so the kernel gives up with an error if it does not count.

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
