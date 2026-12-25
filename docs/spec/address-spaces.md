# Address spaces

An address space is the map from the addresses a program uses to the Pages behind them. Programs build their own maps from three kinds of objects, and the kernel checks every step.

**Not done:** large Pages (2 MiB and 1 GiB).

## The parts

| Object | Role | How many entries |
|---|---|---|
| AddressSpace | The top of the map. A Thread runs in one | 256 for programs. The kernel fills and owns 256 more |
| PageTable | A part further down | 512 |
| Page | 4 KiB of RAM | None |

The processor finds a Page in four steps. Each step uses 9 bits of the address, or 8 at the top, to choose an entry:

```text
AddressSpace --bits 39-46--> PageTable --bits 30-38--> PageTable --bits 21-29--> PageTable --bits 12-20--> Page
   level 4                    level 3                   level 2                   level 1
```

The **level** of a PageTable is its place in this chain. A PageTable has none until it is mapped.

## Rules

- **A program address is below `0x7fff_ffff_f000`.** The last Page below `0x8000_0000_0000` is refused. A `syscall` instruction at its very end would make the processor return to an address that does not exist.
- **One capability, one mapping.** A Page capability records where it is mapped. To map a Page twice, copy its capability and map the copy.
- **A PageTable has exactly one capability,** like an Untyped. It is mapped in at most one place. It can be moved but not copied.
- **An AddressSpace can be copied,** because several Threads can run in it.
- **A PageTable must be empty when it is mapped.** So its level can never change while something is mapped through it.
- **Deleting is unmapping.** When a capability for a mapped Page is deleted or revoked, no program can use that mapping any more once the call returns.
- **Unmapping or deleting a PageTable** unmaps everything directly in it. The Pages and PageTables themselves stay, unmapped. The same happens when the last capability for an AddressSpace is deleted.
- **What lies deeper stays where it is.** If a PageTable of level 2 is unmapped, the ones of level 1 below it are unmapped but keep their Pages. `unmap` on each of them empties it.
- **Moving a capability** keeps its mapping.

## Access

A mapping allows reading, and optionally writing and executing. The program chooses with the `access` argument, which has the same bits as `rights`: bit 0 for Read, bit 1 for Write, bit 2 for Extra, which means Execute.

Read must always be there, because the processor has no Pages that can only be written or executed. The capability must have every right that `access` asks for. A Page can be mapped as writable and executable at once. Whether that is wise is for servers to decide.

**Bit 3 of `access` is Combine,** and is only for Pages of [device memory](devices.md#device-memory). It is no right, so every capability for such a Page allows it. The processor then collects neighbouring writes and sends them to the device together. That makes filling a screen many times faster. Such writes can arrive late and in another order, so this is wrong for the registers of a device.

## Example

A program wants a new Page at address `0x100_0000_0000` (1 TiB). Its AddressSpace is in slot 3. It has made a Page in slot 60 and three PageTables in slots 61 to 63. No PageTable covers that address yet.

| Call | Result |
|---|---|
| `map_page(0:60, 0:3, 0x100_0000_0000, Read + Write)` | `NoPageTable` |
| `map_table(0:61, 0:3, 0x100_0000_0000)` | Slot 61 is now the PageTable of level 3 |
| `map_table(0:62, 0:3, 0x100_0000_0000)` | Slot 62 is level 2 |
| `map_table(0:63, 0:3, 0x100_0000_0000)` | Slot 63 is level 1 |
| `map_page(0:60, 0:3, 0x100_0000_0000, Read + Write)` | The program can use the address |
| `map_page(0:60, 0:3, 0x100_0000_1000, Read)` | `AlreadyMapped`: slot 60 has its one mapping |
| `delete(0:62)` | Slot 63 is unmapped, and the address is gone. Slot 60 is still mapped in slot 63 |
| `map_table(0:63, 0:3, 0x100_0000_0000)` | `TableNotEmpty` |
| `unmap(0:63)` | Slot 60 is unmapped too. Both can be used again |

`map_table` always fills the highest missing level. A program that gets `NoPageTable` can therefore call `map_table` and try again, at most three times.

## What the first program gets

Its AddressSpace is in slot 3. It has no capabilities for the PageTables and Pages that the kernel made for it at boot. It cannot unmap those. It can map more Pages through the same PageTables.
