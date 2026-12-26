# Design: devices

This page says how the kernel does what [Devices](../spec/devices.md) specifies.

## Capabilities for ranges

`Cap::Interrupts { first, count }`, `Cap::Ports { first, count }` and `Cap::Shares { first, count }` have no address. The derivation tree compares addresses in two places, so they need a rule for both:

- **`same_object`** is false if one of the two is a range. A range has no last capability that matters, because deleting it does nothing. `finish_object` ignores it.
- **The order of siblings** (rule 11) is about capabilities with an address. The three ranges made at boot are the last children of the root. Every other range descends from one of them, and a range has only ranges below it. So a range never lies between two capabilities for one object, and finding the last capability of an object still takes three comparisons.

`insert_at_boot` puts objects before the first range.

## Connections

The kernel has a CapTable of its own with 256 slots, made at boot, which no program can name. Slot 1 names the table itself, so it stays alive. Interrupt `n` has slot `n + 2`. `bind` deletes what is there and copies the capability for the Notification into it, as `attach` does for a Thread.

So nothing new is needed when a capability for a Notification is revoked: the slot is emptied like any other.

## What to do with an interrupt

`kcore` decides and never touches the hardware. For each number it knows what kind of source it is, and keeps two bits: **waiting** for `acknowledge`, and **came again**.

| Source | An interrupt comes | `acknowledge` |
|---|---|---|
| A line that stays active until served, not *waiting* | Signal, set *waiting*, mask the line | Clear *waiting*, unmask |
| The same, already *waiting*: it was too late to mask it | Mask the line | As above |
| A line that reports a change, not *waiting* | Signal, set *waiting* | Clear *waiting* |
| The same, already *waiting* | Set *came again*, mask the line | Clear both, signal again, set *waiting*, unmask |
| A message | Signal | Nothing |
| [The timer](#the-timer) | Nothing. Only a device can have sent this, and the time has another way | Nothing |
| Any line without a connection | Mask the line | Nothing |

A line that reports changes must not be masked at the first interrupt, because the I/O APIC forgets a change that comes while it is masked. After the second one, that does no harm: the driver is going to look at the device anyway.

The `kernel` crate then ends the interrupt at the processor's controller (EOI). If it had to mask the line, it does that first, and reads the entry back, so that the mask is in place before the end.

## The timer

Number 176 is [the timer that the kernel offers](../spec/devices.md#the-timer) to one program. The processor has only one timer that the kernel uses, and that one also ends the turns of Threads. So `kcore` keeps a second reason to look at the time: **the end**, a moment of [the kernel's clock](threads.md#the-clock), or nothing.

| When | What `kcore` does |
|---|---|
| `set_timer` | Computes the number of ticks and adds it to the time of this entry. That replaces the old end. With 0, there is none any more. Returns the time of this entry in billionths of a second |
| `advance`, at each entry, before the call or the interrupt is handled | If the end is reached, forgets it, and signals the Notification in slot 178 of the kernel's table. If the slot is empty, the signal is lost |
| `deadline`, before a program runs or the processor sleeps | Returns the end if it comes before the end of the turn, or if nobody runs |
| `has_connection` | Counts number 176 only while there is an end |

So the signal needs no interrupt with a number of its own, and the rules for [setting the processor's timer](threads.md#the-timer) hold for it too.

**From billionths of a second to ticks:** the time is cut to one hour first. Whole seconds and the rest are multiplied by the speed of the clock separately, and the rest is rounded up. No product reaches 2^64, because the clock has at most 10,000 million ticks per second.

**From ticks to billionths of a second:** `set_timer` returns the time of the last `advance` in this unit, and `time_used` uses the same function. It also computes whole seconds and the rest separately, and rounds the rest down. The result fits into 64 bits for more than 580 years. A clock with 10,000 million ticks per second runs out of ticks before that, after 58 years.

**Example:** the clock has 3,000 million ticks per second and shows 9,000,000. `set_timer(…, 176, 1_000_001)` returns 3,000,000. It waits for 3,000,003 ticks, so the end is 12,000,003. The Thread that runs has 4 ms left, which is until 21,000,000. So the processor's timer is set for 12,000,003. At the next entry after that, the program gets its signal.

**Never too early:** with a steady counter, a program that reads the counter before `set_timer` and after the signal always sees that enough has passed. If the processor's timer is the clock, its ticks are rounded down, which could hide up to one tick. That is about a billionth of a second to a few hundredths of a millionth, and the entry alone takes longer.

**A program that computes with the returned times must round up.** They are rounded down, so up to a billionth of a second can have passed already. If a pause of 5 ms begins at 8,000,000.7, the program gets 8,000,000. At 13,000,000.2, it gets 13,000,000, although a part of a billionth is still missing. So [the clock server](../spec/clock.md) waits until 13,000,001. It does that only if the counter is not steady. Otherwise it reads the counter, which costs no call and leaves the running time alone.

## Finding the controllers

The firmware describes the interrupt hardware in ACPI tables. The kernel needs one of them, called MADT: it says where each I/O APIC is, with which number its lines start, and which of the numbers 0 to 15 arrive on another line or in another way.

`kcore::acpi` reads these tables. Like the ELF reader, it only looks at bytes and must never leave them, whatever they contain. It checks lengths and checksums, and nothing in these tables is aligned. How many lines a controller has is not in the table: the `kernel` crate reads it from the controller and tells `kcore`.

**One number for each line:** an override for one of the numbers 0 to 15 wins. The number that the line would have by itself, below 16 or above, then does not exist. If two overrides name one line, only the first one counts, and the second number keeps its own line. Lines that the table reserves for non-maskable interrupts have no number either. The kernel ignores entries that are about other numbers or another bus. It skips tables that it cannot read. It does not start if the MADT is missing or damaged, or describes controllers or lines that cannot exist.

Numbers 0 to 15 report changes and are active high, unless the table says otherwise. Numbers from 16 on stay active until served and are active low, as PCI requires.

**Not done:** some computers have devices on the first 16 lines that stay active until served, although the table does not say so. The kernel sets such a line up in the wrong way.

**The settings of PCI devices** are in another table, MCFG. The kernel reads from it where they lie, passes that on in [the boot information](../spec/abi.md#the-settings-of-pci-devices), and never uses it itself. So a missing or damaged MCFG changes nothing for the kernel. The address in the table belongs to bus 0, also if the first bus has another number. The kernel adds 1 MiB for each bus before the first one.

## Boot

1. Read the firmware's tables while the bootloader's page tables are in use, and copy what is needed. This needs revision 5 of the bootloader's protocol, which Limine has from version 10 on. It maps these tables, separates the firmware's RAM from other reserved addresses, and turns off hardware that could redirect interrupts.
2. Map the registers of each I/O APIC into the kernel's half, uncached, before the first program's top table gets its copy of it. They are at `0xffff_ffff_c000_0000`, one Page each. Stop with an error if there are more than 8, or if one lies in RAM.
3. Switch to the kernel's page tables. Read how many lines each controller has, and mask all of them, except those that the firmware handles itself. A controller that does not answer has no lines. Write each entry once as one that reports changes, because that clears a state that the firmware can have left behind.
4. Set the processor's table of caching types (PAT). An entry with both caching bits set then means "not cached", whatever else the firmware has set up. One with only bit 3 means [Combine](../spec/address-spaces.md#access), which x86-64 calls write-combining. The default there would be write-through, which nobody needs.
5. Compute the device memory, as below, and create the `Core`.

## Numbers for the processor

| Vector | Use |
|---|---|
| 0 to 31 | Faults |
| 32 to 47 | False interrupts of the old controller |
| 48 | The timer |
| 64 to 239 | Interrupt `n` has vector 64 + `n`, for `n` up to 175 |
| 240 | Does nothing. It would belong to interrupt 176, which no device sends |
| 255 | Spurious interrupts. If the controller says that it was a real one, the kernel ends it, because it would block all others |
| Others | Ended and ignored |

With an IOMMU of Intel, an entry of an I/O APIC names [an entry of the IOMMU's table](iommu.md#switching-on-an-iommu-of-intel). Otherwise it names the processor that gets the interrupt, by the number of its controller. That is not always 0, so the kernel reads it. If it is above 254, which these entries cannot hold, it stops with an error.

Without an IOMMU, `message_of` for interrupt `n` returns `0xfee0_0000` plus that number shifted by 12 bits, and the vector. A device that needs several messages in a row can use consecutive interrupts. It refuses 176. So the kernel tells no program the vectors 48 and 240. A device can still send any vector, if its driver is wrong or evil: 48 makes the kernel look at the time once more, and 240 does nothing. With an IOMMU, the device writes [something else](iommu.md#messages).

## Ports and the end of a call

`calls::handle` returns what the `kernel` crate must still do for the call, as `DeviceWork` below. After `PortIn`, the kernel calls `Core::set_port_value`, which stores the value where `wait` stores its bits.

## Waiting for interrupts

With M5, a Thread can be woken when nobody runs. So if `schedule` finds nobody and nothing is dying:

- If at least one interrupt is connected, the kernel halts the processor until one comes. The timer of number 176 counts only while a time is running. The kernel sets the processor's timer for its end before it halts.
- If none is connected, nothing can ever happen again. The kernel reports this and stops the computer, as before.

**Halting:** the kernel sets a mark, and then executes `sti` and `hlt` directly after each other. `sti` takes effect after the next instruction, so no interrupt can slip in between and be slept through. If one comes there after all, because the firmware has interrupted the processor at that moment, the entry code skips the `hlt`. The interrupt enters the kernel *from the kernel*. If the mark is set, the entry code notes the number, clears the mark, and **turns interrupts off in the saved flags**. So after its return no second one can come before the first one is handled. Without the mark, an interrupt from the kernel is a bug, as before.

After each halt, the kernel looks at [the clock](threads.md#the-clock) and charges nobody, because no Thread is current. If the timer is the clock, the kernel also makes sure before the halt that it runs. It then wakes the processor once in a second.

While something is dying and nobody can run, the kernel also lets waiting interrupts in between two budgets of `sweep`. So a large CapTable does not hold up a device.

## Device memory

`kcore::boot` computes it from the bootloader's list. It starts with everything from 0 to the end of what the processor can address, or 2^47 if that is less. Some processors use upper address bits to choose a key for encryption, so those bits do not count.

It then takes away every entry that is not known to be reserved, the firmware's, or a screen. An entry of an unknown kind is taken away too. The registers of the interrupt controllers and the addresses for interrupt messages also go. So do the registers of IOMMUs and the areas of RAM that [the firmware's tables about IOMMUs](iommu.md#finding-the-iommus) name. Entries can overlap and need not be whole Pages: what is taken away is rounded *up* to whole Pages.

The rest is split into aligned powers of two, like free RAM. If there are more than 150 pieces, the smallest are left out, and the kernel says so on the serial port.

`TableFormat` gets the bits for a Page of device memory, which `page_entry` adds. There are two kinds: `device` for no caching, and `combine` for collecting writes.

## Signatures

```rust,ignore
// kcore::cap
pub enum Cap { /* ... */ Interrupts { first: u64, count: u64 }, Ports { first: u64, count: u64 }, Shares { first: u64, count: u64 }, Devices { first: u64, count: u64 } }

// kcore::device
/// The number of an interrupt, from 0 to 176.
pub struct Interrupt(/* ... */);
impl Interrupt { pub const TIMER: Self; }
/// What kind of source an interrupt has.
pub enum Source { Missing, StaysActive, Changes, Message, Timer }
pub enum PortSize { One, Two, Four }
/// Something that only the `kernel` crate can do for a call.
pub enum DeviceWork {
    PortIn { port: u16, size: PortSize },
    PortOut { port: u16, size: PortSize, value: u32 },
    /// Set up a line for a new connection and switch it on.
    Connect(Interrupt),
    /// Switch a line on again.
    Unmask(Interrupt),
    /// Switch a line off.
    Mask(Interrupt),
}

// kcore::machine
pub struct Machine {
    // As before, and:
    /// The address for interrupt messages, and the value for interrupt 0.
    pub message_address: u64, pub first_vector: u64,
}
pub struct TableFormat { /* as before, and: */ pub device: u64, pub combine: u64 }

// kcore::ops
impl Core {
    /// Boot only. Makes the kernel's table for connections at `object`.
    pub fn boot_interrupts(&mut self, object: PhysAddr, sources: [Source; 177]);
    /// Boot only. Puts the capabilities for all interrupts, all ports and the places of all
    /// devices into slots.
    pub fn boot_ranges(&mut self, interrupts: SlotAddr, ports: SlotAddr, devices: SlotAddr);
    /// Boot only, after `boot_ranges`. Puts the capability for all shares into a slot.
    /// `ram` has 64 KiB for the queues.
    pub fn boot_shares(&mut self, target: SlotAddr, ram: PhysAddr);
    pub fn narrow(&mut self, source: SlotAddr, target: SlotAddr, first: u64, count: u64) -> Result<(), Error>;
    /// Without a Notification, ends the connection.
    pub fn bind(&mut self, interrupts: SlotAddr, number: u64, notification: Option<SlotAddr>) -> Result<Option<DeviceWork>, Error>;
    pub fn acknowledge(&mut self, interrupts: SlotAddr, number: u64) -> Result<Option<DeviceWork>, Error>;
    pub fn message_of(&mut self, interrupts: SlotAddr, number: u64, devices: SlotAddr, place: u64) -> Result<(u64, u64), Error>;
    /// Asks for one signal of the timer, or for none with 0. Returns the nanoseconds since boot.
    pub fn set_timer(&mut self, interrupts: SlotAddr, number: u64, nanoseconds: u64) -> Result<u64, Error>;
    pub fn port_in(&self, ports: SlotAddr, port: u64, size: PortSize) -> Result<DeviceWork, Error>;
    pub fn port_out(&self, ports: SlotAddr, port: u64, size: PortSize, value: u64) -> Result<DeviceWork, Error>;
    /// The value that `PortIn` has read, for the current Thread.
    pub fn set_port_value(&mut self, value: u32);
    /// An interrupt has come. Returns whether its line must be masked.
    pub fn interrupt(&mut self, interrupt: Interrupt) -> bool;
    /// Reports whether any interrupt is connected that can still come.
    pub fn has_connection(&self) -> bool;
}

// kcore::calls
pub fn handle(core: &mut Core, budget: &mut Budget) -> Option<DeviceWork>;

// kcore::acpi
/// The RSDP: where the list of tables is, and how wide its entries are.
pub struct Root { pub list: PhysAddr, pub is_wide: bool }
impl Root { pub fn new(bytes: &[u8]) -> Result<Self, BootError>; }
/// Returns the length that a table's header gives, from its first 36 bytes.
pub fn table_length(header: &[u8]) -> Result<usize, BootError>;
/// Returns the address in entry `index` of the list, or `None` after the last one.
pub fn list_entry(list: &[u8], is_wide: bool, index: usize) -> Option<PhysAddr>;
/// Where a line is and how it must be set up.
pub struct Line { pub controller: usize, pub pin: u8, pub stays_active: bool, pub active_low: bool }
/// Up to 8 I/O APICs, and how the numbers 0 to 15 are wired.
pub struct Controllers { /* ... */ }
impl Controllers {
    /// Reads the MADT.
    pub fn new(table: &[u8]) -> Result<Self, BootError>;
    /// Returns the address of the registers of controller `index`.
    pub fn address(&self, index: usize) -> Option<PhysAddr>;
    /// Says how many lines a controller has.
    pub fn set_lines(&mut self, index: usize, count: u8);
    pub fn line(&self, interrupt: Interrupt) -> Option<Line>;
    /// Returns the kind of source of every interrupt.
    pub fn sources(&self) -> [Source; 177];
}

// kcore::boot
/// The addresses that belong to devices.
pub struct DeviceMemory { /* up to 128 gaps, in the order of their addresses */ }
impl DeviceMemory {
    /// Starts with everything from 0 to `end`.
    pub const fn new(end: u64) -> Self;
    /// Takes a range away, rounded up to whole Pages.
    pub fn keep(&mut self, start: u64, len: u64) -> Result<(), BootError>;
    /// Returns piece `index` in the order of addresses, without the smallest ones if
    /// there are more than `most`.
    pub fn piece(&self, index: usize, most: usize) -> Option<(PhysAddr, SizeBits)>;
    /// Returns how many pieces there are.
    pub fn count(&self) -> usize;
}
```

## Tests

- `kcore`: as for the other milestones, by an agent that knows only the specification.
- QEMU has a device made for testing drivers, `edu`. It has memory, an interrupt line and messages. `ktest` finds it through ports, maps its memory, and lets it interrupt in both ways.
- The old PC timer tests ports, a line that reports changes, and an interrupt number that arrives on another line. Set to 50,000 interrupts per second, it also tests that a device cannot keep programs from running. At its highest speed, QEMU itself comes to a halt.
- **Not covered:** QEMU ignores whether a line is active high or low. A mistake there shows only on a real computer.
