# The disk

A disk server reads and writes the blocks of one disk, or of one [partition](partitions.md). It is an ordinary program, offers the service `disk`, and speaks protocol 13, version 2. It knows nothing about files: [the file server](files.md) makes them out of the blocks.

There are three, and [`init`](init.md#the-disk) starts the one that fits:

| Program | For | What it serves |
|---|---|---|
| `disk` | Virtio disks, which only virtual computers have | The whole disk |
| [`nvme`](#nvme) | NVMe disks, which most computers have today | One partition, and never anything outside of it |
| [`stick-disk`](stick-disk.md) | USB sticks | The same. It has no device of its own, so what this page says about resets, interrupts and RAM is not for it. Its page lists the other differences |

This page says "the server" for all. What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** other kinds of disks, several disks at the same time, and telling the disk which blocks are free.

## Who may use it

Whoever may connect to the name `disk`, which is only `files`. The server has room for one client. For another one, `buffer` fails with `LimitReached` until the first has ended. Before the server answers that, it asks [`next_gone`](process-server.md#next_gone), so a new `files` gets the place of a crashed one.

**What a client has begun goes on after its end.** So a new client gets its buffer only when the disk has finished all of that, or has been reset. Otherwise, a late `begin_write` of the old one could replace a block that the new one has written since. For the new client, all places are free. What the next `flush` has to report belongs to the disk and not to the client: if a write of the old one has failed or can be lost, the first `flush` of the new one fails.

`init` gives the server all areas with registers of the disk, and one [interrupt](devices.md#interrupts) from 128 on. It makes it [the driver of the device](process-server.md#give_device), also at [`pci`](pci.md).

**Without an [IOMMU](device-spaces.md), the driver must be trusted like the kernel,** because the disk writes wherever the driver says. With one, a mistake in the driver can damage only its own RAM and what is on the disk.

## Blocks

A block has 4,096 bytes. The first one of the disk or partition has the number 0. If the size is no multiple of 4,096, the rest at the end is not used.

**A disk can lie about being finished.** It keeps what was written in a cache at first, and stores it later in any order. If the power fails, some blocks are new then, and others still old, even if they were written earlier. Only `flush` makes sure that everything before it is stored. A disk without such a cache needs no `flush`, and the server answers it as soon as all writes before it are finished.

## Several requests at the same time

A fast disk works on many requests at once. So a client does not wait for each one: it **begins** a request, does something else, and **finishes** it later.

The buffer has 128 Pages. They are 8 **places** with 16 Pages each, numbered from 0. Place 3 begins at byte 196,608. Each request uses one place:

| State of a place | Until |
|---|---|
| Free | `begin_read` or `begin_write` names it, and succeeds |
| Taken | `finish` names it, and gets its answer, also `DiskFailed` |

- **Requests that are not finished have no order.** The disk can carry them out in any order, also at the same time. If two of them name the same block and one is a write, a read can bring the old block, the new one or a mixture, and either write can win. A client that needs an order calls `finish` for the first one before it begins the second.
- **A write takes its blocks at once.** The server has copied them out of the buffer before it answers `begin_write`. The client can change the place then, but not use it for another request before `finish`.
- **A read brings its blocks with `finish`.** Before that, the place can hold anything.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0xd_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0xd_0001` | `buffer` | The same. The buffer has 128 Pages |
| 16 | `0xd_0010` | [`size`](#size) | Says how large the disk is |
| 19 | `0xd_0013` | [`flush`](#flush) | Waits until everything written is stored |
| 20 | `0xd_0014` | [`begin_read`](#begin_read-and-begin_write) | Begins to read blocks |
| 21 | `0xd_0015` | [`begin_write`](#begin_read-and-begin_write) | Begins to write blocks |
| 22 | `0xd_0016` | [`finish`](#finish) | Waits for the request at one place |

There are no operations 17 and 18. In version 1, they read and wrote blocks at once.

**No operation waits for a program,** but some wait for the disk. While the server gets the disk ready, everybody waits, also for `describe`.

| Operation | Waits for |
|---|---|
| `describe` | Nothing else |
| `size`, `begin_read`, `begin_write`, `flush` | The disk to become ready, if it is not |
| `buffer` | What an earlier client has begun |
| `flush`, `finish` | What this client has begun, and `flush` also until it is stored |

**If the disk does not answer within 5 seconds, a request fails with `DiskFailed`.** For a read or write, the time counts from its begin, also if nobody has called `finish` yet. A `flush` has 5 seconds from the moment at which all writes before it are finished. The server looks at the disk once more before it gives up, so a request that has ended by then counts as ended.

Getting ready also has 5 seconds, with the reset before it. An NVMe disk can ask for more in its registers, and then gets what it asks for, but at most 20 seconds. That includes reading the table of the partitions. If the disk does not become ready although the reset has worked, only this request fails, and the next one tries again.

**After that, the disk can still write into the RAM of the old request.** So the server resets it, and waits until it says that this is done. Only then does it use this RAM again, and gets the disk ready for the next request. A reset ends every other request in progress too, and each of them fails with `DiskFailed`. If the disk does not finish the reset in that time, it is given up: every later request that needs the disk fails with `DiskFailed`, and only `describe` and `buffer` still work. `finish` also still says how a request has ended that was over before. The same goes for a virtio disk that has another size after a reset.

For these times, the server sets an [alarm](clock.md#alarm). It also watches `clock`. If that ends, it sets the alarm again at the new one, for the full time. Without a clock, it counts with [the counter of the processor](process-server.md#clock_rate) and looks at the disk again and again.

**If the server itself ends,** the client gets [`Gone`](protocol.md#errors). Everything that it had begun, and every write since the last successful `flush`, can be lost then. At the new server, all places are free. So the client must not call `flush` there for writes that the old one had taken, because the new one knows nothing of them and would succeed.

Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The protocol has these errors of its own:

| Number | Name | Means |
|---|---|---|
| 100 | `DiskFailed` | The disk reports an error, or does not answer. After a write, each of the blocks can be old, new or a mixture |
| 101 | `ReadOnly` | The disk cannot be written |

## size

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | How many blocks the disk or partition has | 1 if it can be written, otherwise 0 | 0 | 0 |

Error: `DiskFailed`.

## begin_read and begin_write

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The first block | How many blocks, 1 to 16 | The place, 0 to 7 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The first block is at the start of the place, and the others follow. The answer says that the request has begun, and nothing about its success.

Errors, in order. After each of them, the place is as it was before:

1. The caller has no buffer: `NotAllowed`.
2. The number of blocks is not from 1 to 16: `InvalidArgument` with 2. The place is above 7: 3.
3. The place is taken: `AlreadyExists`.
4. The disk does not become ready: `DiskFailed`.
5. A block lies behind the end of the disk or partition: `InvalidArgument` with 1.
6. For `begin_write`: `ReadOnly`.

## finish

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The place, 0 to 7 | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Waits until the request at this place has ended, and frees the place. After a read, its blocks are in the buffer.

Errors, in order:

1. The caller has no buffer: `NotAllowed`.
2. The place is above 7: `InvalidArgument` with 1.
3. The place is free: `NotFound`.
4. The request has failed: `DiskFailed`. The place is free then too. After a read, it can hold anything.

**A write that has finished is not stored for certain.** Only `flush` does that.

## flush

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The server waits for all writes that have begun, and then tells the disk to store everything. After the answer, all of them are stored. Their places stay taken until `finish`.

**When the answer comes, no write is in progress any more, also if it is an error.** The only exception is a disk that has been given up, which nobody uses again. Otherwise a write from before could land on a block that the client has used for something else since.

**So a client can begin many writes and look at one answer:** `flush` fails if any write has failed that began after the last `flush`. The client learns with `finish` which one it was.

If the server has had to reset the disk after a write that no `flush` has covered yet, nobody knows whether the cache of the disk has survived. So the next `flush` fails, even if the disk works again. That is not so for a disk without a cache. **After a `flush` that has failed,** the next one counts only for writes that have begun since.

Errors, in order: the caller has no buffer: `NotAllowed`. A write has failed, or the disk does not store everything: `DiskFailed`. Then nobody knows which blocks are stored.

## Settings

The server expects a [start page](start-page.md#settings-for-servers) with these settings:

| Name | For | Means | Built in |
|---|---|---|---|
| `interrupt` | Both | The number of its interrupt, from 128 to 175 | 128 |
| `reset` | Both | `yes`: only [reset the disk](#after-a-crash), and end. `no`: serve | `no` |
| `look` | `nvme` | `yes`: if `reset` is `no`, only say with [the code at the end](#how-a-disk-server-ends) whether the disk has a partition to use. `no`: serve | `no` |
| `limited` | `disk` | `yes`: an [IOMMU](device-spaces.md) translates every address that the disk uses. `no`: the disk uses physical addresses | `no` |
| `partition` | `nvme` | The number of [the partition to use](partitions.md#which-partition-is-used), such as `1b4e28ba-2fa1-41d2-883f-0016d3cca427` | None |
| `boot-disk` | `nvme` | The number of the disk from which Hyle has started, in the same form | None |

It finds out from [the settings of its device](pci.md#read_setting) where the registers are.

**A virtual disk can go around the IOMMU.** Then it takes each address as a physical one, and would write into the RAM of somebody else. A virtio disk that does not do this offers the feature `VIRTIO_F_ACCESS_PLATFORM`. With `limited=yes`, `disk` uses only such a disk. It never switches another one on, and every request that needs it fails with `DiskFailed`. NVMe has no such feature: its disks always use the addresses that the IOMMU translates.

## NVMe

`nvme` gets the disk ready and [looks for the partition](partitions.md#which-partition-is-used) before it offers its service. For all of that, it has 25 seconds.

| What it finds | What it does |
|---|---|
| One partition that it may use | It offers `disk`, and serves this partition. With `look=yes`, it resets the disk and ends with the code 0 |
| None | It writes the reason to the log, resets the disk, and ends with the code 2 |
| A disk that it [cannot use](#nvme), or a setting that is no number of this kind | The same |
| An error while it reads the table, or no answer in time, also to a reset | It writes the reason to the log, and ends with the code 1. Nobody knows then what is on the disk |

It uses the active namespace with the lowest number. A namespace is what NVMe calls a disk within a disk, and most have only one. `size` says that it cannot be written if the disk reports it as protected.

It cannot use a disk whose sectors have neither 512 nor 4,096 bytes, or carry additional bytes for checks, or that needs memory in pieces larger than 4,096 bytes.

**The server adds the start of the partition to each block itself,** and checks every command once more before it reaches the disk: its first and its last sector must lie in the partition. It reads the table of the partitions, and never writes there.

After each reset later on, it reads the table again. All rules must still hold, and the number of the disk must be the same, and also the number, the type, the first and the last sector of the partition. Otherwise, the disk is given up. If the table cannot be read, only this request fails, and the next one tries again.

## After a crash

If the driver crashes, the disk can still be writing into its RAM. Switching the device off keeps it from beginning something new, but not every device says when it has finished the rest. A reset ends everything: the driver writes 0 to a register of the device, and the device says when nothing is on its way any more.

So `init` starts the same program once with `reset=yes`, before the real one. It does nothing but this reset, never switches the device on, and ends with the code 0. If the device does not answer [in time](#operations), the code is 1. Then the RAM of the old driver [stays unused](init.md#when-a-program-ends), if the device is not limited.

**An IOMMU does not make this reset superfluous.** The new driver has the same device. A command from the old one that is still in the device would write to an address that means something else for the new one.

**A reset must not begin too early.** For NVMe, nobody knows what happens if a driver switches a disk off that is still being switched on. So if the old driver has crashed in between, the new one first waits until the disk is ready or reports a fatal error, and only then resets it. For both together, `nvme` has 25 seconds.

## How a disk server ends

| Code | Means | Can the disk still write to RAM? |
|---|---|---|
| 0 | `reset=yes` or `look=yes` has succeeded | No |
| 1 | The disk has not answered in time, or `nvme` could not read the table | Perhaps |
| 2 | `nvme` has found nothing for Hyle, or cannot use the disk | No |
| 3 | The server cannot start, such as when it does not get its interrupt | Perhaps, if an earlier driver has crashed |

After a crash, it is always "perhaps". [`init`](init.md#the-disk) says what follows from each.

## Example

Program 9, `files`, replaces the blocks 700 to 731. Block 0 says where the current version is. All places are free at first.

| Step | Request | In the buffer | Answer |
|---|---|---|---|
| 1 | `buffer(…)` | | 128 Pages |
| 2 | `size()` | | 262,144 blocks, which is 1 GiB, and 1 |
| 3 | `begin_write(9000, 16, 0)` | The first half of the new version, at an unused part of the disk | Success. Place 0 is taken |
| 4 | `begin_write(9016, 16, 1)` | The second half | Success. The disk works on both |
| 5 | `flush()` | | Success. Both writes have ended well, and are stored for certain |
| 6 | `finish(0)`, `finish(1)` | | Success at once. Both places are free |
| 7 | `begin_write(0, 1, 0)` | "The current version begins at block 9000" | Success |
| 8 | `flush()`, `finish(0)` | | Success. After a power cut before this point, one of the two versions counts, and never a mixture |
