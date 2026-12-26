# Design: from the disk into a program

This page follows one block from the disk into the buffer of a program. It is for readers who know Rust, but have never written a driver. [The disk](../spec/disk.md) and [PCI Express](../spec/pci.md) say what the two servers promise.

**Not done:** nobody has tried this on a real computer. The driver speaks only virtio, the kind of disk that virtual computers such as QEMU have. It sends one request at a time, so a fast disk waits for it most of the time. **Without an [IOMMU](../spec/device-spaces.md), nothing limits where the disk writes in RAM.** A mistake in this driver can then damage every program, and the kernel too. With one, the disk reaches only the RAM that its driver has asked for.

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

The RAM comes from `device_pages`. The driver gets two addresses for each piece: one for itself, and one for the device, which knows nothing about AddressSpaces. It has 17 Pages: one for the queue, and four pieces of four Pages for the blocks.

## The queue

The queue has three parts, all in one Page:

| Part | Who writes it | Holds |
|---|---|---|
| **Descriptors** | The driver | Pieces of RAM: an address, a length, "the device may write here", and the number of the next piece |
| **Available ring** | The driver | The first descriptor of each new request, and how many requests there have been |
| **Used ring** | The device | The first descriptor of each finished request, how many bytes it has written, and how many are finished |

A request is a chain of descriptors. The first one leads to a header, which says what to do and where on the disk. Then come the pieces for the blocks. The last one leads to a single byte for the result.

**The order matters.** The device can look at the queue at any moment. So the driver writes the descriptors first, then the entry in the available ring, and the new count last. `keep_order` between them makes sure that the device sees them in this order.

## Example: `read(700, 5)`

`files` wants 5 blocks from block 700 on. Eight requests are finished already. The Page with the queue has the address `0x0123_4000` for the device. The first two pieces for blocks are at `0x0123_5000` and `0x0123_9000`.

A block has 4,096 bytes, but virtio counts sectors of 512 bytes. So the request begins at sector 5,600 and has 20,480 bytes. That is more than one piece of four Pages, so it needs two.

| Descriptor | Address | Length | Device writes | Next |
|---|---|---|---|---|
| 0 | `0x0123_4800`, the header: read, from sector 5,600 | 16 | No | 1 |
| 1 | `0x0123_5000` | 16,384 | Yes | 2 |
| 2 | `0x0123_9000` | 4,096 | Yes | 3 |
| 3 | `0x0123_4810`, the result | 1 | Yes | |

| Step | Who | Does | Available | Used | Result |
|---|---|---|---|---|---|
| 1 | Driver | Writes header and descriptors, and `0xff` as the result, which means "none yet" | 8 | 8 | `0xff` |
| 2 | Driver | Puts descriptor 0 into the available ring, and counts | 9 | 8 | `0xff` |
| 3 | Driver | Writes 0, the number of the queue, to the notify register. Sets an alarm for 5 seconds, and sleeps | 9 | 8 | `0xff` |
| 4 | Device | Writes 20,480 bytes into the two pieces, and 0 as the result | 9 | 8 | 0 |
| 5 | Device | Notes "descriptor 0, 20,481 bytes" in the used ring, and counts | 9 | 9 | 0 |
| 6 | Device | Writes `0xc0` to `0xfee0_0000`. That is its message, and arrives as interrupt 128. The kernel signals the driver | 9 | 9 | 0 |
| 7 | Driver | Checks the answer, copies the 5 blocks into the buffer of `files`, and ends the alarm | 9 | 9 | 0 |

**Why copy?** The buffer of `files` is ordinary shared memory. If the device wrote there directly, a disk that comes too late would write into the memory of a program that has ended long ago. So only the driver has RAM that the device knows, and this RAM is never used for anything else.

`write` is the same with the copy at the start, and without "device writes" for the blocks. `flush` has only a header and a result.

## The driver believes nothing

The device can write anything into the shared RAM. The driver reads only four numbers from there, and compares each one with what it expects:

| Number | Must be |
|---|---|
| How many requests are finished | One more than before |
| The descriptor | 0 |
| How many bytes were written | For a read, 20,480 or 20,481 here. Otherwise 0 or 1 |
| The result | 0 for success, 1 or 2 for an error |

It uses none of them as an index or a length. What it needs itself, it keeps in its own memory. If a number makes no sense, the client gets `DiskFailed` and the device gets a reset. An error, or fewer bytes than it should have read, is also `DiskFailed`, but the device can go on.

## Waiting, but not for ever

The driver sleeps at its Notification. Three signals can wake it: the interrupt, the alarm of `clock`, and the end of a program that it watches. After each one, it looks at the queue again. So an interrupt that gets lost costs 5 seconds, but no data.

| Wakes up because of | Does |
|---|---|
| The interrupt | Looks at the queue |
| The alarm | Looks once more, and gives up if 5 seconds are over. Signals can come without a reason, so it checks the time |
| The end of `clock` | Connects to the new one, and sets the alarm again for the full time |
| The end of `files` | Finishes the request, and frees the buffer afterwards |

Without a clock, the driver cannot sleep, because nobody would wake it. Until there is one again, it looks at the disk and at the counter of the processor in turns.

`disk` answers nobody else meanwhile. That is fine, because `files` is its only client.

## After a time-out

The device has not answered in 5 seconds, but it still knows the addresses of the pieces. It can write there in the next second, or in the next minute. If the driver used them for a new request, old and new blocks could mix without anybody noticing.

1. The driver writes 0 to the status, which begins a reset. The client gets `DiskFailed` at once.
2. At the next request, the driver waits until the status reads 0. Before that, it does not touch the shared RAM.
3. It gets the disk ready as at the start, with the same RAM.

If the status is not 0 after another 5 seconds, the driver gives up for good: every later request fails.

**If the driver itself crashes,** nobody knows the state of the device. `pci` switches it off, so it begins nothing new. Then `init` starts `disk` with `reset=yes`, which only resets the device, waits for the end of that, and ends. Only after that, the root program uses the 17 Pages for something else.

## How it is tested

The library of `disk` makes no system calls. Three traits stand for the device, its registers and the signals. In the tests, a disk on paper takes their place. It checks every step of the driver, and knows eleven ways to misbehave: wrong counts, wrong lengths, no answer, an answer after the time-out, and others. A random test mixes them with clocks and clients that crash, and compares all blocks with a model.

`pci` has the same kind of tests, with settings on paper. The two programs around the libraries, and everything with a real device, run only in QEMU.
