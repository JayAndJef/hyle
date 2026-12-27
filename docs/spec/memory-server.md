# The memory server

The memory server gives programs memory at the addresses they ask for, and lets them share it. It is a part of the root program and speaks protocol 1, version 3.

What holds for all servers is in [The protocol for servers](protocol.md). How a program is started and ended is in [The process server](process-server.md).

**Not done:** changing the access of memory that is in use, and large Pages.

## The memory of a program

A program has **ranges** of memory: Pages in a row with the same access. Addresses outside all ranges cannot be used.

- **Pages come at the first use.** `map` only notes the range. When the program first uses a Page of it, that is a fault, and the root program supplies a Page full of zeros. The program notices nothing.
- **What `map` has promised, it keeps.** A Page counts from `map` on, not from its first use. The root program sets RAM aside for it at once, and makes the PageTables. If there is too little, or only in pieces that are too small, `map` fails. So a first use never fails for lack of RAM. Nobody can predict exactly when `OutOfMemory` comes.
- **A forbidden access ends the program:** an address outside all ranges, or a kind of access that the range does not allow. It counts as [crashed](process-server.md#how-a-program-ends).

### Access

`access` has the bits of the kernel's rights: 1 for Read, 2 for Write, 4 for Execute. Read must be there. Write and Execute together are not allowed, so that a program cannot be tricked into running what somebody has written. That leaves 1, 3 and 5.

### Addresses

| From | To | What |
|---|---|---|
| `0x1_0000` | `0x7000_0000_0000` | Free for `map`. The program's file lies here too |
| `0x7000_0000_1000` | `0x7000_0004_1000` | The stack, 64 Pages. The Page below stays empty, so using too much stack ends the program |
| `0x7800_0000_0000` | Its size, rounded up to whole Pages | A copy of the [archive](archive.md), only for [`init`](process-server.md#the-first-program-init), and only for reading |

If a program lets the server choose, it gets the lowest address from `0x2000_0000_0000` on where the whole range is free.

### The limit

Every program has a limit, in Pages. It is chosen when the program is made. [Copies](copies.md#the-pot) of a program share one limit with it, and what counts for all of them is added up. Towards it count:

- each Page of its ranges, also if it has not been used yet, and also if others share it
- 2 for each PageTable that its ranges need, because a PageTable has 8 KiB
- 2 for every 127 Pages, or a part of 127, of each range that *another* program shares with it. The root program needs that for its slots. The Pages themselves do not count
- the limits of the programs that it has created, and 80 for each of these that has ended without anybody asking for its result, as [the process server](process-server.md#what-a-program-gives-to-others) says
- 80 for the program itself, whether or not it can use AVX-512: 64 for the stack, 6 for its PageTables, 4 for the CapTable, 2 for the AddressSpace, 1 for the Thread, 1 for the objects of [`offer`](process-server.md#offer) and [`make`](process-server.md#make), and 2 for slots of the root program

`usage` returns the sum. It can reach the limit, but never exceed it. The root program also takes about 10 % of the RAM for itself when it starts. No program pays for that.

A program can have at most 128 ranges. At most 32 of them can be shared by other programs, at most 64 can be device memory, and at most 63 [RAM for a device](#device_pages). Stack and archive are not among them. Two neighbouring ranges with the same access are one, and are counted as one, unless one of them belongs to another program, is device memory, or is RAM for a device.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x1_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0x1_0010` | [`map`](#map) | Makes a new range |
| 17 | `0x1_0011` | [`unmap`](#unmap) | Gives memory back |
| 18 | `0x1_0012` | [`share`](#share) | Allows another program to use a range |
| 19 | `0x1_0013` | [`map_shared`](#map_shared) | Makes a range out of what another program shares |
| 20 | `0x1_0014` | [`usage`](#usage) | Says how much memory the program has |
| 21 | `0x1_0015` | [`map_device`](#map_device) | Makes a range out of the memory of a device |
| 22 | `0x1_0016` | [`device_pages`](#device_pages) | Makes a range of RAM that a device can use too |

There is no `buffer`, and no operation waits. The protocol has no errors of its own. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The sections below list the other errors in the order in which they count.

Wherever a request names a range by address and `pages`, the address is a multiple of 4,096, `pages` is from 1 to 256, and all of it lies in the part that is free for `map`. Otherwise the address or `pages` is an `InvalidArgument`. If each is right alone, but the end is too high, that is an error of the address. The runtime splits larger ranges.

## map

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address, or 0 for any | `pages` | `access` | 0 |
| Answer | The address | 0 | 0 | 0 |

Errors, in order:

1. `access` is not 1, 3 or 5: `InvalidArgument` with 3 in word 1.
2. Something in the range is in use: `AlreadyExists`.
3. The program would have more than its limit, or more than 128 ranges: `LimitReached`. If the server chooses the address, this is checked for the one that it has chosen.
4. There is not enough free RAM: `OutOfMemory`. This also happens if no place is left for a range at any address.

If it fails, nothing has changed.

**Example:** `map(0, 16, 3)` returns `0x2000_0000_0000` in a new program. `usage` is then higher by 22: 16 Pages, and three PageTables.

## unmap

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address | `pages` | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Error: a range would be split in two, and the program would then have more than 128: `LimitReached`. Nothing has changed then.

Pages that are in no range are skipped, so doing it twice does no harm. The Pages count no more, and what they held is lost. PageTables go on counting as long as a range needs them.

- If the program [shares](#share) one of the Pages, the whole share ends, and the other program loses all Pages of it.
- If one of the Pages belongs to another program, the whole range with it is gone from this program, also the Pages outside the request. The other program keeps its memory.
- The same goes for a Page of a device: the whole range is gone, as [`map_device`](#map_device) has made it.

## share

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address | `pages` + `access` × 2^32 | The number of the other program | 0 |
| Answer | The number of the share | 0 | 0 | 0 |

The other program can then map the Pages with [`map_shared`](#map_shared). Both see the same memory from then on. The Pages count for the one that shares them.

Errors, in order:

1. `access` is not 1 or 3: `InvalidArgument` with 2 in word 1. Programs do not share code.
2. A part of it is in no range of this program, in one that another program shares with it, or in one of device memory: `NotFound`.
3. The range does not allow this access: `NotAllowed`.
4. The other program does not run, or is neither a client nor a server of the caller, nor created by it: `NotFound`. A client is a program that has [connected](process-server.md#connect) to the caller.
5. The program shares 128 ranges already: `LimitReached`.

The same Pages can be shared several times, also with the same program. Each time is a share of its own.

Numbers of shares are never used twice. A share ends when one of the two programs ends, or when the owner uses `unmap`.

**Why two requests:** both programs must agree. The owner says who may use the Pages, and the other one where it wants them. Otherwise a program could put memory into another one that has never asked for it.

## map_shared

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The number of the share | The address, or 0 for any | 0 | 0 |
| Answer | The address | `pages` | `access` | 0 |

Errors, in order:

1. The address alone is not valid: `InvalidArgument` with 2 in word 1.
2. No program shares this with the caller: `NotFound`. The answer does not say whether the number exists.
3. The range would end too high: `InvalidArgument` with 2.
4. The caller has mapped it already, or something in the range is in use: `AlreadyExists`.
5. The caller would have more than its limit, more than 128 ranges, or more than 32 that others share: `LimitReached`.
6. There is not enough free RAM for PageTables and slots: `OutOfMemory`.

After `unmap`, the caller can map the share again, as long as it exists.

**If the share ends,** the range stays, but its Pages are gone:

- A write gets a new Page full of zeros, which counts for the writer from then on. [The protocol](protocol.md#the-buffer) explains why.
- Any other access ends the program. So does a write if the range does not allow it, if the new Page would exceed the limit, or if no RAM is free.
- In everything else, the range is still one that another program shares, also its new Pages. It is never joined with another one, counts as before, and `unmap` for a part of it ends all of it. Its Pages cannot be shared, or copied with `fill`.

## map_device

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The physical address | `pages` + `kind` × 2^32 | The address, or 0 for any | 0 |
| Answer | The address | 0 | 0 | 0 |

Makes a range out of [device memory](devices.md#device-memory) that `init` has [permitted](process-server.md#give_memory) this program to use. The program can read and write there, and execute nothing. `kind` is 0 for the registers of a device, or 1 for the memory of a screen, where the processor [collects writes](address-spaces.md#access).

The Pages are there at once, and not only at the first use. The root program never reads, writes or clears them, so the program finds what the device has there. They do not count towards the limit, apart from the PageTables that they need. They cannot be shared, or copied with `fill`. `unmap` for a part of the range ends all of it. After that, the program can map them again.

Errors, in order:

1. The physical address is not a multiple of 4,096, or is 2^47 or more: `InvalidArgument` with 1.
2. `pages` is not from 1 to 256, or `kind` is above 1: `InvalidArgument` with 2.
3. The address is not valid, or the range would end too high: `InvalidArgument` with 3.
4. Not all of these Pages lie in one range that the program may use, or they go beyond 2^47: `NotAllowed`. Two ranges directly behind each other are still two.
5. The program has mapped one of the Pages already, with either `kind`, or something in the target range is in use: `AlreadyExists`.
6. The program would have more than its limit, more than 128 ranges, or more than 64 of device memory: `LimitReached`.
7. The root program cannot keep the pieces for it: `LimitReached`. It divides device memory into pieces of 1 MiB, which start at multiples of 1 MiB, and can keep 63 for all programs together. A range needs every piece in which one of its Pages lies, and several ranges can lie in the same piece. If the pieces lie far apart, there can be fewer.
8. There is not enough free RAM for PageTables: `OutOfMemory`. This also happens if no place is left for the range at any address.

If it fails, nothing has changed.

**Example:** program 9 may use 1,000 Pages from `0x8000_0000` on, the memory of the screen.

| Step | Request | Answer |
|---|---|---|
| 1 | `map_device(0x8000_0000, 256 Pages, kind 1, 0)` | `0x2000_0000_0000` |
| 2 | The same for `0x8010_0000`, at the address `0x2000_0010_0000` | `0x2000_0010_0000`, right behind the first one |
| 3 | `map_device(0x803e_8000, 1 Page, kind 0, 0)` | `NotAllowed`: this is the first Page behind the 1,000 |
| 4 | `unmap(0x2000_0000_0000, 1 Page)` | Success. All 256 Pages of step 1 are gone |

## device_pages

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | How many Pages, 1 to 4 | The address, or 0 for any | 0 | 0 |
| Answer | The address | The address for the device | 0 | 0 |

Makes a range of RAM that the program can read and write, and that lies in one piece for the device too. A device needs addresses of its own kind: it knows nothing about AddressSpaces. The second address is meant for the device alone, and is a multiple of 4,096 below 2^39. If the device [is limited](process-server.md#give_device), nobody else can use it, and it says nothing about where the Pages are. Otherwise it is the physical one. A driver should not count on either. Only programs with [a device](process-server.md#give_device) can use this.

The Pages are there at once, are full of zeros, and count towards the limit like others. They cannot be shared, or copied with `fill`.

**If the device is limited,** the Pages are free at once after `unmap` and after the end of the program, as others are. The device reaches them no more then.

**Otherwise it can go on writing after its driver has ended.** So the root program does not use these Pages again, neither after `unmap` nor after the end of the program, until `init` says that [the device is off](process-server.md#device_is_off). Until then, they count for nobody, and [`memory`](process-server.md#memory) shows them as used. `unmap` for a part of the range ends all of it.

Errors, in order:

1. `pages` is not from 1 to 4: `InvalidArgument` with 1. The address is not valid, or the range would end too high: 2.
2. The program has no device: `NotAllowed`.
3. Something in the target range is in use: `AlreadyExists`.
4. The program would have more than its limit, more than 128 ranges, or more than 63 of this kind: `LimitReached`. If the device is not limited, those that it has ended with `unmap` count too.
5. There is not enough free RAM in one piece: `OutOfMemory`.

**Example:** a driver asks for 1 Page and gets `0x2000_0000_0000` and `0x1000_0000`. It writes a command to the first address, and tells the disk to read it from the second one.

## usage

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | How many Pages count now | The limit | How many of them count for programs that it has created, also those that have ended | 0 |

With [copies](copies.md#the-pot), all three numbers are those of the pot, and word 3 counts only programs from `create`.

It has no other errors.

## Example

Program 7 is a server, and program 12 has connected to it. They share one Page as a buffer.

| Step | Program | Request | Answer |
|---|---|---|---|
| 1 | 7 | `map(0, 1, 3)` | `0x2000_0000_0000` |
| 2 | 7 | `share(0x2000_0000_0000, 1 Page, access 3, 12)` | Share 31 |
| 3 | 13 | `map_shared(31, 0)` | `NotFound`: it is not for this program |
| 4 | 12 | `map_shared(31, 0)` | `0x2000_0000_0000`, 1, 3. The address is the same as in program 7 only by accident |
| 5 | 12 | Writes 42 to its address | Program 7 reads 42 |
| 6 | 7 | Ends | |
| 7 | 12 | Writes 43 to its address | It gets a new Page, and goes on |
