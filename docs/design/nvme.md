# Design: from an NVMe disk into a program

NVMe is the way in which most computers talk to their disk today. This page follows one block from such a disk into the buffer of a program. [From the disk into a program](disk.md) explains registers, shared RAM and interrupts, and is worth reading first. [The disk](../spec/disk.md#nvme) and [Partitions](../spec/partitions.md) say what the server promises.

**Not done:** nobody has tried the driver on a real disk. Its tests use a disk on paper, which follows the specification and not the habits of real ones. The driver does not tell the disk before the power goes off, saves no power, and lends the disk no RAM for its own use, which cheap disks like to have. **Without an [IOMMU](../spec/device-spaces.md), nothing limits where the disk writes in RAM.**

## What is different from virtio

| | `disk` | `nvme` |
|---|---|---|
| The other side | A program in the host computer | A device with a processor and mistakes of its own |
| Whose blocks | All of them are for Hyle | One partition is for Hyle. The rest belongs to other systems |
| Queues | One, for everything | Two pairs: one about the disk itself, and one for blocks |
| A reset | Done within microseconds | Can take seconds, and must not begin at any time |

**So the greatest danger is a write to the wrong place.** The first part of this page is about that.

## No write leaves the partition

Only `src/command.rs` can build a command, because the fields of `Command` are private. One `enum` there lists all seven kinds: two that make queues, `Identify`, `Set Features` for the number of queues, `Read`, `Write` and `Flush`. The driver cannot format or erase a disk, because there is no word for it.

`Command::write` is the only function that builds a write. It needs a value of the type `Borders`, and the only way to one is `Borders::find`, which reads the table of the partitions. So before the partition is known, a write does not compile. The function checks the first and the last sector itself, whatever its caller has computed. With `look=yes`, or if the disk is protected, the borders say "not writable", and the function refuses everything.

The same number means "write" in one queue and "make a queue" in the other. So each queue refuses the commands of the other one.

## Getting ready

1. **Reset.** EN is the bit with which the driver switches the disk on, and RDY the one with which the disk answers. The driver reads both, because an earlier driver can have crashed at any moment:

   | EN | RDY | Means | The driver |
   |---|---|---|---|
   | 1 | 0 | The disk is being switched on | Waits. Nobody knows what happens if EN becomes 0 now |
   | 1 | 1 | It works | Sets EN to 0 |
   | 0 | 1 | It finishes what it has begun | Waits, and touches no RAM |
   | 0 | 0 | It is off | Goes on |

   If the disk reports a fatal error, RDY may never become 1. Then EN becomes 0 at once.
2. **Interrupt.** The driver writes [the message](../spec/process-server.md#interrupt_message) into the table of the device, and `pci` lets the disk use RAM.
3. **Switch on.** The driver says where the first pair of queues is, sets EN to 1, and waits for RDY. The disk says in a register how long that may take.
4. **Identify.** The disk describes itself: the longest command that it takes, whether it has a cache, its namespaces, and the size of a sector.
5. **The second pair of queues,** for blocks.
6. **The table of the partitions.** After a later reset, it must say the same as the first time.

The driver has 7 Pages of RAM of its own: one for each queue, one for descriptions and the table, and two for lists of addresses. Each place of the client has 16 more, in four pieces.

## A pair of queues

One queue holds commands of 64 bytes, which the driver writes and the disk reads. The other one holds answers of 16 bytes, the other way round. Both are rings: after the last entry comes the first one again.

- **Doorbells** are registers. The driver writes there how far it has filled the first queue, and how far it has read the second one.
- **The phase** is one bit in each answer. In the first round through the queue, new answers have a 1, in the second one a 0, and so on. So the driver sees in RAM whether an answer is new, without asking a register.
- **An entry for a command is free again** when an answer says that the disk has read it. One entry always stays empty, because a full ring would look like an empty one.

The disk answers in any order. Each command has a number that comes back with the answer. Its lowest 4 bits are the place of the client, and the rest is a count, so a late answer never fits a new command.

## Example: 5 blocks

`files` asks for 5 blocks from block 10 on, with `begin_read(10, 5, 3)`. The partition begins at sector 900,000,768, and a sector has 512 bytes. The queues have 64 entries. The driver has sent 70 commands so far, and all have an answer. The four pieces of place 3 begin at `0x0123_4000`, `0x0125_0000`, `0x0126_0000` and `0x0127_0000`. The lists begin at `0x0110_1000`.

**From blocks to sectors.** A block has 8 sectors. So the command begins at sector 900,000,768 + 80 = 900,000,848, and has 40 sectors. The last one is 900,000,887, which lies in the partition.

**From RAM to addresses.** A command has room for two addresses of Pages. For more than two Pages, the second one leads to a list with the rest. The list of place 3 is at `0x0110_1000` + 3 × 512 = `0x0110_1600`:

| Block | Address | Where the disk finds it |
|---|---|---|
| 10 | `0x0123_4000` | In the command |
| 11, 12, 13 | `0x0123_5000`, `0x0123_6000`, `0x0123_7000` | Entries 0 to 2 of the list |
| 14 | `0x0125_0000`, in the second piece | Entry 3 of the list |

The command is number 70, counted from 0, and 70 = 64 + 6. So it goes into entry 6, in the second round. Its count is 71, so its number is 71 × 16 + 3 = `0x0473`:

| Bytes | Hold | Value |
|---|---|---|
| 0 to 3 | The number, and "read" | `0x0473_0002` |
| 4 to 7 | The namespace | 1 |
| 24 to 31 | The first address | `0x0123_4000` |
| 32 to 39 | The address of the list | `0x0110_1600` |
| 40 to 47 | The first sector | 900,000,848 |
| 48 to 51 | One less than the number of sectors | 39 |

All other bytes are 0.

| Step | Who | Does |
|---|---|---|
| 1 | Driver | Writes the list and the command |
| 2 | Driver | Writes 7 to the doorbell for commands. The next free entry is number 7 |
| 3 | Disk | Reads the command and the list, and writes 20,480 bytes into the five Pages |
| 4 | Disk | Writes the answer into entry 6 of the other queue: "command `0x0473` of queue 1 has worked, and I have read up to entry 7". The phase is 0, because this is the second round |
| 5 | Disk | Writes its message, which arrives as an interrupt |
| 6 | Driver | Sees the phase, checks the numbers, and writes 7 to the doorbell for answers |
| 7 | Driver | Copies the 5 blocks into the buffer when `files` calls `finish(3)` |

**If the disk takes at most 16 KiB at once,** the driver sends 4 blocks first, and the last one after their answer. If one of the two fails, the whole request fails.

## The driver believes nothing

| What the disk says | Must be |
|---|---|
| The number of the command | That of a command that is in progress |
| The number of the queue | The one in which the answer lies |
| How far it has read | Behind this command, and not further than the driver has written |
| Any register | Not all ones. A device that is gone reads like that |
| The sizes in its descriptions | One of those that the driver knows |
| The lowest namespace | Not higher than the highest one that it has named |

After an answer that makes no sense, the disk gets a reset, and every request in progress fails. An error for one command is different: only its request fails, and the others go on.

**What nobody can notice:** a disk that reports success and has done nothing, or that brings other bytes. The table of the partitions has a checksum, but the blocks of a client do not.

## How it is tested

The library makes no system calls, as with `disk`. The disk on paper in `tests/server/paper.rs` is stricter than a real one. It fails the test if the driver

- reads or writes a register that is reserved, or at the wrong time,
- sets EN to 0 while the disk is being switched on,
- sends a command that is not on the list, or with a bit in a reserved field,
- names RAM that is not its own, uses the same RAM twice, or touches it during a reset,
- overruns a queue,
- **writes a sector outside of the partition,** or anything at all with `look=yes`.

These checks run in every test, also in the random ones. There, the disk answers late, twice, wrongly or not at all, stops, forgets everything, or disappears. A model compares all blocks.
