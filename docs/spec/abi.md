# Calling the kernel

This page fixes how a program calls the kernel, and what the first program finds when it starts. The crate `abi` holds the same numbers for the kernel and for programs. What each call does is in [System calls](syscalls.md).

## Registers

A program puts numbers into registers and executes the `syscall` instruction.

| Register | Before the call | After the call |
|---|---|---|
| `rax` | Number of the call | 0 for success, otherwise the number of the error |
| `rdi`, `rsi`, `rdx`, `r10`, `r8` | Arguments 1 to 5 | Unchanged, except by calls that return a [message](#messages) or signals |
| `rcx`, `r11` | Anything | Changed by the processor |
| `ds`, `es`, `fs`, `gs` | Anything | 0. The kernel clears them whenever it returns to a program, also after an interrupt. The [bases](threads.md#the-bases-of-fs-and-gs) of `fs` and `gs` stay as they were |
| x87, MMX, SSE, AVX and AVX-512 registers | Anything | Unchanged, apart from [the record of the last x87 instruction](threads.md#floating-point-and-vector-registers) |
| All others | Anything | Unchanged, with the same exception |

Arguments a call does not use are ignored.

## Names of slots

A [slot name](syscalls.md#naming-a-slot) `table:index` is one 64-bit number: `table` in the upper 32 bits, `index` in the lower 32 bits. So `8:5` is `0x0000_0008_0000_0005`, and slot 5 of the caller's own table is 5.

## Calls

| Number | Call | Arguments |
|---|---|---|
| 1 | `retype` | source, type, size, count, target |
| 2 | `copy` | source, target, rights, badge |
| 3 | `move` | source, target |
| 4 | `delete` | slot |
| 5 | `revoke` | slot |
| 6 | `map_page` | page, space, address, access |
| 7 | `map_table` | table, space, address |
| 8 | `unmap` | slot |
| 9 | `attach` | thread, index, source |
| 10 | `set_registers` | thread, entry, stack, argument |
| 11 | `set_priority` | thread, priority |
| 12 | `start` | thread |
| 13 | `stop` | thread |
| 14 | `yield` | none |
| 15 | `send` | endpoint, message |
| 16 | `call` | endpoint, message |
| 17 | `recv` | endpoint |
| 18 | `reply` | reply, message |
| 19 | `reply_recv` | endpoint, message |
| 20 | `signal` | notification |
| 21 | `wait` | notification |
| 22 | `narrow` | source, target, first, count |
| 23 | `bind` | interrupts, number, notification |
| 24 | `acknowledge` | interrupts, number |
| 25 | `message_of` | interrupts, number, devices, place |
| 26 | `port_in` | ports, port, size |
| 27 | `port_out` | ports, port, size, value |
| 28 | `set_timer` | interrupts, number, nanoseconds |
| 29 | `set_share` | shares, number, amount |
| 30 | `use_share` | thread, shares, number |
| 31 | `time_used` | shares, number |
| 32 | `connect_device` | devices, place, space |
| 33 | `distrust` | thread |
| 0xd000 | `debug_write` | one byte |
| 0xd001 | `debug_exit` | 0 for success, anything else for failure |
| 0xd002 | `debug_forgotten` | none |

`rights` has bit 0 for Read, bit 1 for Write and bit 2 for Extra. The kernel ignores the other bits, because asking for a right that does not exist is like asking for one the source lacks.

`access` has the same three bits, and bit 3 for [Combine](address-spaces.md#access). Here an unknown bit is an error, because a program that asks for an access it does not get would only notice when it faults.

The three debug calls need no capability, so they exist only in kernels that are built for tests, with the feature `testing`. In every other kernel they fail with `InvalidCall`. `debug_write` sends the byte to the serial port. `debug_exit` ends QEMU and is how a test reports its result. `debug_forgotten` returns how often the processor has [forgotten its guesses](untrusted-programs.md#what-the-kernel-does) since boot in `rdi`, and how often its buffers were cleared in `rsi`. If this call comes from a marked Thread, the first number counts the entry of this call, and the second one does not count the return from it. The second one stays 0 on a processor that needs no clearing.

## Messages

The calls 15 to 19 use more registers than the others:

| Register | Before the call | After `call`, and after `recv` and `reply_recv` with a message |
|---|---|---|
| `rdi` | The slot of the Endpoint, or of the Reply for `reply` | The badge. 0 after `call` |
| `rsi` | The label | The label |
| `rdx`, `r10`, `r8`, `r9` | The four words | The four words |
| `r12` | The slot of a capability to send, or 0 | 0 |
| `r13` | The slot for a capability that arrives, or 0 | Unchanged |
| `r14` | The slot of the Reply for `recv` and `reply_recv`, or 0. `reply_recv` needs one | Unchanged |
| `r15` | The slot of a Notification for `recv` and `reply_recv`, or 0 | Bit 0 is 1 if a capability has arrived. Bit 1 is 1 if this is a signal and not a message. The other bits are 0, and may get a meaning later |

If `recv` or `reply_recv` returns [a signal](messages.md#waiting-for-a-message-or-a-signal), `r15` is 2, `rdi` holds the bits, and `rsi`, `rdx`, `r10`, `r8`, `r9` and `r12` are 0. `r13` and `r14` are unchanged. The bits can look like a badge, so a program must look at `r15` first.

**The kernel overwrites `r15`.** A server that names a Notification must put its slot there again after each call that has succeeded. If it forgets that, the call finds the number 0, 1 or 2 there: it waits for messages alone, or takes the capability in slot 1 or 2 for a Notification.

If the call fails, only `rax` changes. After `send` and `reply`, too.

`r12` becomes 0 so that a server that calls `reply_recv` in a loop does not send a capability by accident. A call ignores the registers for parts that it does not have, such as the label for `recv`.

`wait` returns the bits in `rdi`, `port_in` the value that it has read, `time_used` the time in nanoseconds, and `set_timer` the time since boot in nanoseconds. `message_of` returns the address in `rdi` and the value in `rsi`.

## Errors

| Number | Error |
|---|---|
| 1 | `InvalidCall`: there is no call with this number |
| 2 | `InvalidSlot` |
| 3 | `EmptySlot` |
| 4 | `SlotInUse` |
| 5 | `WrongKind` |
| 6 | `InvalidType` |
| 7 | `InvalidSize` |
| 8 | `InvalidCount` |
| 9 | `NotEnoughRam` |
| 10 | `DeviceMemory` |
| 11 | `CannotCopy` |
| 12 | `InvalidBadge` |
| 13 | `InvalidAddress` |
| 14 | `InvalidAccess` |
| 15 | `AlreadyMapped` |
| 16 | `AddressInUse` |
| 17 | `NoPageTable` |
| 18 | `TableNotEmpty` |
| 19 | `InvalidPriority` |
| 20 | `NotStopped` |
| 21 | `NotConfigured` |
| 22 | `MissingRight` |
| 23 | `ReplyInUse` |
| 24 | `NoCaller` |
| 25 | `Cancelled` |
| 26 | `NoReply` |
| 27 | `OutOfRange` |
| 28 | `InvalidInterrupt` |
| 29 | `NotificationInUse` |
| 30 | `InvalidAmount` |
| 31 | `NoIommu` |
| 32 | `NotConnected` |
| 33 | `InvalidDevice` |
| 34 | `TooManyDevices` |
| 35 | `NoProtection` |

## The first program

The bootloader loads the first program from the disc together with the kernel. It is an ELF file, the usual format of programs on Linux, with fixed addresses from `0x1000` up to `0x7fff_0000_0000`. The kernel builds one Thread for it, with priority 63, the highest. The Thread uses no [share](processor-time.md), so whoever gets one later comes before it. When it starts:

- `rdi` holds the address of the **boot information**, two Pages in a row that the program can only read.
- `rsp` points to the end of a stack of 64 KiB, and is a multiple of 16. A compiled function expects 8 less than that, as after a `call`, so a program starts with a few instructions of its own. The Page below the stack is not mapped, so using too much stack is a fault.
- All other registers are 0, also the vector registers and the bases of `fs` and `gs`. All flags are clear, except the one that lets interrupts in, which a program cannot change.
- The x87 registers, which are also the MMX registers, are empty and hold 0. So are the x87 status word and the record of the last x87 instruction.
- The settings for floating point are those of a C program on Linux: the x87 control word is `0x037f` and `mxcsr` is `0x1f80`. So 1.0 divided by 0.0 gives infinity, and no fault. Dividing whole numbers by zero is still fault 0.
- Its Thread has 2,048 bytes, so it [cannot use AVX-512](threads.md#floating-point-and-vector-registers).

What happens on a fault is in [Threads](threads.md#faults).

Its CapTable has one slot for every 4 KiB of RAM, rounded down to a power of two, and at least 512. It holds:

| Slot | Capability |
|---|---|
| 1 | The CapTable itself |
| 2 | Its Thread |
| 3 | Its AddressSpace |
| 4 | Interrupts, for all numbers |
| 5 | Ports, for all ports |
| 6 | [Shares](processor-time.md), for all numbers |
| 7 | [Devices](device-spaces.md#connecting-a-device), for all places |
| 8 and up | One Untyped for each block of free RAM, largest first. At most 200, and the smallest are left out |
| After those | One Untyped for each block of device memory, by address. At most 150, and the smallest are left out |

The remaining slots are empty.

**These objects and the program's own Pages come from no Untyped.** If the program deletes its capability for one, that RAM is lost until the computer restarts, but the kernel never uses it for something else.

### Boot information

Every field but the last is made of 64-bit numbers, in this order:

| Field | Meaning |
|---|---|
| `magic` | `0x6879_6c65_0000_0009`: "hyle" and the version of this layout |
| `slots` | The last valid index of the CapTable |
| `untyped_count` | How many Untypeds of RAM there are |
| `device_count` | How many Untypeds of device memory there are |
| `firmware` | The physical address of the firmware's root table (RSDP), or 0 if there is none |
| `archive` | The address of the [archive](archive.md) in the program's memory, or 0 if there is none |
| `archive_size` | Its size in bytes, or 0 |
| `clock_rate` | How often the processor's counter counts in one second. Programs read it with `rdtsc`. The number comes from the processor, or from a measurement of 10 ms, which is not exact. It is never 0: the kernel does not start if it cannot find out |
| `clock_is_steady` | 1 if the processor promises that the counter always runs at the same speed ("invariant TSC"). Otherwise 0 |
| `iommu` | What limits [the reach of devices](device-spaces.md): 0 for nothing, 1 for an IOMMU of AMD, 2 for one of Intel |
| `protection` | 1 if the kernel can protect others from [untrusted programs](untrusted-programs.md#if-the-processor-cannot-do-this). Otherwise 0 |
| `pci` | 3 numbers that say where [the settings of the PCI devices](#the-settings-of-pci-devices) are. All are 0 if the firmware does not say it |
| `screen` | 11 numbers that describe the [screen](#the-screen). All are 0 if there is none |
| `power_off` | 6 numbers that say how to [switch the computer off](#switching-off). All are 0 if the kernel does not know |
| `boot_disk` | 2 numbers: the 16 bytes that name [the disk from which Hyle has started](partitions.md#which-partition-is-used), as they are in its GPT, with the first byte lowest. Both are 0 if the bootloader does not know it, or if the disk has no GPT |
| `text_size` | How many bytes of `text` are used, 0 to 2,048 |
| `untyped` | 200 pairs of numbers: for each Untyped of RAM, its physical address, and its size as a power of two. The rest are 0 |
| `devices` | 150 pairs of numbers: the same for each Untyped of device memory |
| `text` | 2,048 bytes, and not numbers: [the last lines of the kernel](kernel-text.md#the-text). The rest are 0 |

The rest of the two Pages is 0.

The Untyped at position 0 of `untyped` is in slot 8, the next one in slot 9, and so on. Those of device memory follow: the first is in slot 8 + `untyped_count`.

The physical addresses are for drivers whose devices read and write RAM without an IOMMU. `retype` places objects in order, so a server can work out where each of its Pages is. The addresses give no access to anything.

**Example:** a computer with 512 MiB might give `untyped_count` 9 and an `untyped` that starts with the pairs (`0x1000_0000`, 28), (`0x800_0000`, 27). Slot 8 then holds an Untyped of 2^28 bytes, which is 256 MiB. Slot 17 holds the first one of device memory.

### The archive

The bootloader can load a second file for the first program, the [archive](archive.md) with other programs. The kernel maps it at a multiple of 4,096, and the program can only read it. The kernel does not look inside.

- The bytes from `archive` + `archive_size` to the end of the last Page can be anything.
- The archive can have at most 512 MiB. The kernel does not start with a larger one.
- A file of 0 bytes counts as none: `archive` and `archive_size` are both 0.
- Like the program's own Pages, those of the archive have no capability and come from no Untyped. Their RAM is never used for something else.

### The settings of PCI devices

The firmware puts [the settings](pci.md) of all devices into one area, with 1 MiB for each bus: 32 devices with 8 functions of 4,096 bytes. The fields, in this order:

| Field | Meaning |
|---|---|
| `address` | The physical address of the settings of the first bus. It is a multiple of 1 MiB |
| `first_bus` | The number of the first bus |
| `bus_count` | How many buses there are, 1 to 256 |

The kernel takes them from the firmware's table MCFG, and only for the first group of buses (segment 0). It does not use the area itself, and does not check what is there. If the table is missing or damaged, or names an address above 2^47, all three are 0 and the kernel starts all the same.

### Switching off

A computer with ACPI switches off when a program writes a certain number to one port or two. The fields, in this order:

| Field | Meaning |
|---|---|
| `control_a` | The first port. It has 16 bits |
| `kind_a` | The number that means "off" there, 0 to 7. It goes into bits 10 to 12 of what is written |
| `control_b`, `kind_b` | The same for a second port. Both are 0 if there is none |
| `command` | The port that hands these ports over from the firmware to the system, or 0 if nothing needs to be handed over. It has 8 bits |
| `enable` | The number to write there for that |

[Power](power.md#how-the-computer-is-switched-off) says how to use them. The kernel itself never does.

**The ports** come from the firmware's table FADT, which has the signature `FACP`. All numbers in it have the lowest byte first:

| Field | Old place | Extended place |
|---|---|---|
| `control_a` | 64, 4 bytes | 172, 12 bytes |
| `control_b` | 68, 4 bytes | 184, 12 bytes |
| `command` | 48, 4 bytes | |
| `enable`, and the number that undoes it | 52 and 53, 1 byte each | |
| The address of the table DSDT | 40, 4 bytes | 140, 8 bytes |
| Flags | 112, 4 bytes | |

- The extended place counts if the table is long enough for it and the address there is not 0. Otherwise the old one does. In an extended place for a port, byte 0 is the kind of address, which must be 1 for ports, and the address is in bytes 4 to 11.
- `command` and `enable` are both 0 if the table has 0 for `command`, or 0 for `enable` and for the number that undoes it. Then nothing else about them matters.
- A table that ends before byte 116 counts as damaged. So does every table whose bytes do not add up to 0, as ACPI wants.

**The numbers for "off"** come from the DSDT and from all tables with the signature `SSDT`. These are programs of the firmware, and the kernel does not run them. It looks for definitions of the name `_S5_` at every byte behind the header, also within another definition. One consists of these bytes in a row:

1. `0x08`, then `0x5c` or nothing, then the four letters `_S5_`
2. `0x12`, which begins a list
3. The length of the list, which takes 1 byte plus the number in the two highest bits of its first byte
4. How many entries there are, 1 byte, and then the entries

An entry is a plain number if it is `0x00` or `0x01`, or `0x0a`, `0x0b`, `0x0c` or `0x0e` with the 1, 2, 4 or 8 bytes of the number after it. With two or more entries, the first is `kind_a` and the second `kind_b`. With only one, they are its two lowest bytes. If there is no second port, `kind_b` is 0, and nobody looks at the second number, wherever it stands. Everything up to the last entry that counts must lie in the list, by its own length, and in the table.

**All six are 0** in each of these cases, and the kernel starts all the same:

- The FADT or the DSDT is missing or damaged. A damaged SSDT is left out.
- Bit 20 of the flags is set. Then the computer has no such ports ("hardware-reduced ACPI").
- `control_a` is 0, a port is not in the area for ports, a control port is above 65,534, or `command` is above 65,535.
- There is no definition, or one of them cannot be used: its list is empty or cut off, or has something else than a plain number where one counts, or a number above 7. A good definition beside it does not help.
- Two definitions lead to different numbers in `kind_a` or `kind_b`.

**Example:** QEMU's computer, as `cargo xtask run` starts it, has the ports `0x604` and 0, the numbers 0 and 0, the command port `0xb2` and the number 2.

### The screen

Each pixel is one number of `bits_per_pixel` bits, in which every colour has some of the bits. The fields, in this order:

| Field | Meaning |
|---|---|
| `address` | The physical address of the first pixel, at the top left. It need not be at the start of a Page. The screen lies in the device memory that the program gets, unless that part [was left out](#the-first-program), and can cover several Untypeds |
| `width`, `height` | How many pixels there are in a row, and how many rows |
| `row_size` | How many bytes there are from the start of one row to the start of the next |
| `bits_per_pixel` | The size of a pixel |
| `red_shift`, `red_size` | The position of the lowest bit of red, and how many bits it has |
| `green_shift`, `green_size`, `blue_shift`, `blue_size` | The same for the other colours |

Only the first screen that the bootloader reports counts. If its pixels do not work in this way, all fields are 0.
