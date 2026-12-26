# USB sticks

`stick` makes files out of a USB stick with the file system FAT, which nearly all sticks have when they are bought. They appear as [`/usb`](files.md#usb) in the tree of [the file server](files.md). It is an ordinary program, and has two kinds of clients:

```text
 usb/1 ──┐  fetch orders    ┌───────┐  give jobs
 usb/2 ──┴─────────────────►│ stick │◄─────────── files ◄── programs
           protocol 15      └───────┘  protocol 16
```

An arrow goes from the client to its server. The left side is in [Devices on USB for other programs](usb-devices.md), and this page specifies the right side: the service `stick`, protocol 16, version 1. The other service has a name of its own, `usb-devices`. Whoever speaks one of the two protocols cannot use the other one: `buffer` and `listen` fail there with `NotAllowed`.

**Why it is a program of its own:** what is on a stick can come from anywhere, and can be damaged or made to do harm. If reading it crashes something, only `stick` ends, and the files in `/home` are not touched.

**Not done:** several sticks at once, a reader into which a card is put later than the reader is plugged in, other file systems such as exFAT and NTFS, more than 2 TiB, making a new file system, and repairing one.

## Which stick

**A stick that holds `/home`** does not come here while [`stick-disk`](stick-disk.md) uses it.

**One stick at a time.** While there is one, another one is ignored until it is pulled out and plugged in again. The log says so.

`stick` gives the commands of "SCSI" to the device, wrapped as "USB Mass Storage, Bulk-Only Transport 1.0" says. It uses only the first unit (LUN 0) of a device. It can use a stick if:

- it says that it is a disk (type 0), and is ready within 5 seconds after the first command. A reader without a card never is
- its sectors have 512, 1,024, 2,048 or 4,096 bytes

It then looks for the file system, and uses the first that it finds:

1. If sector 0 begins a FAT file system, that one. Some sticks have no table of partitions.
2. If sector 0 has a table of the kind MBR, the first partition with the type 1, 4, 6, `0x0b`, `0x0c`, `0x0e` or `0x83` whose first sector begins a FAT file system. `0x83` means Linux, and `fdisk` there gives it to every new partition.
3. If the type in the MBR is `0xee`, the table is a [GPT](partitions.md). Then it is the first partition of the type `ebd0a0a2-b9e5-4433-87c0-68b6b72699c7` ("basic data") or `0fc63daf-8483-4772-8e79-3d69d8477de4` ("Linux filesystem") whose first sector begins a FAT file system. The rules for a valid table are those for [Hyle's own partition](partitions.md). The partition for EFI does not count, because it can hold the files that start a computer.

**If sector 0 has both a file system and a table, only one of them can be true.** That happens if somebody has formatted the whole stick first, and made partitions later: some tools leave the old file system there. So if a partition shares sectors with the file system of sector 0, `stick` does not use the stick at all. Two things do not count: a partition that begins at sector 0, because `mkfs.fat` writes one that means the file system itself, and a table in which one of the four entries begins with another byte than 0 or `0x80`, because that is the code of a program for starting.

**If two partitions share sectors, `stick` does not use the stick at all,** whichever kind of table it has. Writing to one of them could destroy the other. A partition must lie inside the stick, and the file system inside the partition. **Every write is checked against these limits once more** before it becomes a command. So `stick` never changes anything outside of this file system, and nothing at all on a stick where it finds none.

**A changed card is another stick.** Some readers stay connected when somebody changes the card, and only the next command fails, with the sense key 6 and the code `0x28`, or with 2 and `0x3a` if there is none. Then this stick is gone, and nothing that `stick` still has in RAM is written any more. It looks at the device again as if it had arrived now.

**A file system that was not left cleanly is used anyway,** as on other systems, and the log says that a check on another computer is a good idea. If it is damaged, requests that meet the damage fail.

## When something is stored

**When the answer to a request comes, everything that it has changed is on the stick.** `stick` has written the data, the entry in the folder and the table, in the order in which the library gives them, and has told the stick to store its cache. It joins only writes that directly follow each other in time and on the stick. Some sticks do not know the command for the cache, and that is no error. If one does not answer it in time, or refuses it in a way that needs a reset, twice in a row, `stick` resets it and never sends the command again. That holds only as long as the stick has never carried it out. Afterwards, a cache that cannot be stored is an error like any other. So a stick can be pulled out as soon as the last program that has written to it has ended.

**Before the first change, `stick` marks the file system as not clean,** and waits until the stick has stored that. So a stick that was pulled out too early always says so. **1 second after the last change, `stick` also marks the file system as clean,** if it was so before, and if no write has failed since: a part of that write can be on the stick. If the stick is pulled out before that, or the computer is switched off, another computer may offer to check it. Nothing is lost then.

**If a stick is pulled out while something is written,** the request fails with `DiskFailed`. FAT has no protection against this: the file that was being written can be incomplete, and some room can be lost until another computer checks the stick. The other files usually stay as they are. That is not certain, because a stick that loses its power while it writes can damage what lies next to it.

## Time limits

| What | At most |
|---|---|
| One order for the device | 30 seconds. Sticks can be busy for that long while they tidy up |
| One job of `files` | 90 seconds |

After a time limit or an error on the line, `stick` [recovers](#commands-for-the-stick) and tries the command once more. If a job takes longer, or the second attempt fails in the same way, or the recovery itself fails, `stick` gives up the device with the order "forget", and there is no stick any more. An error that only concerns a sector, such as one that cannot be read, fails only this job.

**`stick` answers its clients while it works.** `usb` and `files` wait in their calls until `stick` takes them, and the keys of a keyboard wait with `usb`. So it takes messages while it waits for a device, and also after every 256 accesses to sectors that it has in RAM. It checks the time of the job then too. Without [a clock](clock.md), it notices a driver that hangs only at the next message, waits nowhere, and marks the file system as clean at once.

## Commands for the stick

Each command has up to three parts: 31 bytes with the command, the data, and 13 bytes with the status. The rules are in sections 5 and 6 of "Bulk-Only Transport":

| What happens | What `stick` does |
|---|---|
| The command is refused | Recovers |
| The data is refused | Clears this endpoint, and receives the status |
| The status is refused | Clears the endpoint, and receives it once more. If that fails too, it recovers |
| The status has not exactly 13 bytes, or the wrong signature or number | Recovers |
| The status is 2, which means that both sides have lost step, or above that, which means nothing | Recovers |
| The status is 1 | Asks for the reason with REQUEST SENSE |
| The status is 0, but less has moved than ordered | A command to read or write has failed. A stick that says so for a complete answer to INQUIRY does not count right, and `stick` then ignores this number |

**To recover** means the order 3. It is the only way back when nobody knows what the stick waits for.

| Reason from REQUEST SENSE | What `stick` does |
|---|---|
| Sense key 6 with the code `0x29`, after a reset | Repeats the command. That is no failed attempt |
| 6 with `0x28`, or 2 with `0x3a` | The [card has changed](#which-stick), or is not there |
| 2 with `0x04`, which means that it is getting ready | Tries again every 100 ms, up to the 5 seconds from above |
| 7, or code `0x27` | It is protected against writing: `NotAllowed`, and `state` says so from now on |
| Anything else | This command has failed |

It uses only the commands INQUIRY with 36 bytes, TEST UNIT READY, REQUEST SENSE with 18 bytes, READ CAPACITY (10), MODE SENSE (6) with 192 bytes for all pages, READ (10), WRITE (10) and SYNCHRONIZE CACHE (10) for the whole stick, because some sticks stop at others. If MODE SENSE fails, the stick counts as writable.

## Jobs

`files` must never wait for a stick, because everybody else waits for `files`. So it **begins** a job, and gets a signal when that is finished. Then it fetches the result. There is one job at a time.

**There is room for one client,** as [at the disk](disk.md#who-may-use-it), and only `files` may connect to the name `stick`. Both names lead to the same server, which cannot see through which one a client has come. So a driver for USB that somebody has taken over could take this place, and there would be no `/usb` any more. It could do that by hiding the stick, too. A job that an earlier client has begun runs to its end. Until then, `buffer` fails with `LimitReached` for the new one, at once, and `files` [goes on as without a stick](files.md#usb).

**Paths in the jobs** start at the top of the stick. They consist of names with one `/` between them, without one at the start or the end. The empty path is the top itself. They have at most 4,096 bytes. A path has no `.` and no `..`.

**The buffer has 18 Pages:** a path at its start, a second one or a name from byte 4,096 on, and data from byte 8,192 on.

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x10_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x10_0001` | `buffer` | The same. The buffer has 18 Pages |
| 16 | `0x10_0010` | [`listen`](#listen) | Asks for a signal when a job is finished |
| 17 | `0x10_0011` | [`state`](#state) | Says whether there is a stick |
| 18 | `0x10_0012` | [`result`](#result) | Returns the result of the job |
| 32 | `0x10_0020` | [`look_up`](#the-jobs) | A job: what is at this path? |
| 33 | `0x10_0021` | [`list`](#the-jobs) | A job: what is in this folder? |
| 34 | `0x10_0022` | [`make_folder`](#the-jobs) | A job: makes a folder |
| 35 | `0x10_0023` | [`remove`](#the-jobs) | A job: removes a file or an empty folder |
| 36 | `0x10_0024` | [`rename`](#the-jobs) | A job: gives something another path, and replaces what is there |
| 37 | `0x10_0025` | [`read`](#the-jobs) | A job: reads from a file |
| 38 | `0x10_0026` | [`write`](#the-jobs) | A job: writes to a file |
| 39 | `0x10_0027` | [`open`](#the-jobs) | A job: looks for a file, and makes it or makes it empty if wanted |

No operation waits for a device, also while a job is running.

### listen

As [`listen` for devices](usb-devices.md#listen), with the same errors. The limit is 1 client.

### state

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The number of the stick, or 0 if there is none | 1 if it can be written, otherwise 0 | 0 | 0 |

Each time a stick is plugged in, it gets a new number, also if it is the same one. There is a stick from the moment at which its file system can be used.

### The jobs

Every job has the number of the stick in word 1 and the length of the path in word 2. The answer to all of them is four times 0, and says only that the job has begun.

| Job | Word 3 | Word 4 | In the buffer |
|---|---|---|---|
| `look_up` | 0 | 0 | The path |
| `list` | The length of a name, or 0 | 0 | The path, and the name behind which the list begins |
| `open` | `how`, as in [`open` of `files`](files.md#open) | 0 | The path |
| `make_folder` | 0 | 0 | The path |
| `remove` | 1 for a file, 2 for a folder | 0 | The path |
| `rename` | The length of the new path | 0 | Both paths |
| `read` | The position | How many bytes, 1 to 65,536 | The path |
| `write` | The position, or 2^64 − 1 for the end of the file | How many bytes, 1 to 65,536 | The path, and the data |

Errors, in order. After each of them, no job has begun. A kind or `how` that does not exist counts before all others, because the request cannot be read then:

1. The caller has no buffer, or has not called `listen`: `NotAllowed`.
2. A length is above 4,096, a kind is not 1 or 2, `how` is not allowed in `files`, or a number of bytes is not from 1 to 65,536: `InvalidArgument` with the number of the word. A path or name is not valid UTF-8 or breaks the rules above: the same with the word of its length.
3. There is a job already, or nobody has fetched the result of the last one: `AlreadyExists`.
4. There is no stick with this number: `NotFound`.

### result

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 1 if the job is finished, otherwise 0 | The first value | The second value | The third value |

| Job | First value | Second value | Third value | In the buffer |
|---|---|---|---|---|
| `look_up`, `open` | 1 for a file, 2 for a folder | The size of a file, 0 for a folder | The time of the last change | The path as it is written on the stick, at the start. A byte 0 follows it, because it can have another length than the one in the job |
| `list` | How many bytes of entries there are | 1 if more follow, otherwise 0 | 0 | The entries, as in [`list` of `files`](files.md#list), from byte 8,192 on |
| `read` | How many bytes there are. 0 is the end | 0 | 0 | The bytes, from byte 8,192 on |
| `write` | How many bytes were written | The new size of the file | 0 | |
| `make_folder`, `remove`, `rename` | 0 | 0 | 0 | |

If the job has failed, `result` fails with its error, and the next job can begin:

| Error | Means |
|---|---|
| `NotFound` | The path does not exist, or a folder on the way |
| 100 `NotAFolder`, 101 `IsAFolder`, 102 `NotEmpty` | As [in `files`](files.md#errors) |
| `AlreadyExists` | For `make_folder`, and for `open` with 32: there is something with this name |
| `InvalidArgument` with 2 | For `rename`: the new path lies in the folder that is to be renamed |
| `NotAllowed` | The stick cannot be written, or FAT does not allow [this name](#names) |
| 103 `Full` | There is no room, or the file would have 4 GiB or more |
| 104 `TooFar` | The position is more than 1 MiB behind the end of the file |
| 106 `DiskFailed` | The stick is gone, does not answer, or its file system is damaged at this place |

Without a job, the error is `NotFound`.

**`rename` replaces a file, or an empty folder,** by the rules of [`rename` in `files`](files.md#rename). FAT cannot do that in one step: `stick` first removes what is there, and then gives the new name. If both paths are the same entry, nothing changes, or only the case of the letters if that differs.

**`stick` keeps the last file open between jobs,** because a job in the middle of a long file would otherwise follow its chain in the table from the start each time.

## Names

- **Upper and lower case do not differ** when something is looked up, and stay as they were written. So `Readme` and `README` are the same file. For this, each character is changed to upper case by the rules of Unicode that hold for all languages, as `char::to_uppercase` in Rust does.
- **If a folder has several names that differ only in case,** the one that is written exactly like the path counts. If none is, but several fit, the request fails with `NotFound`. The library itself takes the first that fits. So `stick` first finds the entry, and makes sure that the library would use the same one. Otherwise the request fails with `DiskFailed`, and changes nothing. Only so can `rm` never remove the wrong file.
- The short names that FAT keeps next to long ones, such as `ALONGN~1.TEX`, lead to nothing if there is a long one.
- A name cannot have `"`, `*`, `/`, `:`, `<`, `>`, `?`, `\`, `|` or a character below 32, and cannot end with `.` or a space. The library also refuses the character 127, and those above `U+FFFF`, such as most emojis. Making one like this fails with `NotAllowed`.
- A name has at most 255 units of UTF-16, and at most 252 bytes of UTF-8 as [everywhere](files.md#the-tree). What has a longer name on the stick, or one that `files` does not allow, does not appear in a list. A folder that still holds such a one is `NotEmpty`.
- The label of the stick does not appear either.

**The time of the last change** is stored in local time, with steps of 2 seconds. `stick` uses [the time zone of the clock](clock.md#zone) to convert it. FAT has no time before 1980: an earlier one is stored as the start of 1980. The top of the stick has none, which counts as 0.

## Settings

It has none, and expects no start page.

## What it writes to the log

| When | Text |
|---|---|
| A stick can be used | `stick: /usb is a stick with FAT32, 14,900 MiB, 0781:5567` |
| It can only be read | The same with `, only for reading` at the end |
| It was not left cleanly | `WARN stick: it was not left cleanly. Check it on another computer` |
| It cannot be used | `WARN stick: Hyle cannot use the stick 0781:5567: ` and the reason |
| There is one already | `stick: ignored 0781:5567, because there is one already` |
| It is gone | `stick: /usb is gone` |
| It does not work any more | `WARN stick: given up: ` and the reason |

`stick` never writes a text that comes from a stick, and at most 20 lines within a minute.

## Example

`files` copies `a.txt` with 5 bytes to a stick with the number 1.

| Step | Request | In the buffer | Answer |
|---|---|---|---|
| 1 | `state()` | | 1, 1 |
| 2 | `open(1, 5, 10)`, which is writing and making | `a.txt` | Success: the job has begun |
| 3 | | | `stick` signals |
| 4 | `result()` | `a.txt` | 1, 1, 0, and the time |
| 5 | `write(1, 5, 0, 5)` | `a.txt`, and `hello` from byte 8,192 on | Success |
| 6 | `result()`, too early | | 0, 0, 0, 0 |
| 7 | | | `stick` signals |
| 8 | `result()` | | 1, 5, 5, 0. The five bytes are on the stick |
