# Calling the kernel

This page fixes how a program calls the kernel, and what the first program finds when it starts. The crate `abi` holds the same numbers for the kernel and for programs. What each call does is in [System calls](syscalls.md).

## Registers

A program puts numbers into registers and executes the `syscall` instruction.

| Register | Before the call | After the call |
|---|---|---|
| `rax` | Number of the call | 0 for success, otherwise the number of the error |
| `rdi`, `rsi`, `rdx`, `r10`, `r8` | Arguments 1 to 5 | Unchanged, except by calls that return a [message](#messages) or signals |
| `rcx`, `r11` | Anything | Changed by the processor |
| `ds`, `es`, `fs`, `gs` | Anything | 0. The kernel clears them whenever it returns to a program, also after an interrupt |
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
| 25 | `message_of` | interrupts, number |
| 26 | `port_in` | ports, port, size |
| 27 | `port_out` | ports, port, size, value |
| 0xd000 | `debug_write` | one byte |
| 0xd001 | `debug_exit` | 0 for success, anything else for failure |

`rights` has bit 0 for Read, bit 1 for Write and bit 2 for Extra. The kernel ignores the other bits, because asking for a right that does not exist is like asking for one the source lacks.

`access` has the same three bits. Here an unknown bit is an error, because a program that asks for an access it does not get would only notice when it faults.

The two debug calls need no capability, so they exist only in debug builds of the kernel. `debug_write` sends the byte to the serial port. `debug_exit` ends QEMU and is how a test reports its result.

## Messages

The calls 15 to 19 use more registers than the others:

| Register | Before the call | After `call`, `recv` and `reply_recv` |
|---|---|---|
| `rdi` | The slot of the Endpoint, or of the Reply for `reply` | The badge. 0 after `call` |
| `rsi` | The label | The label |
| `rdx`, `r10`, `r8`, `r9` | The four words | The four words |
| `r12` | The slot of a capability to send, or 0 | 0 |
| `r13` | The slot for a capability that arrives, or 0 | Unchanged |
| `r14` | The slot of the Reply for `recv` and `reply_recv`, or 0. `reply_recv` needs one | Unchanged |
| `r15` | Anything | Bit 0 is 1 if a capability has arrived. The other bits are 0, and may get a meaning later |

If the call fails, only `rax` changes. After `send` and `reply`, too.

`r12` becomes 0 so that a server that calls `reply_recv` in a loop does not send a capability by accident. A call ignores the registers for parts that it does not have, such as the label for `recv`.

`wait` returns the bits in `rdi`, and `port_in` the value that it has read. `message_of` returns the address in `rdi` and the value in `rsi`.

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

## The first program

The bootloader loads the first program from the disc together with the kernel. It is an ELF file, the usual format of programs on Linux, with fixed addresses from `0x1000` up to `0x7fff_0000_0000`. The kernel builds one Thread for it, with priority 63, the highest. When it starts:

- `rdi` holds the address of the **boot information**, one Page that the program can only read.
- `rsp` points to the end of a stack of 64 KiB. The Page below the stack is not mapped, so using too much stack is a fault.
- All other registers are 0. All flags are clear, except the one that lets interrupts in, which a program cannot change.
- **Floating point is not available.** Using x87, MMX, SSE or AVX registers is a fault, because the kernel does not save them yet. Compilers use SSE for ordinary code on x86-64, so the program must be built without it, for example for the Rust target `x86_64-unknown-none`.

What happens on a fault is in [Threads](threads.md#faults).

Its CapTable has one slot for every 4 KiB of RAM, rounded down to a power of two, and at least 512. It holds:

| Slot | Capability |
|---|---|
| 1 | The CapTable itself |
| 2 | Its Thread |
| 3 | Its AddressSpace |
| 4 | Interrupts, for all numbers |
| 5 | Ports, for all ports |
| 6 and up | One Untyped for each block of free RAM, largest first. At most 200, and the smallest are left out |
| After those | One Untyped for each block of device memory, by address. At most 150, and the smallest are left out |

The remaining slots are empty.

**These objects and the program's own Pages come from no Untyped.** If the program deletes its capability for one, that RAM is lost until the computer restarts, but the kernel never uses it for something else.

### Boot information

Every field is a 64-bit number, in this order:

| Field | Meaning |
|---|---|
| `magic` | `0x6c6f_634f_5300_0002`: "locOS" and the version of this layout |
| `slots` | The last valid index of the CapTable |
| `untyped_count` | How many Untypeds of RAM there are |
| `device_count` | How many Untypeds of device memory there are |
| `firmware` | The physical address of the firmware's root table (RSDP), or 0 if there is none |
| `untyped` | 200 numbers: for each Untyped of RAM, its size as a power of two. The rest are 0 |
| `devices` | 150 pairs of numbers: for each Untyped of device memory, its physical address, and its size as a power of two. The rest are 0 |

The Untyped at position 0 of `untyped` is in slot 6, the next one in slot 7, and so on. Those of device memory follow: the first is in slot 6 + `untyped_count`. The list does not say where in RAM the others are.

**Example:** a computer with 512 MiB might give `untyped_count` 9 and sizes starting with 28, 27, 26. Slot 6 then holds an Untyped of 2^28 bytes, which is 256 MiB. Slot 15 holds the first one of device memory.
