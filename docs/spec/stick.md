# USB sticks

`stick` makes files out of a USB stick with the file system FAT, which nearly all sticks have when they are bought. They appear as [`/usb`](files.md#usb) in the tree of [the file server](files.md). It is an ordinary program, and has two kinds of clients:

```text
 usb/1 ──┐  fetch orders    ┌───────┐  give jobs
 usb/2 ──┴─────────────────►│ stick │◄─────────── files ◄── programs
           protocol 15      └───────┘  protocol 16
```

An arrow goes from the client to its server. The left side is in [Devices on USB for other programs](usb-devices.md), and this page specifies the right side: the service `stick`, protocol 16, version 1.

**Why it is a program of its own:** what is on a stick can come from anywhere, and can be damaged or made to do harm. If reading it crashes something, only `stick` ends, and the files in `/home` are not touched.

**Not done:** several sticks at once, sticks for [`/home`](init.md#the-disk), other file systems such as exFAT and NTFS, more than 2 TiB, making a new file system, and repairing one.

## Which stick

**One stick at a time.** While there is one, another one is ignored until it is pulled out and plugged in again. The log says so.

`stick` gives the commands of "SCSI" to the device, wrapped as "USB Mass Storage, Bulk-Only Transport 1.0" says. It uses only the first unit (LUN 0) of a device. It can use a stick if:

- it says that it is a disk (type 0), and is ready within 5 seconds after the first command. A reader without a card never is
- its sectors have 512, 1,024, 2,048 or 4,096 bytes

It then looks for the file system, and uses the first that it finds:

1. If sector 0 begins a FAT file system, that one. Some sticks have no table of partitions.
2. If sector 0 has a table of the kind MBR, the first partition with the type 1, 4, 6, `0x0b`, `0x0c` or `0x0e` whose first sector begins a FAT file system.
3. If the type in the MBR is `0xee`, the table is a [GPT](partitions.md). Then it is the first partition of the type `ebd0a0a2-b9e5-4433-87c0-68b6b72699c7` ("basic data") whose first sector begins a FAT file system.

A partition must lie inside the stick, and the file system inside the partition. **Every write is checked against these limits once more** before it becomes a command. So `stick` never changes anything outside of this file system, and nothing at all on a stick where it finds none.

**A file system that was not left cleanly is used anyway,** as on other systems, and the log says that a check on another computer is a good idea. If it is damaged, requests that meet the damage fail.

## When something is stored

**When the answer to a request comes, everything that it has changed is on the stick.** `stick` has written the data, the entry in the folder and the table, and has told the stick to store its cache. Some sticks do not know that command, and that is no error. So a stick can be pulled out as soon as the last program that has written to it has ended.

**1 second after the last change, `stick` also marks the file system as clean.** If the stick is pulled out before that, another computer may offer to check it. Nothing is lost then.

**If a stick is pulled out while something is written,** the request fails with `DiskFailed`. FAT has no protection against this: the file that was being written can be incomplete, and some room can be lost until another computer checks the stick. The other files stay as they are.

## Time limits

| What | At most |
|---|---|
| One order for the device | 10 seconds. After that, `stick` resets it with the order 3, and tries the command again, twice at most |
| One job of `files` | 60 seconds |

If a job takes longer, or a command fails three times because of the time or the line, `stick` gives up the device with the order "forget", and there is no stick any more. An error that only concerns a sector, such as one that cannot be read, fails only this job.

## Jobs

`files` must never wait for a stick, because everybody else waits for `files`. So it **begins** a job, and gets a signal when that is finished. Then it fetches the result. There is one job at a time.

**There is room for one client,** as [at the disk](disk.md#who-may-use-it), and only `files` may connect to the name `stick`. What an earlier client has begun ends before the new one gets its buffer.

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
| 34 | `0x10_0022` | [`make`](#the-jobs) | A job: makes an empty file or folder |
| 35 | `0x10_0023` | [`remove`](#the-jobs) | A job: removes a file or an empty folder |
| 36 | `0x10_0024` | [`rename`](#the-jobs) | A job: gives something another path |
| 37 | `0x10_0025` | [`read`](#the-jobs) | A job: reads from a file |
| 38 | `0x10_0026` | [`write`](#the-jobs) | A job: writes to a file |
| 39 | `0x10_0027` | [`clear`](#the-jobs) | A job: makes a file empty |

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
| `make` | 1 for a file, 2 for a folder | 0 | The path |
| `remove` | 1 for a file, 2 for a folder | 0 | The path |
| `rename` | The length of the new path | 0 | Both paths |
| `read` | The position | How many bytes, 1 to 65,536 | The path |
| `write` | The position, or 2^64 − 1 for the end of the file | How many bytes, 1 to 65,536 | The path, and the data |
| `clear` | 0 | 0 | The path |

Errors, in order. After each of them, no job has begun:

1. The caller has no buffer, or has not called `listen`: `NotAllowed`.
2. A length is above 4,096, a kind is not 1 or 2, or a number of bytes is not from 1 to 65,536: `InvalidArgument` with the number of the word. A path or name is not valid UTF-8 or breaks the rules above: the same with the word of its length.
3. There is a job already, or nobody has fetched the result of the last one: `AlreadyExists`.
4. There is no stick with this number: `NotFound`.

### result

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 1 if the job is finished, otherwise 0 | The first value | The second value | The third value |

| Job | First value | Second value | Third value | In the buffer |
|---|---|---|---|---|
| `look_up` | 1 for a file, 2 for a folder | The size of a file, 0 for a folder | The time of the last change | The path as it is written on the stick, at the start |
| `list` | How many bytes of entries there are | 1 if more follow, otherwise 0 | 0 | The entries, as in [`list` of `files`](files.md#list), from byte 8,192 on |
| `read` | How many bytes there are. 0 is the end | 0 | 0 | The bytes, from byte 8,192 on |
| `write` | How many bytes were written | The new size of the file | 0 | |
| `make`, `remove`, `rename`, `clear` | 0 | 0 | 0 | |

If the job has failed, `result` fails with its error, and the next job can begin:

| Error | Means |
|---|---|
| `NotFound` | The path does not exist, or a folder on the way |
| 100 `NotAFolder`, 101 `IsAFolder`, 102 `NotEmpty` | As [in `files`](files.md#errors) |
| `AlreadyExists` | For `make`: there is something with this name |
| `NotAllowed` | The stick cannot be written, or FAT does not allow [this name](#names) |
| 103 `Full` | There is no room, or the file would have 4 GiB or more |
| 104 `TooFar` | The position is more than 1 MiB behind the end of the file |
| 106 `DiskFailed` | The stick is gone, does not answer, or its file system is damaged at this place |

Without a job, the error is `NotFound`. `rename` replaces nothing: if the new path exists, that is `AlreadyExists`, unless both are the same entry and only the case of the letters differs.

## Names

- **Upper and lower case do not differ** when something is looked up, and stay as they were written. So `Readme` and `README` are the same file.
- A name cannot have `"`, `*`, `/`, `:`, `<`, `>`, `?`, `\`, `|` or a character below 32, and cannot end with `.` or a space. Making one like this fails with `NotAllowed`.
- A name has at most 255 units of UTF-16, and at most 252 bytes of UTF-8 as [everywhere](files.md#the-tree). What has a longer name on the stick, or one that `files` does not allow, does not appear in a list.
- The label of the stick does not appear either.

**The time of the last change** is stored in local time, with steps of 2 seconds. `stick` uses [the time zone of the clock](clock.md#zone) to convert it.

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

`stick` never writes a text that comes from a stick.

## Example

`files` copies `a.txt` with 5 bytes to a stick with the number 1.

| Step | Request | In the buffer | Answer |
|---|---|---|---|
| 1 | `state()` | | 1, 1 |
| 2 | `make(1, 5, 1)` | `a.txt` | Success: the job has begun |
| 3 | | | `stick` signals |
| 4 | `result()` | | 1, 0, 0, 0 |
| 5 | `write(1, 5, 0, 5)` | `a.txt`, and `hello` from byte 8,192 on | Success |
| 6 | `result()`, too early | | 0, 0, 0, 0 |
| 7 | | | `stick` signals |
| 8 | `result()` | | 1, 5, 5, 0. The five bytes are on the stick |
