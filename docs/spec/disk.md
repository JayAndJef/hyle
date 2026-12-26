# The disk

The server `disk` reads and writes the blocks of one disk. It is an ordinary program, offers the service `disk`, and speaks protocol 13, version 1. It knows nothing about files: [the file server](files.md) makes them out of the blocks.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** disks other than virtio, which only virtual computers have. Several disks, several requests at the same time, and telling the disk which blocks are free.

## Who may use it

Whoever may connect to the name `disk`, which is only `files`. The server has room for one client. For another one, `buffer` fails with `LimitReached` until the first has ended. Before the server answers that, it asks [`next_gone`](process-server.md#next_gone), so a new `files` gets the place of a crashed one at once.

`init` gives the server all areas with registers of the disk, and one [interrupt](devices.md#interrupts) from 128 on. It makes it [the driver of the device](process-server.md#give_device), also at [`pci`](pci.md).

**Without an [IOMMU](device-spaces.md), the driver must be trusted like the kernel,** because the disk writes wherever the driver says. With one, a mistake in the driver can damage only its own RAM and what is on the disk.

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

**No operation waits for a program,** but all apart from `describe` and `buffer` wait for the disk. The server offers its service at once and gets the disk ready afterwards, so the first request can take longer. If the disk does not answer within 5 seconds, the request fails with `DiskFailed`. The time counts from the start of the request and covers everything that it needs, also getting the disk ready.

**After that, the disk can still write into the RAM of the old request.** So the server resets it, and waits until it says that this is done. Only then does it use this RAM again, and gets the disk ready for the next request. If the disk does not finish the reset within 5 seconds either, every later request fails with `DiskFailed`.

For the 5 seconds, the server sets an [alarm](clock.md#alarm). It also watches `clock`. If that ends, it sets the alarm again at the new one, for the full time. Without a clock, it counts with [the counter of the processor](process-server.md#clock_rate) and looks at the disk again and again.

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

If the server has had to reset the disk since then, such as after 5 seconds without an answer, nobody knows whether its cache has survived. So the next `flush` fails, even if the disk works again. **After a `flush` that has failed,** the next one counts only for what has been written since.

Errors, in order: the caller has no buffer: `NotAllowed`. The disk does not store it: `DiskFailed`. Then nobody knows which blocks are stored.

## Settings

The server expects a [start page](start-page.md#settings-for-servers) with these settings:

| Name | Means | Built in |
|---|---|---|
| `interrupt` | The number of its interrupt, from 128 to 175 | 128 |
| `reset` | `yes`: only reset the disk, and end. `no`: serve | `no` |
| `limited` | `yes`: an [IOMMU](device-spaces.md) translates every address that the disk uses. `no`: the disk uses physical addresses | `no` |

It finds out from [the settings of its device](pci.md#read_setting) where the registers are.

**A virtual disk can go around the IOMMU.** Then it takes each address as a physical one, and would write into the RAM of somebody else. A disk that does not do this offers the feature `VIRTIO_F_ACCESS_PLATFORM`. With `limited=yes`, the server uses only such a disk. It never switches another one on, and every request that needs it fails with `DiskFailed`.

## After a crash

If the driver crashes, the disk can still be writing into its RAM. Switching the device off keeps it from beginning something new, but not every device says when it has finished the rest. A reset ends everything: the driver writes 0 to the status of the device, and the device answers with 0 when nothing is on its way any more.

So `init` starts the program `disk` once with `reset=yes`, before the real one. It does nothing but this reset, never switches the device on, and ends with the code 0. If the device does not answer within 5 seconds, the code is 1. Then the RAM of the old driver [stays unused](init.md#when-a-program-ends), if the device is not limited.

**An IOMMU does not make this reset superfluous.** The new driver has the same device. A command from the old one that is still in the device would write to an address that means something else for the new one.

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
