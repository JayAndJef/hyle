# Calling the kernel

This page fixes how a program calls the kernel, and what the first program finds when it starts. The crate `abi` holds the same numbers for the kernel and for programs. What each call does is in [System calls](syscalls.md).

**Not done:** calls for threads, mapping and messages. M3 to M5 add them.

## Registers

A program puts numbers into registers and executes the `syscall` instruction.

| Register | Before the call | After the call |
|---|---|---|
| `rax` | Number of the call | 0 for success, otherwise the number of the error |
| `rdi`, `rsi`, `rdx`, `r10`, `r8` | Arguments 1 to 5 | Unchanged |
| `rcx`, `r11` | Anything | Changed by the processor |
| All others | Anything | Unchanged |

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
| 0xd000 | `debug_write` | one byte |
| 0xd001 | `debug_exit` | 0 for success, anything else for failure |

`rights` has bit 0 for Read, bit 1 for Write and bit 2 for Extra. The kernel ignores the other bits, because asking for a right that does not exist is like asking for one the source lacks.

The two debug calls need no capability, so they exist only in debug builds of the kernel. `debug_write` sends the byte to the serial port. `debug_exit` ends QEMU and is how a test reports its result.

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

## The first program

The bootloader loads the first program from the disc together with the kernel. It is an ELF file, the usual format of programs on Linux, with fixed addresses from `0x1000` up to `0x7fff_0000_0000`. The kernel builds one Thread for it. When it starts:

- `rdi` holds the address of the **boot information**, one Page that the program can only read.
- `rsp` points to the end of a stack of 64 KiB. The Page below the stack is not mapped, so using too much stack is a fault.
- All other registers are 0. All flags are clear.
- **Floating point is not available.** Using x87, MMX, SSE or AVX registers is a fault, because the kernel does not save them yet. Compilers use SSE for ordinary code on x86-64, so the program must be built without it, for example for the Rust target `x86_64-unknown-none`.

A fault ends the program, and with it the computer, until M4 adds a way to handle it.

Its CapTable has one slot for every 4 KiB of RAM, rounded down to a power of two, and at least 512. It holds:

| Slot | Capability |
|---|---|
| 1 | The CapTable itself |
| 2 | Its Thread |
| 3 | The top PageTable of its address space |
| 4 and up | One Untyped for each block of free RAM, largest first. At most 500, and the smallest are left out |

The remaining slots are empty.

**These objects and the program's own Pages come from no Untyped.** If the program deletes its capability for one, that RAM is lost until the computer restarts, but the kernel never uses it for something else.

### Boot information

Every field is a 64-bit number, in this order:

| Field | Meaning |
|---|---|
| `magic` | `0x6c6f_634f_5300_0001`: "locOS" and the version of this layout |
| `slots` | The last valid index of the CapTable |
| `untyped_count` | How many Untypeds there are |
| `untyped` | For each of up to 500 Untypeds, its size as a power of two |

The Untyped at position 0 of the list is in slot 4, the next one in slot 5, and so on. The list does not say where in RAM they are.

**Example:** a computer with 512 MiB might give `untyped_count` 9 and sizes starting with 28, 27, 26. Slot 4 then holds an Untyped of 2^28 bytes, which is 256 MiB.
