# The disk

The server `disk` reads and writes the blocks of one disk. It is an ordinary program, offers the service `disk`, and speaks protocol 13, version 1. It knows nothing about files: [the file server](files.md) makes them out of the blocks.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** disks other than virtio, which only virtual computers have. Several disks, several requests at the same time, and telling the disk which blocks are free.

## Who may use it

Whoever may connect to the name `disk`, which is only `files`. The server has room for one client. For another one, `buffer` fails with `LimitReached` until the first has ended.

`init` gives the server the registers of the disk, one [interrupt](devices.md#interrupts) from 128 on, and [the right to RAM for devices](process-server.md#allow_device_pages). [`pci`](pci.md) gives it the device.

**The driver must be trusted like the kernel,** because the disk writes wherever the driver says. It writes that to the log at its start.

## Blocks

A block has 4,096 bytes. The first one has the number 0. If the size of the disk is no multiple of 4,096, the rest at its end is not used.

**A disk can lie about being finished.** It keeps what was written in a cache at first, and stores it later in any order. If the power fails, some blocks are new then, and others still old, even if they were written earlier. Only `flush` makes sure that everything before it is stored. A disk without such a cache needs no `flush`, and the server answers it at once.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0xd_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0xd_0001` | `buffer` | The same. The buffer has 16 Pages |
| 16 | `0xd_0010` | [`size`](#size) | Says how large the disk is |
| 17 | `0xd_0011` | [`read`](#read-and-write) | Reads blocks into the buffer |
| 18 | `0xd_0012` | [`write`](#read-and-write) | Writes blocks from the buffer |
| 19 | `0xd_0013` | [`flush`](#flush) | Waits until everything written is stored |

**No operation waits for a program,** but all apart from `describe` and `buffer` wait for the disk. The server offers its service at once and gets the disk ready afterwards, so the first request can take longer. If the disk does not answer within 5 seconds, the request fails with `DiskFailed`. The server then starts the disk afresh for the next request.

Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The protocol has these errors of its own:

| Number | Name | Means |
|---|---|---|
| 100 | `DiskFailed` | The disk reports an error, or does not answer. After `write`, each of the blocks can be old, new or a mixture |
| 101 | `ReadOnly` | The disk cannot be written |

## size

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | How many blocks the disk has | 1 if it can be written, otherwise 0 | 0 | 0 |

Error: `DiskFailed`.

## read and write

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The first block | How many blocks, 1 to 16 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The first block is at the start of the buffer, and the others follow.

Errors, in order:

1. The caller has no buffer: `NotAllowed`.
2. The number of blocks is not from 1 to 16: `InvalidArgument` with 2.
3. The disk does not become ready: `DiskFailed`.
4. A block lies behind the end of the disk: `InvalidArgument` with 1.
5. For `write`: `ReadOnly`.
6. `DiskFailed`. After `read`, the buffer can hold anything.

## flush

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

After the answer, everything is stored for which `write` has been answered before.

Errors, in order: the caller has no buffer: `NotAllowed`. The disk does not store it: `DiskFailed`. Then nobody knows which blocks are stored.

## Example

Program 9, `files`, replaces block 700. Block 0 says where the current version is.

| Step | Request | In the buffer | Answer |
|---|---|---|---|
| 1 | `buffer(…)` | | 16 Pages |
| 2 | `size()` | | 262,144 blocks, which is 1 GiB, and 1 |
| 3 | `write(9000, 1)` | The new version, at an unused place | Success |
| 4 | `flush()` | | Success. The new version is stored for certain |
| 5 | `write(0, 1)` | "The current version is in block 9000" | Success |
| 6 | `flush()` | | Success. After a power cut before this point, one of the two versions counts, and never a mixture |
