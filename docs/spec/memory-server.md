# The memory server

The memory server gives programs memory at the addresses they ask for, and lets them share it. It is a part of the root program and speaks protocol 1, version 1.

What holds for all servers is in [The protocol for servers](protocol.md). How a program is started and ended is in [The process server](process-server.md).

**Not done:** changing the access of memory that is in use, large Pages, and memory that a device can read or write.

## The memory of a program

A program has **ranges** of memory: Pages in a row with the same access. Addresses outside all ranges cannot be used.

- **Pages come at the first use.** `map` only notes the range. When the program first uses a Page of it, that is a fault, and the root program supplies a Page full of zeros. The program notices nothing.
- **What `map` has promised, it keeps.** A Page counts from `map` on, not from its first use. If the computer has too little free RAM for all Pages promised so far, `map` fails. So a first use never fails for lack of RAM.
- **A forbidden access ends the program:** an address outside all ranges, or a kind of access that the range does not allow. It counts as [crashed](process-server.md#how-a-program-ends).

### Access

`access` has the bits of the kernel's rights: 1 for Read, 2 for Write, 4 for Execute. Read must be there. Write and Execute together are not allowed, so that a program cannot be tricked into running what somebody has written. That leaves 1, 3 and 5.

### Addresses

| From | To | What |
|---|---|---|
| `0x1_0000` | `0x7000_0000_0000` | Free for `map`. The program's file lies here too |
| `0x7000_0000_1000` | `0x7000_0004_1000` | The stack, 64 Pages. The Page below stays empty, so using too much stack ends the program |
| `0x7800_0000_0000` | Its size | The [archive](archive.md), only for `init`, and only for reading |

If a program lets the server choose, it gets an address from `0x2000_0000_0000` on.

### The limit

Every program has a limit, in Pages. It is chosen when the program is made. Towards it count:

- each Page of its ranges, also if it has not been used yet, and also if others share it
- 2 for each PageTable that its ranges need, because a PageTable has 8 KiB
- what the root program needs for the program itself: Thread, address space, stack and slots

`usage` returns the sum. Pages that *another* program shares with it do not count, but the PageTables for them do. A program can have at most 128 ranges. Two neighbouring ones with the same access are one, unless one of them is shared by somebody else.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x1_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0x1_0010` | [`map`](#map) | Makes a new range |
| 17 | `0x1_0011` | [`unmap`](#unmap) | Gives memory back |
| 18 | `0x1_0012` | [`share`](#share) | Allows another program to use a range |
| 19 | `0x1_0013` | [`map_shared`](#map_shared) | Makes a range out of what another program shares |
| 20 | `0x1_0014` | [`usage`](#usage) | Says how much memory the program has |

There is no `buffer`, and no operation waits. The protocol has no errors of its own. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The sections below list the other errors in the order in which they count.

Wherever a request names a range by address and `pages`, the address is a multiple of 4,096, `pages` is from 1 to 256, and all of it lies in the part that is free for `map`. Otherwise the address or `pages` is an `InvalidArgument`. If each is right alone, but the end is too high, that is an error of the address. The runtime splits larger ranges.

## map

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address, or 0 for any | `pages` | `access` | 0 |
| Answer | The address | 0 | 0 | 0 |

Errors, in order:

1. Something in the range is in use: `AlreadyExists`.
2. The program would have more than its limit, or more than 128 ranges: `LimitReached`.
3. There is not enough free RAM: `OutOfMemory`. This also happens if no place is left for a range at any address.

If it fails, nothing has changed.

**Example:** `map(0, 16, 3)` returns `0x2000_0000_0000` in a new program. `usage` is then higher by 22: 16 Pages, and three PageTables.

## unmap

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address | `pages` | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

It has no other errors. Pages that are in no range are skipped, so doing it twice does no harm. The Pages count no more, and what they held is lost. PageTables go on counting if a Page is left in them, and otherwise not.

- If the program [shares](#share) one of the Pages, the whole share ends, and the other program loses all Pages of it.
- If the Pages belong to another program, only this program stops using them. That works for the whole share or not at all: `unmap` for a part of it ends the whole range.

## share

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address | `pages` + `access` × 2^32 | The number of the other program | 0 |
| Answer | The number of the share | 0 | 0 | 0 |

The other program can then map the Pages with [`map_shared`](#map_shared). Both see the same memory from then on. The Pages count for the one that shares them.

Errors, in order:

1. `access` is not 1 or 3: `InvalidArgument` with 2 in word 1. Programs do not share code.
2. A part of the range is no memory of this program, or belongs to another one: `NotFound`.
3. The range does not allow this access: `NotAllowed`.
4. The other program does not run, or is this program itself: `NotFound`.
5. The program shares 128 ranges already: `LimitReached`.

Numbers of shares are never used twice. A share ends when one of the two programs ends, or when the owner uses `unmap`.

**Why two requests:** both programs must agree. The owner says who may use the Pages, and the other one where it wants them. Otherwise a program could put memory into another one that has never asked for it.

## map_shared

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The number of the share | The address, or 0 for any | 0 | 0 |
| Answer | The address | `pages` | `access` | 0 |

Errors, in order:

1. The address is not valid, or the range would go too far: `InvalidArgument` with 2 in word 1.
2. No program shares this with the caller: `NotFound`. The answer does not say whether the number exists.
3. The caller has mapped it already, or something in the range is in use: `AlreadyExists`.
4. The PageTables would exceed the limit, or there are 128 ranges already: `LimitReached`.
5. There is not enough free RAM for the PageTables: `OutOfMemory`.

After `unmap`, the caller can map the share again, as long as it exists.

**If the share ends,** the range stays, but its Pages are gone. A write gets a new Page full of zeros, which counts for the writer from then on. Any other access ends the program. [The protocol](protocol.md#the-buffer) explains why. If the new Page exceeds the limit, or no RAM is free, the write ends the program too.

## usage

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | How many Pages count now | The limit | 0 | 0 |

It has no other errors.

## Example

Program 7 is a server, and program 12 its client. They share one Page as a buffer.

| Step | Program | Request | Answer |
|---|---|---|---|
| 1 | 7 | `map(0, 1, 3)` | `0x2000_0000_0000` |
| 2 | 7 | `share(0x2000_0000_0000, 1 Page, access 3, 12)` | Share 31 |
| 3 | 13 | `map_shared(31, 0)` | `NotFound`: it is not for this program |
| 4 | 12 | `map_shared(31, 0)` | `0x2000_0000_0000`, 1, 3. The address is the same as in program 7 only by accident |
| 5 | 12 | Writes 42 to its address | Program 7 reads 42 |
| 6 | 7 | Ends | |
| 7 | 12 | Writes 43 to its address | It gets a new Page, and goes on |
