# Design: from the disk into a program

This page follows one block from the disk into the buffer of a program. It is for readers who know Rust, but have never written a driver. [The disk](../spec/disk.md) and [PCI Express](../spec/pci.md) say what the two servers promise.

**Not done:** nobody has tried this on a real computer. The driver speaks only virtio, the kind of disk that virtual computers such as QEMU have. **Without an [IOMMU](../spec/device-spaces.md), nothing limits where the disk writes in RAM.** A mistake in this driver can then damage every program, and the kernel too. With one, the disk reaches only the RAM that its driver has asked for.

## Who takes part

```text
 files ──► disk ──► clock
            │ ▲
            │ └── registers, RAM and an interrupt ──► the device
            └──► pci ──► the settings of all devices
```

An arrow points from a client to its server. `files` knows files, `disk` knows blocks, and `pci` knows which devices there are.

The driver and the device are two machines that run at the same time. They have three ways to reach each other:

| Way | Who uses it | For |
|---|---|---|
| **Registers** | The driver reads and writes addresses that lead to the device, and not to RAM | Getting ready, and "there is work" |
| **RAM** | Both read and write the same Pages | The requests, the answers and the blocks |
| **Interrupt** | The device | "Something is finished" |

Registers are slow, because each access travels to the device and back. So all blocks go through RAM, and the processor does not carry them. That is called DMA, direct memory access.

**Most of `disk` knows nothing about virtio.** It consists of three libraries, so that a server for another kind of disk, or a driver for another virtio device, needs only a part of its own:

| Library | Knows |
|---|---|
| `user/block-server` | The protocol, the client, the 8 places, the times, and when to give up |
| `user/virtio` | What all virtio devices have in common: finding the registers, and getting ready |
| `user/disk` | Virtio disks: their size and limits, and the queue with its requests |

Between the first and the last is the trait `Driver`. The first library says "begin to read these blocks, as number 3" or "begin a reset". The last one says "number 3 has ended well" or "the reset is done". Only the first one ever waits.

## Finding the registers

Every PCI device has 4,096 bytes of **settings**, which are the same for all kinds of devices. Only `pci` can reach them. `disk` asks it with `read_setting`.

Two things in there matter:

- **Six numbers for areas.** Each one is the physical address of an area with registers. The firmware has chosen it. An address with 64 bits takes two of the six.
- **A list of capabilities.** Each entry says what it is, and where the next one is. A virtio device has one entry for each group of its registers: "group 1 is in area 4, from byte 0 on". Another entry says where the table for interrupts is.

For the disk of QEMU, this comes out:

| Group | Area | From | Used for |
|---|---|---|---|
| Common | 4 | `0x0000` | The features, the status and the place of the queue |
| Disk | 4 | `0x2000` | How many blocks there are |
| Notify | 4 | `0x3000` | "There is work" |
| Table for interrupts | 1 | `0x0000` | Which value the device writes where to interrupt |

The list can be damaged, and can even lead back to its start. So the driver follows at most 48 entries, which is all that fits. It refuses a group that is too small or lies in no area. The root program maps only the Pages that belong to this disk, so a wrong address cannot lead into another device.

## Getting ready

This happens at the first request:

1. **Reset.** The driver writes 0 to the status, and waits until it reads 0. Now the device knows nothing of an earlier driver.
2. **Features.** The device offers a list, and the driver accepts what it knows: version 1 of virtio, `flush`, "cannot be written", and two limits for requests.
3. **Interrupt.** The driver asks the root program for the message, with [`interrupt_message`](../spec/process-server.md#interrupt_message), and writes it into the table.
4. **Switch on.** `pci` lets the device use RAM. This comes only after the reset, so nothing old can be written any more.
5. **Queue.** The driver says where the queue is in RAM, and which message belongs to it.
6. **Size.** The driver reads how large the disk is, and sets the status to "ready".

The RAM comes from `device_pages`. The driver gets two addresses for each piece: one for itself, and one for the device, which knows nothing about AddressSpaces. The queue has one Page. Each place in the buffer of `files` has 16 more for its blocks, in four pieces of four Pages. The driver gets them when a request uses that place for the first time, so there are at most 129.

## The queue

The queue has three parts, all in one Page:

| Part | Who writes it | Holds |
|---|---|---|
| **Descriptors** | The driver | Pieces of RAM: an address, a length, "the device may write here", and the number of the next piece |
| **Available ring** | The driver | The first descriptor of each new request, and how many requests there have been |
| **Used ring** | The device | The first descriptor of each finished request, how many bytes it has written, and how many are finished |

A request is a chain of descriptors. The first one leads to a header, which says what to do and where on the disk. Then come the pieces for the blocks. The last one leads to a single byte for the result.

**Several requests are in the queue at the same time.** Each has descriptors, a header and a result of its own. The Page has room for 64 descriptors. That is enough for 8 requests with 16 blocks each and a `flush`, which need 50. If a device allows fewer, the driver keeps what does not fit, and sends it when others have ended.

**The order matters.** The device can look at the queue at any moment. So the driver writes the descriptors first, then the entry in the available ring, and the new count last. `keep_order` between them makes sure that the device sees them in this order.

## Example: two requests at the same time

`files` calls `begin_read(700, 5, 0)`: it wants 5 blocks from block 700 on, at place 0. Then it calls `begin_write(40, 1, 3)`: the block at place 3 goes to block 40. Eight requests are finished already.

The Page with the queue has the address `0x0123_4000` for the device. The RAM for place 0 begins at `0x0123_5000`, and that for place 3 at `0x0124_5000`.

A block has 4,096 bytes, but virtio counts sectors of 512 bytes. So the read begins at sector 5,600 and has 20,480 bytes. That is more than one piece of four Pages, so it needs two. The driver builds each chain from its end, because each descriptor names the next one:

| Descriptor | Address | Length | Device writes | Next |
|---|---|---|---|---|
| 0 | `0x0123_4e00`, the result of place 0 | 1 | Yes | |
| 1 | `0x0123_9000` | 4,096 | Yes | 0 |
| 2 | `0x0123_5000` | 16,384 | Yes | 1 |
| 3 | `0x0123_4c00`, the header of place 0: read, from sector 5,600 | 16 | No | 2 |
| 4 | `0x0123_4e03`, the result of place 3 | 1 | Yes | |
| 5 | `0x0124_5000` | 4,096 | No | 4 |
| 6 | `0x0123_4c30`, the header of place 3: write, from sector 320 | 16 | No | 5 |

The last two columns say how many requests are in the available ring and in the used ring:

| Step | Who | Does | Available | Used |
|---|---|---|---|---|
| 1 | Driver | Writes descriptors 0 to 3, the header, and `0xff` as the result, which means "none yet" | 8 | 8 |
| 2 | Driver | Puts descriptor 3 into the available ring, and counts | 9 | 8 |
| 3 | Driver | Writes 0, the number of the queue, to the notify register. Sets an alarm for 5 seconds, and answers `begin_read` | 9 | 8 |
| 4 | Driver | Copies the block at place 3, does the same with descriptors 4 to 6, and answers `begin_write` | 10 | 8 |
| 5 | Device | Is done with the write first. Writes 0 as its result, notes "descriptor 6, 1 byte" in the used ring, and counts | 10 | 9 |
| 6 | Device | Writes `0xc0` to `0xfee0_0000`. That is its message, and arrives as interrupt 128. The kernel signals the driver | 10 | 9 |
| 7 | Driver | Checks the answer, and remembers that place 3 has ended well. Nobody has asked yet | 10 | 9 |
| 8 | Driver | Gets `finish(0)`. The read is not over, so it keeps the answer, and sleeps | 10 | 9 |
| 9 | Device | Writes 20,480 bytes into the two pieces and 0 as the result, notes "descriptor 3, 20,481 bytes", and interrupts | 10 | 10 |
| 10 | Driver | Checks the answer, copies the 5 blocks to place 0 in the buffer of `files`, and answers `finish(0)` | 10 | 10 |

A later `finish(3)` gets its answer at once. Now all 7 descriptors are free again.

**Why copy?** The buffer of `files` is ordinary shared memory. If the device wrote there directly, a disk that comes too late would write into the memory of a program that has ended long ago. So only the driver has RAM that the device knows, and this RAM is never used for anything else.

`flush` has only a header and a result. The driver sends it when all writes before it have ended, because a virtio disk stores only those for certain.

## The driver believes nothing

The device can write anything into the shared RAM. The driver reads only four numbers from there, and compares each one with what it expects:

| Number | Must be |
|---|---|
| How many requests are finished | At most as many more as there are in progress |
| The descriptor | The first one of a request in progress |
| How many bytes were written | At most 20,481 for the read here, and at most 1 for the write |
| The result | 0 for success, 1 or 2 for an error |

It uses none of them as an index or a length. The descriptor only says which entry in its own list is meant, and that list says everything else. If a number makes no sense, nobody knows any more which requests are over. Then all in progress fail with `DiskFailed`, and the device gets a reset. An error, or fewer bytes than it should have read, is `DiskFailed` for this request only.

## Waiting, but not for ever

Each request has a time of its own, from its begin on. The server sets one alarm, for the time that ends first.

**It sleeps in the loop in which it also receives requests.** So `files` can begin something new while the disk works on the rest. `finish`, `flush`, and `buffer` for a new client can have to wait. The server keeps their answers, and goes on. After each request and each signal, it looks at the queue, and sends every answer that is due:

| Wakes up because of | Does |
|---|---|
| A request | Begins it, or answers it, or keeps the answer |
| The interrupt | Looks at the queue |
| The alarm | Looks once more, and gives up if 5 seconds are over. Signals can come without a reason, so it checks the time |
| The end of `clock` | Connects to the new one, and sets the alarm again for the full time |
| The end of `files` | Frees the buffer. What has begun goes on, and a new client gets its buffer only after that |

An interrupt that gets lost costs up to 5 seconds, but no data.

**In two cases, it answers nobody meanwhile:**

- **While the disk gets ready.** Without a disk, there is nothing else to do.
- **Without a clock,** because nobody would wake it. Until there is one again, it looks at the disk and at the counter of the processor in turns, until nothing is in progress any more.

## After a time-out

The device has not answered in 5 seconds, but it still knows the addresses of the pieces. It can write there in the next second, or in the next minute. If the driver used them for a new request, old and new blocks could mix without anybody noticing.

1. The driver writes 0 to the status, which begins a reset. That ends every other request too, so all of them fail with `DiskFailed`.
2. At the next request that needs the disk, the driver waits until the status reads 0. Before that, it does not touch the shared RAM.
3. It gets the disk ready as at the start, with the same RAM.

If the status is not 0 after another 5 seconds, the driver gives the disk up: every later request that needs it fails. The same happens if the disk has another size then, because it is not the same one.

**The reset can cost blocks that were written already.** A disk keeps them in its cache until a `flush`, and nobody promises that the cache survives. So the server remembers whether a write has ended since the last `flush`. If so, the next `flush` fails, also if a new `files` calls it.

**If the driver itself crashes,** nobody knows the state of the device. `pci` switches it off, so it begins nothing new. Then `init` starts `disk` with `reset=yes`, which only resets the device, waits for the end of that, and ends. Only after that, the root program uses the Pages of the old driver for something else.

## How it is tested

The two libraries make no system calls, except for the module that starts the program. Traits stand for the device, its registers and the signals. In the tests, a disk on paper takes their place. It carries out several requests in any order, checks every step of the driver, and knows ten ways to misbehave: wrong counts, wrong lengths, no answer, an answer after the time-out, and others. It also makes sure that nobody changes the RAM of a write in progress.

Random tests mix all of that with several requests at a time, and with clocks and clients that crash. They compare every answer and all blocks with a model.

`pci` has the same kind of tests, with settings on paper. The two programs around the libraries, and everything with a real device, run only in QEMU.
