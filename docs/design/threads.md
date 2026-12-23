# Design: threads and address spaces

This page says how the kernel does what [Threads](../spec/threads.md) and [Address spaces](../spec/address-spaces.md) specify: where it keeps what, and which part of the code decides.

**Status:** design for milestone M3. No code yet.

## Who does what

`kcore` decides which Thread runs and what is mapped, and writes both into its objects. `kernel` moves registers between the processor and the current Thread, loads the address space that `kcore` names, and removes old translations when `kcore` says so. `kcore` never learns what the registers mean.

## Every entry into the kernel

1. The assembly code saves the program's registers on the kernel stack.
2. The kernel copies them into the current Thread: `save_registers`.
3. It handles the cause: a system call, a fault or the timer.
4. It asks who runs now: `schedule`. Without an answer, it reports that no Thread is left and stops.
5. It loads that Thread's address space, if it is not the loaded one or `take_flush` says that old translations must go.
6. It copies the Thread's registers to the stack and returns to the program.

Between steps 2 and 6 the Thread's object holds the truth. So stopping, killing or restarting the current Thread needs no special case. The cost is copying 176 bytes twice.

**The loaded address space can die** in step 3. The kernel then still runs on its table, and `kcore` marks its RAM as dead. This is harmless until the RAM is used for something else, because the kernel's half is still in place. Step 5 loads the kernel's own table if the next Thread has no address space, so the dead one is never loaded when the kernel leaves step 5.

## Restarting a call

When `retype` or `revoke` uses up its steps, `kcore` moves the saved instruction address back by the length of `syscall`, which is 2 bytes, and leaves the call's number in place. The program then makes the same call again by itself, after any waiting interrupt. The kernel keeps no record of unfinished calls.

## A Thread's 2,048 bytes

| Bytes | Hold |
|---|---|
| 0 to 63 | The header, all zero while the Thread lives |
| 64 to 255 | Slots 1 to 3 |
| 256 | State: 0 Stopped, 1 Ready, 2 Running |
| 264 | Priority |
| 272, 280 | The next and the previous Thread in the queue, stored like the links of a slot |
| 288 to 479 | 24 words of saved registers. x86-64 uses 22 |
| 480 to 2,047 | Not used, all zero |

A Thread made by retype is all zero, which means Stopped, with priority 0 and no capabilities. Its registers are not valid then. So `retype` writes the initial ones from the `RegisterFormat` below. Otherwise `start` without `set_registers` would load segment numbers of 0, and returning to the program would fault in the kernel.

## Queues

`Core` holds the first and last Thread of each of the 64 queues, and one 64-bit number with a bit for each queue that is not empty. The highest set bit is found in one instruction. The links are in the Threads, so queues need no RAM of their own.

The current Thread is in no queue. When a Thread dies, `start_dying` takes it out of its queue, in the same step in which it leaves the derivation tree. So no queue ever names a dying Thread.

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
| `unmap`, `delete` | Clears all three |
| `move` | Points the back link to the new slot |
| `copy` | Leaves the copy unmapped |
| A table is finished | For each back link, clears the mapping of that capability |

**No recursion:** finishing a table does not finish what is mapped in it. A PageTable has 512 entries, so finishing one takes at most 512 short steps. That would make a `revoke` of many tables too long for one run, so finishing a table uses up 32 steps of the `Budget`, or what is left of it.

**Boot's tables:** boot makes the first program's PageTables by hand, with the same 8 KiB layout. No capability names them, so they are never finished.

## Old translations

The processor remembers translations it has used (in its TLB), and also tables on the way to them. `kcore` sets a flag whenever it clears an entry, or finishes an AddressSpace. The kernel asks for it with `take_flush` before it returns to any program, and then loads the address space again, which forgets all translations of programs. Filling an empty entry needs nothing, because the processor does not remember that an entry was empty.

**RAM is not reused before that.** The processor may write to a table it still remembers, to mark an entry as used. So a run of `retype` does not clear RAM while the flag is set. It ends with `Unfinished`, the kernel removes the old translations, and the next run continues.

## Types and signatures

```rust,ignore
// kcore::machine
/// How many words of registers a Thread holds.
pub const REGISTERS: usize = 24;
/// The first address that programs cannot use.
pub const PROGRAM_END: u64 = 0x7fff_ffff_f000;

/// What the processor wants its tables and registers to look like.
#[derive(Clone, Copy)]
pub struct Machine { pub tables: TableFormat, pub registers: RegisterFormat }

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
    /// The table whose upper 256 entries every AddressSpace gets.
    pub kernel_table: PhysAddr,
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

// kcore::cap
pub enum Cap {
    // ...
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
    /// Now also takes the formats.
    pub fn new(mem: Window, root: PhysAddr, machine: Machine) -> Self;
    /// Boot only. Makes the Thread in `thread` Ready with this priority. Replaces
    /// `set_current` in the kernel, which then calls `schedule`.
    pub fn boot_start(&mut self, thread: SlotAddr, priority: Priority) -> Result<(), Error>;

    // The calls, on slots that were looked up already.
    pub fn map_page(&mut self, page: SlotAddr, space: SlotAddr, address: u64, access: Rights) -> Result<(), Error>;
    pub fn map_table(&mut self, table: SlotAddr, space: SlotAddr, address: u64) -> Result<(), Error>;
    pub fn unmap(&mut self, slot: SlotAddr) -> Result<(), Error>;
    pub fn attach(&mut self, thread: SlotAddr, index: u64, source: SlotAddr) -> Result<(), Error>;
    pub fn set_registers(&mut self, thread: SlotAddr, entry: u64, stack: u64, argument: u64) -> Result<(), Error>;
    /// Does not compare with the caller's priority: `calls` does that.
    pub fn set_priority(&mut self, thread: SlotAddr, priority: Priority) -> Result<(), Error>;
    pub fn start(&mut self, thread: SlotAddr) -> Result<(), Error>;
    pub fn stop(&mut self, thread: SlotAddr) -> Result<(), Error>;
    pub fn yield_now(&mut self);

    // For the kernel, on every entry.
    /// Stores the registers in the current Thread. Does nothing without one.
    pub fn save_registers(&mut self, registers: &[u64; REGISTERS]);
    /// The timer fired: the current Thread goes to the back of its queue.
    pub fn tick(&mut self);
    /// The current Thread caused a fault: it stops.
    pub fn stop_current(&mut self);
    /// Chooses who runs now, and makes it the current Thread.
    pub fn schedule(&mut self) -> Option<PhysAddr>;
    /// Returns the registers of the current Thread.
    pub fn registers(&self) -> Option<[u64; REGISTERS]>;
    /// Returns the top table of the current Thread, if it has an address space.
    pub fn top_table(&self) -> Option<PhysAddr>;
    /// Reports whether old translations must go, and forgets it.
    pub fn take_flush(&mut self) -> bool;
}
pub enum BootObject { Thread, AddressSpace }

// kcore::calls
/// Handles the call whose registers are saved in the current Thread, and puts the
/// result there. Prepares the call to be repeated if it is not finished.
pub fn handle(core: &mut Core, budget: &mut Budget);
```

`calls::call` stays as it is and gets the new numbers. `handle` is built on it: it writes the result 0 before the call, because a Thread that stops itself is not current any more afterwards.

| File | Holds |
|---|---|
| `machine.rs` | The formats, `REGISTERS`, `PROGRAM_END` |
| `thread.rs` | The fields of a Thread, the queues, choosing the next Thread |
| `paging.rs` | Walking down the tables, mapping, unmapping, finishing a table |

## The timer

The kernel uses the timer in the processor's own interrupt controller, through its x2APIC registers. At boot it measures the speed of that timer against the old PC timer (PIT), whose speed is fixed, and sets it to fire every 10 ms.

On each tick the kernel acknowledges the interrupt, calls `tick`, and then empties dying containers with `sweep` for one budget of steps.

Interrupts are on while a program runs and off in the kernel. The old interrupt controller (PIC) is turned off, and no device interrupt is routed anywhere before M5.
