# Design: from `write` to a USB stick

`stick` makes files out of a USB stick. This page follows five bytes from a program to the sectors of a stick, and explains the parts of the server on the way. [USB sticks](../spec/stick.md) says what it promises, and [How a file gets to the disk](disk-files.md) tells the same story for the files in `/home`.

**Not tested:** no real stick has been used yet, only those that QEMU imitates. Most tests use a stick on paper that checks each command against the specifications. **Known limits:**

- FAT has no protection against a stick that is pulled out during a write.
- Writing is slow on file systems with small clusters. The library writes the table after each cluster, so few writes can be joined.
- If somebody changes the card in a reader during a write, and the stick's reason for the error gets lost on the way too, the write is repeated on the new card.
- Without the server `clock`, a driver that hangs is noticed only when the next message comes.

## The layers

A request goes from the top to the bottom. Each layer knows only the one below it:

| Layer | Module | Does |
|---|---|---|
| Jobs | `jobs`, `names` | Carries out a job of `files` with the library `lamfat`, which knows FAT |
| Sectors | `storage`, `sectors` | Keeps 256 KiB of sectors in RAM, and joins writes that follow each other |
| The place on the stick | `borders`, `boot` | Has found the file system, and knows its first and last sector |
| SCSI | `disk`, `command` | Builds commands, and knows what to do when one fails |
| Bulk-Only Transport | `transport` | Wraps a command into three transfers |
| Orders | `front`, `pump` | Gives each transfer to the driver of the USB controller, and waits for it |

Everything apart from the small program in `src/bin/server.rs` makes no system call. So all layers are tested on Linux.

**The lower layers are in a crate of their own,** `user/stick-common`: `disk`, `command`, `transport`, the half of `front` for the drivers, and most of `pump`. [`stick-disk`](../spec/stick-disk.md) uses them too, so each rule for talking to a stick exists once.

## Example: five bytes

`files` wants to add `hello` to the empty file `/usb/notes.txt`. The stick has a table of partitions, and its file system of the kind FAT32 begins at sector 64. A sector has 512 bytes, and so has a cluster, the unit in which FAT gives away room.

**1. The job.** `files` writes `notes.txt` to the start of its buffer and `hello` to byte 8,192. Then it calls `write` with stick 1, a path of 9 bytes, the position 2^64 − 1 for "the end", and 5 bytes. `front` copies the path and the data, so that nobody can change them any more, and answers at once.

**2. The name.** `names` looks through the top folder for `notes.txt`, and makes sure that the library would find the same entry. The sectors for this are still in RAM.

**3. The library** gives the file its first cluster, number 3, because 2 belongs to the top folder. It writes the data and the entry of the file. When it lets go of the file, everything has gone down to `sectors`.

**4. The commands.** These eight reach the stick, in this order:

| Command | Sectors | What is there |
|---|---|---|
| WRITE (10) | 64 | The first sector of the file system, with the mark "not clean". It is there before anything else changes |
| SYNCHRONIZE CACHE (10) | All | The stick stores this mark |
| READ (10) | 616 to 623 | A part of the second copy of the table. Only 4 of its bytes change, so the rest of the sector must be known. `sectors` always reads 4 KiB |
| WRITE (10) | 96 | The table: cluster 3 is in use, and is the last one of its file |
| WRITE (10) | 619 | The same in the second copy |
| WRITE (10) | 1,143 | `hello`, and 507 bytes that belong to nobody yet |
| WRITE (10) | 1,142 | The top folder: `notes.txt` begins at cluster 3 and has 5 bytes |
| SYNCHRONIZE CACHE (10) | All | The stick stores what it has only in its own RAM |

If somebody pulls out the stick between two of them, a cluster can be lost, but no entry leads to a wrong place. The mark says that a check is a good idea. The next request within a second needs no new mark.

**5. Three transfers.** The sixth command consists of these orders for the driver:

| Order | Bytes | What they are |
|---|---|---|
| Send | 31 | The text `USBC`, a number that is new for each command, the size 512, "data goes to the stick", and the command: `2a 00 00 00 04 77 00 00 01 00`. `2a` is WRITE (10), `0x477` is sector 1,143, and the last 1 is the number of sectors |
| Send | 512 | The sector |
| Receive | 13 | The text `USBS`, the same number, 0 bytes missing, and 0 for "it has worked" |

For each order, `front` copies the bytes to the buffer of the driver, and `pump` signals the driver. The driver fetches the order with `next`, and says with `done` how it has ended.

**6. The answer.** After the last command, `pump` signals `files`, which fetches the 5 written bytes and the new size 5 with `result`.

**7. One second later,** nothing else has changed. So the library writes the number of free clusters to sector 65, and SYNCHRONIZE CACHE stores it. Only then does `sectors` take away the mark in sector 64, followed by another SYNCHRONIZE CACHE.

A test compares these numbers with the real commands: `the_example_of_the_design_page_is_true`.

## The mark "not clean"

The library has a mark of its own, but writes it too late: when it removes a file, the folder changes first. So `sectors` ignores the mark of the library, and writes one itself. The order is always the same:

| Step | Writes | Then |
|---|---|---|
| 1 | The mark | SYNCHRONIZE CACHE |
| 2 | Everything that the jobs change, in the order of the library | SYNCHRONIZE CACHE at the end of each job |
| 3 | After a second without a change: the number of free clusters, only with FAT32 | SYNCHRONIZE CACHE |
| 4 | The first sector without the mark | SYNCHRONIZE CACHE |

So a stick can lose any part of its cache, and still has the mark if something is missing. This does not hold for sticks that do not know the command. They get the same writes in the same order.

If the mark was there when the stick came, it stays. The same goes if a write has failed.

## Answering while it works

The library is synchronous: it calls `read` and `write`, and expects them to return with the bytes. But `files` and the drivers must never wait for a stick. The server has one Thread, so the messages must be taken from inside of these calls:

```text
 work ─► library ─► sectors ─► command ─► Pump::wait ─► Loop::run ─► Front::request
                                           ▲        │
                                           └────────┘ until the order has ended
```

An arrow means "calls". `Pump::wait` is the only place that receives. It runs the usual loop of a server, which ends as soon as `front` has noted something new. Then `wait` looks whether it was what it waits for, and otherwise goes on.

**`front` never calls the work.** A new job is only remembered, so a job can never begin inside of another one.

If everything is in RAM, there is nothing to wait for. So after every 256 sectors, `pump` takes messages for a millisecond.

## No write leaves the file system

This is the same idea as [for NVMe](nvme.md#no-write-leaves-the-partition):

- Only `command.rs` can build a command, because its fields are private.
- `Command::write` is the only function there that builds a write, and it needs to know which sectors belong to the program. It refuses all others. In `stick`, only the type `Borders` says that.
- `Borders::find` is the only way to such a value. It has read the first sector of a file system before it returns one. The borders are the smaller one of the partition and of what this sector says.
- If two partitions share sectors, there are no borders. In a table of the kind MBR, an entry counts if its type is not 0 and it has sectors. An extended partition counts as a whole, because the partitions in it belong there. A GPT also does not count if a partition ends before it begins.

The stick on paper stops a test at the first write to a sector outside of the file system. A test with many random jobs also compares every byte around it.

## The wrong file

The library ignores upper and lower case, and also finds files by their short names. It takes the first entry that fits. If a stick from Linux has `Étage` and `étage`, `rm étage` would remove `Étage`.

So before a job does anything, `names` reads the folder itself. It chooses the entry by the rules in [Names](../spec/stick.md#names), and then finds out which entry the library would take. If these are not the same, the job fails and changes nothing.

## When something fails

- **The transport** knows three results: the command has worked, it has failed, or both sides have lost step. In the last case `disk` resets the stick and tries once more. A status above 1 means that too.
- **The command for the cache** is the only one that a stick may refuse. If it says that it does not know it, does not answer, or has to be reset twice in a row, it never gets it again.
- **`sectors` keeps a failure.** The library tries some things again after an error, and even writes while it is dropped. As long as the failure is there, nothing reaches the stick.
- **After a failed write, the library begins anew,** because the numbers that it has in RAM can be wrong. The mark "not clean" then stays on the stick, so another computer offers a check.
- **After the end of a device,** `work` waits for the next one. The driver gets the signal "forget", unless the device was pulled out.

## Memory

| What | KiB |
|---|---|
| Sectors that were read | 256 |
| A write that waits for the next one, and room for what arrives | 128 |
| The data of a job, and the library | up to 230 |
| The buffer of `files` | 72 |
| The buffer of each driver, of which there are at most 8 | 64 |
| The stack | 256 |
| The program | about 280 |

With one driver, this is about 1.3 MiB, and 1.7 MiB with eight.
