# The file server

The file server keeps files and folders in one tree. It is an ordinary program, offers the service `files`, and speaks protocol 6, version 3, together with [streams](streams.md).

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** making a new file system on a disk. There are no users, no hard links, no permissions for single files, and nobody hears when a file changes.

## The tree

The tree starts at `/`. At the start, it has all of these folders but `/usb`, and `/usr` only if the image has files for it:

| Folder | Holds |
|---|---|
| `/bin` | The programs. Only `init` can change anything in it, or `/bin` itself |
| `/usr` | The files of [Unix programs](unix.md). Only `init` can change anything in it, or `/usr` itself |
| `/tmp` | Files for a while. It is empty after each start of the server. Nobody can remove or rename `/tmp` itself |
| `/home` | The files of the user |
| [`/usb`](#usb) | The files on a USB stick, only while there is one |

**A name** has 1 to 252 bytes of UTF-8, without `/`, without `:` and without the byte 0. It is not `.` or `..`. The `:` is missing because RedoxFS does not allow it on a disk. Upper and lower case differ.

**A path** has 1 to 1,024 bytes of UTF-8, without the byte 0. It consists of names with one or more `/` between them. With a `/` at the start it begins at the top, and otherwise in the current folder of the program. `.` stands for the folder itself, and `..` for the one above it. A `/` at the end is allowed if the path names a folder.

The server follows a path from name to name, and every folder on the way must exist, also before `..`. So `a/../b` is `b` only if there is a folder `a`.

**A path must stay reachable.** Written from the top of the tree and without `.` and `..`, it can have 4,096 bytes, with the `/` at its start.

**What a file has:** its bytes, a number that no other file or folder has at the same time, and the time of its last change, in seconds since 1970. The time comes from [the clock](clock.md), and is exact to a billionth of a second for [`look_at`](#look_at). If there is no clock, it is 0. A folder has a number and a time too: when something was last added to it, removed or renamed. **The numbers of files in RAM have bit 63 set,** and those on the disk do not. So a file on the disk never has the number of one in `/bin`.

### Links

A **link** is an entry that holds a path, its **target.** Unix calls it a symbolic link. Whoever uses a path that leads through a link goes on at its target.

- **A target that begins with `/` starts at the top folder of the program** that uses the link, and every other one in the folder that holds the link. So a link never leads out of [what a program sees](#what-a-program-sees), whoever has made it.
- `..` after a link leads to the folder above the target, and not above the link.
- **A link at the end of a path** is followed by `open`, `list`, `set_folder`, `admit_to`, `look_up`, `space_at` and [`entries`](#entries). `remove`, `rename`, `make_folder`, `make_link` and `read_link` mean the link itself. `look_at`, `set_time` and `open` can choose. With a `/` at the end, the target is meant, also for those that can choose. But the requests that always mean the link itself fail with `NotAFolder`, wherever the link leads. That counts directly after the errors of all their paths, and after `NotFound`. So `rm -r link/` cannot empty the target.
- A path can lead through 40 links. More is `TooManyLinks`, so a link to itself does no harm.
- It can lead through 1,024 names, together with those in the targets of its links. `.` and `..` count too. More is `TooManyLinks` as well. Otherwise a few long links could keep the server busy for a tenth of a second, and everybody else would wait. A path without links never has so many.
- The target need not exist, and can have 1,024 bytes of UTF-8, without the byte 0. Whether it is a valid path is checked only when somebody follows it, and if it is none, that is `NotFound`. A disk from Linux can hold a longer target, or one that is no UTF-8. Whoever follows such a link gets `NotFound`, and `read_link` returns the first 1,024 bytes.
- **Where a link leads depends on who follows it.** A program that sees only `/home/work` can leave a link to `../secret` there. It leads this program nowhere, but a program that sees all of `/home` gets there. Unix does the same. So a program should not follow links in a folder that somebody else fills, if that matters.
- Links can be on the disk, in `/tmp`, in `/bin` and in `/usr`. On a stick there are none.

**What the server remembers as a folder is never a link:** `set_folder` and `admit_to` follow all links first, and remember where they lead. If somebody replaces a part of a remembered path by a link later, the program gets `NotFound`.

## Where files are kept

**On [the disk](disk.md),** if there is one with a file system of the kind RedoxFS. `/bin`, `/usr` and `/tmp` are always in RAM, and `init` fills the first two at each start. It also makes the folder `/usr`, if the image has files for it. `/bin` and `/usr` can only be folders: for a file or link with one of these names, even `init` gets `NotAllowed`. If the disk has a folder with one of these names too, nobody can see it.

- **What a request has changed is stored when its answer comes,** also if the power fails right after that. A request that is interrupted has done everything or nothing. For `write`, that is each request by itself: a program that writes a long file with many requests can leave half of it.
- So a program that replaces an important file writes a new one, and then calls [`rename`](#rename).
- A long file should be written with few and large requests, because storing takes nearly as long for one byte as for 256 KiB. A place on the [stick](#usb) takes at most 64 KiB of each request, and the program sends the rest again.
- If the disk fails, the request fails with `DiskFailed`, and has changed nothing that a later request can see. If the server `disk` has ended, all requests that need it fail in this way until `init` has started it again. Nothing has to be opened again after that.
- **After a failure while writing, the server first repairs the disk.** Nobody knows then which of the last blocks are stored. So before the next change, it writes the old state again as the newest one, and calls `flush`. Until that works, every change fails with `DiskFailed`. Otherwise a power cut could later leave a file system whose newest state points to blocks that are used for something else.
- After `DiskFailed` for something that changes files, it is open whether the change is there after a restart of the computer.

**The first `flush` of a new server can fail** although the disk works, because [it also reports what the old one has lost](disk.md#who-may-use-it). So at its start, the server tries the repair a second time. If that fails too, files can still be read, and the next change begins with the repair.

**The server looks for the file system once,** at its start, in the first 256 blocks of the disk. It connects to `disk` with `connect` and never waits for the service, because `init` could be waiting for `files`.

**Some blocks are kept back,** 1 of 64 and at least 256, because RedoxFS needs free blocks also to remove something. When only these are left, `write` and everything that makes a file or folder fail with `Full`. `remove`, `rename` and emptying a file still work. `space` does not count them as free.

A disk that was filled on Linux can hold hard links, sockets and other things. What is no file, folder or symbolic link does not appear in a list, and a path that leads to it gets `NotFound`.

**In RAM,** if there is no disk, it cannot be read, or it holds something else. The server writes the reason to the log. Then all files are gone when the server ends. **It never changes a disk that it does not understand.**

If the disk can only be read, so can the files on it: every change fails with `NotAllowed`.

## /usb

While there is [a stick that Hyle can use](stick.md#which-stick), its files are in `/usb`. The server gets them from the program `stick`, and keeps nothing of them itself.

**Without a stick, there is no `/usb`,** and nobody can make a folder or file with this name: that is `NotAllowed`. Otherwise somebody could copy files to a stick that is not there, and they would land on the disk. If the disk has something with this name, nobody can see it.

**A request that needs the stick waits for it, and holds up nobody else.** The server begins [a job](stick.md#jobs) at `stick`, serves others, and answers when the job is finished. This page says "no operation waits", and `/usb` is the only exception, for `read` and `write` too.

- **All requests that need the stick form one queue,** also `move_to`, which needs the size. The next one begins when the one before has been answered. So no other request can change something between two jobs of one.
- The server looks at the rights, the folders of the program, the position of a stream and the bytes in the buffer only when the turn of a request comes.
- If the program ends, its request leaves the queue. A job that has begun goes on.
- At most 30 requests can wait. The next one gets `LimitReached`.

**The server connects to `stick` only after it has offered its own service,** and never waits for it. If there is no `stick` yet, or it has no room, there is no `/usb`. The server tries again with each request that names `/usb` or lists `/`.

Everything on this page holds there too, with these differences:

- **[Names](stick.md#names) are the same if only the case differs.** Some characters are not allowed: `NotAllowed`. The server keeps and compares only paths as they are written on the stick, which [`look_up`](stick.md#result) returns, also for the folder in which something new gets its name. So `/usb/A` and `/usb/a` count as the same folder for `admit_to`, for what is open, and for what lies in what.
- **When the answer comes, the change is stored, but not in one step.** If the stick is pulled out before, a part can be there. If `rename` replaces a file, that one can be gone, and the other one still has its old name.
- **What is open cannot be removed, renamed, replaced or lie in a folder that is removed, renamed or replaced:** `NotAllowed`, which counts before `NotEmpty`.
- **Nothing can be renamed from `/usb` to another place or back:** `OtherPlace`. Then `mv` says that the file must be copied. `/usb` itself can be neither removed nor renamed: `NotAllowed`, or `OtherPlace` if the new path is outside of it.
- **From `/usb` on, the server does not follow a path name by name.** Up to there, it does so as everywhere, through links too. The rest it takes as text: it removes `.`, and `..` with the name before it, and only then looks whether the folders exist. So `/usb/x/../a` is `/usb/a`, whether there is a folder `x` or not. If the rest leads out of `/usb` again, the path goes on from there. A request keeps the path that it has found, also if a link changes before its turn comes. Only the new path of a `rename` is not looked up before its turn. As everywhere, `..` stops at the top folder of the program.
- [`set_size`](#set_size) and [`set_time`](#set_time) fail with `NotAllowed`. A file can still be made empty when it is opened.
- `rename` does not look whether something in a folder gets too long a path. It cannot be reached then until the folder has a shorter one.
- A file has less than 4 GiB. Beyond that, `write` takes what fits, or fails with `Full`.
- **Numbers of files have bit 62 set.** The server computes them from the number of the stick and the path as it is written there. Two files could get the same one by chance, which is so unlikely that Hyle does nothing against it. After a `rename`, a file has another number.
- [`space`](#space) does not count the stick.

**When the stick is gone,** every request in progress and every stream there fails with `DiskFailed`, also if the same stick comes back. A request that the server cannot begin because the stick has changed fails in the same way. Paths lead to the new stick then. The same goes for the end of `stick`.

## What a program sees

A program sees only what [its creator](process-server.md#the-life-of-a-program) has admitted it to, with [`admit_to`](#admit_to):

| Part | Means |
|---|---|
| Its top folder | For this program, it is `/`. `..` does not lead out of it |
| Its current folder | Where paths without a `/` at the start begin |
| Its rights | Reading, or reading and writing |

- **Without an admission, a program sees nothing.** It gets `NotAllowed` for every request with a path. It can still use streams to which it was [admitted](streams.md#admitting-a-program).
- **Nobody can pass on more than they have.** The top folder of the new program lies in that of its creator, and it can only write if its creator can.
- `init` sees the whole tree and can write, without an admission.
- The rules for admissions are [those of streams](streams.md#admitting-a-program): only the creator counts, and an admission ends with the one who has given it, until it is used. A later one replaces what the program sees.
- **An open stream can be used by all its users,** also if they see nothing or may only read. What a program may do with a path is checked when the stream is opened.

The server remembers both folders as text, from the top of the tree on. If somebody renames such a folder, the program gets `NotFound` from then on, and if a new one takes the old name, it sees that one. Its top folder can never be reached from below, so this gives it nothing that its creator did not have.

**Example:** program 20 sees everything, and starts program 31 with the top folder `/home/work`, the current folder `/home/work/a` and only reading.

| Program 31 asks for | It means |
|---|---|
| `x` | `/home/work/a/x` |
| `/x` | `/home/work/x` |
| `../../../x` | `/home/work/x` |
| `/home/work/x` | `/home/work/home/work/x`, which probably does not exist |

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x6_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x6_0001` | `buffer` | The same. The buffer has 64 Pages. If 16 programs have such a large one already, or if there is no room for it, it has 16. If 64 programs have a buffer, it has 4. At most about 120 can have one, because the server [can share](memory-server.md#share) no more: `LimitReached` |
| 16 | `0x6_0010` | [`open`](#open) | Opens a file as a stream |
| 17 | `0x6_0011` | [`list`](#list) | Returns what is in a folder |
| 18 | `0x6_0012` | [`make_folder`](#make_folder) | Makes a folder |
| 19 | `0x6_0013` | [`remove`](#remove) | Removes a file or an empty folder |
| 20 | `0x6_0014` | [`rename`](#rename) | Gives a file or folder another path |
| 21 | `0x6_0015` | [`look_up`](#look_up) | Returns kind, size and time |
| 22 | `0x6_0016` | [`move_to`](#move_to) | Changes the position in a stream |
| 23 | `0x6_0017` | [`admit_to`](#admit_to) | Says what another program sees |
| 24 | `0x6_0018` | [`set_folder`](#set_folder) | Changes the current folder of the caller |
| 25 | `0x6_0019` | [`folder`](#folder) | Returns the current folder |
| 26 | `0x6_001a` | [`space`](#space) | Says how much room there is |
| 27 | `0x6_001b` | [`seek`](#seek) | Changes the position relative to something |
| 28 | `0x6_001c` | [`read_at`](#read_at-and-write_at) | Reads at a place, without the position |
| 29 | `0x6_001d` | [`write_at`](#read_at-and-write_at) | Writes at a place, without the position |
| 30 | `0x6_001e` | [`set_size`](#set_size) | Makes a file shorter or longer |
| 31 | `0x6_001f` | [`look_at`](#look_at) | Returns all about a file, folder or link |
| 32 | `0x6_0020` | [`set_time`](#set_time) | Changes the time of the last change |
| 33 | `0x6_0021` | [`make_link`](#make_link) | Makes a link |
| 34 | `0x6_0022` | [`read_link`](#read_link) | Returns the target of a link |
| 35 | `0x6_0023` | [`entries`](#entries) | Like `list`, with links and numbers |
| 36 | `0x6_0024` | [`space_at`](#space_at) | Says how much room there is at a place |

No operation waits, and neither do `read` and `write`. `take_back` of [streams](streams.md#take_back) also ends an admission from `admit_to`.

**Paths are in the buffer,** the first one at its start. A second one follows directly after it. The request has the length of each.

## Errors

Besides the [errors that all servers share](protocol.md#errors), the protocol has these:

| Number | Error | Meaning |
|---|---|---|
| 100 | `NotAFolder` | A path leads through a file, ends with `/` after one, or a request for folders names one |
| 101 | `IsAFolder` | A request for files names a folder |
| 102 | `NotEmpty` | The folder is not empty |
| 103 | `Full` | The server has no room left for this |
| 104 | `TooFar` | The position is more than 1 MiB behind the end of the file |
| 105 | `PathTooLong` | From the top of the tree on, the path has more than 4,096 bytes |
| 106 | `DiskFailed` | [The disk](#where-files-are-kept) does not work. Every operation that needs a file can fail with it |
| 107 | `OtherPlace` | The old and the new path are at places between which nothing can be renamed, see [`/usb`](#usb) |
| 108 | `NotALink` | The request is for a link, and the path names something else |
| 109 | `TooManyLinks` | The path leads through more than 40 links, or [more than 1,024 names](#links) |

Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. **Every request with a path** can fail as follows, in this order, and before all errors that its section lists after "the path":

1. The caller has no buffer: `NotAllowed`.
2. The length is 0 or above 1,024, or the path is not valid by the rules above: `InvalidArgument` with the word of the length.
3. The caller sees nothing: `NotAllowed`.
4. A folder on the way does not exist: `NotFound`. It is a file: `NotAFolder`. The first of these on the way counts. So does `TooManyLinks`.
5. The whole path is too long: `PathTooLong`.

Every operation for which the server has to remember something can also fail with `Full`, if its memory is nearly used up. Then nothing has changed.

**To change something** in this page means: to make, remove or rename, or to open for writing. If the caller may only read, or the place is `/bin` or `/usr` or in it and the caller is not `init`, that is `NotAllowed`.

## open

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path | `how` | 0 | 0 |
| Answer | The number of the stream | The size of the file | 0 | 0 |

`how` is the sum of:

| Bit | Value | Means |
|---|---|---|
| 0 | 1 | For reading |
| 1 | 2 | For writing |
| 2 | 4 | Every `write` goes to the end of the file, wherever the position is. This is no protection: with `write_at` and `set_size`, a user of the stream can change everything in the file |
| 3 | 8 | Make the file if it does not exist. If the path ends with a link that leads to nothing, the file is made at its target |
| 4 | 16 | Make the file empty |
| 5 | 32 | Fail if the file exists |
| 6 | 64 | Do not follow a link at the end of the path |

The position starts at 0. A file that is removed or replaced while it is open stays as it is for the users of its streams.

Errors, in order:

1. `how` has an unknown bit, has neither 1 nor 2, has 4 or 16 without 2, or has 32 without 8: `InvalidArgument` with 2.
2. The path, as [above](#errors).
3. It names a folder: `IsAFolder`. It ends with `/`: `NotAFolder`. It names a link, and `how` has 64 but not 32: `TooManyLinks`. With 32, a link at the end is not followed, and counts as something that exists.
4. The file does not exist, and `how` does not have 8: `NotFound`. It exists, and `how` has 32: `AlreadyExists`.
5. The caller may not change something here, and `how` has 2, or the file would have to be made: `NotAllowed`.
6. The caller is a user of 64 streams: `LimitReached`.
7. There is no room for a new file: `Full`.

## list

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path | The length of a name, or 0 | 0 | 0 |
| Answer | How many bytes there are | 1 if more follow, otherwise 0 | 0 | 0 |

Returns the entries of a folder in the order of the bytes of their names. If a name is given, only those behind it are returned. So a program gets a long folder in pieces, and repeats the request with the last name that it has seen. Entries that others add or remove in the meantime can be missing or not, but none comes twice.

An entry in the buffer has 18 bytes and the name:

| Bytes | Hold |
|---|---|
| 0 to 7 | The size of a file in bytes. 0 for a folder |
| 8 to 15 | The time of the last change |
| 16 | 1 for a file, 2 for a folder |
| 17 | The length of the name |
| From 18 on | The name |

Entries follow each other directly. Only whole ones are returned, and at least one if there is one.

Errors, in order: the name is not valid: `InvalidArgument` with 2, which counts directly after the length of the path. The path. It does not exist: `NotFound`. It is a file: `NotAFolder`.

## make_folder

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The path can end with `/`.

Errors, in order: the path. Something with this path exists: `AlreadyExists`. The caller may not change something here: `NotAllowed`. There is no room: `Full`.

## remove

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path | 1 for a file, 2 for a folder | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Errors, in order:

1. Word 2 is not 1 or 2: `InvalidArgument` with 2. A link counts as a file.
2. The path. It does not exist: `NotFound`.
3. It is of the other kind: `IsAFolder` or `NotAFolder`. A path with `/` at its end never names a file: `NotAFolder`.
4. It is the top folder of the caller, `/home` or `/tmp`, or the caller may not change something here: `NotAllowed`.
5. The folder is not empty: `NotEmpty`.

A folder can be removed while it is the current folder of a program.

## rename

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the old path | The length of the new path | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The new path names the file or folder itself, and not a folder into which it goes. If there is something already, it is replaced in one step: nobody can see a moment in which neither is there.

Errors, in order:

1. Both paths, first the old one.
2. The old one does not exist: `NotFound`. It is a file, and the old path ends with `/`: `NotAFolder`. A link counts as a file, here and below.
3. It is the top folder of the caller, `/home` or `/tmp`, or the caller may not change something at one of the two places: `NotAllowed`.
4. Both name the same file or folder: no error, and nothing changes. Only one of them lies in `/usb`: `OtherPlace`. One of them lies in `/bin` or `/usr` and the other one does not lie in the same one: `NotAllowed`, also for `init`, because these are different places. One of them lies in `/tmp` and the other one does not: `OtherPlace`.
5. The new path lies in the folder that is to be renamed: `InvalidArgument` with 2.
6. The new path names a folder and the old one a file: `IsAFolder`. The other way round, or the old one is a file and the new path ends with `/`: `NotAFolder`.
7. The new path names a folder that is not empty: `NotEmpty`.
8. Something in the folder would get [too long a path](#the-tree): `PathTooLong`. The server looks at everything in the folder for this, but only if its path becomes longer.

The time of both folders changes, and not that of what is renamed. An empty `/home` can be replaced.

## look_up

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path | 0 | 0 | 0 |
| Answer | 1 for a file, 2 for a folder | The size of a file. 0 for a folder | The time of the last change | Its number, never 0 |

Two paths with the same number lead to the same file or folder. When it is gone, another one can get the number.

Errors, in order: the path. It does not exist: `NotFound`. It is a file, and the path ends with `/`: `NotAFolder`.

## move_to

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | The position | 0 | 0 |
| Answer | The size of the file | 0 | 0 | 0 |

The next `read` or `write` begins there, for all users of the stream. A position behind the end is allowed. Reading there returns the end. Writing there fills the gap with zeros, up to 1 MiB of them. Beyond that, `write` fails with `TooFar`.

Errors, in order: the position is 2^48 or more: `InvalidArgument` with 2. The caller is no user of the stream: `NotFound`.

## admit_to

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | The length of the path of the top folder | The length of the path of the current folder | 1 for reading, 3 for reading and writing |
| Answer | 0 | 0 | 0 | 0 |

Both paths are as the caller sees them. **If the second one is `.`, it is always the current folder of the caller, also if that does not exist any more.** Then nobody looks for it, and the new program is in the same situation as the caller: it finds nothing there, but has all its other files. A second `admit_to` for the same program replaces the first.

Errors, in order:

1. The program is 0 or above 2^48 − 1: `InvalidArgument` with 1. Word 4 is not 1 or 3: 4. The program is the caller: 1. All of these count before the paths.
2. Both paths, first the one of the top folder. One does not exist: `NotFound`. One is a file: `NotAFolder`.
3. The current folder does not lie in the top folder, and is not the same: `InvalidArgument` with 3.
4. Word 4 is 3, and the caller may only read: `NotAllowed`.
5. The caller has [256 admissions](streams.md#admitting-a-program) waiting, where those from `admit` count too, or the server watches 256 programs already: `LimitReached`.

## set_folder

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Errors, in order: the path. It does not exist: `NotFound`. It is a file: `NotAFolder`.

## folder

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The length of the path | 0 | 0 | 0 |

The path is at the start of the buffer. It starts with `/`, the top folder of the caller, and has no `/` at the end unless it is `/` alone. The folder need not exist any more.

Error: the caller has no buffer, or sees nothing: `NotAllowed`.

## space

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | How many Pages the server has for files | How many of them are free | 0 | 0 |

On a disk, these are its blocks, which have the size of a Page, without [those that are kept back](#where-files-are-kept). `/bin`, `/usr` and `/tmp` do not count, and have room of their own, also if there is no disk. In RAM, a file counts as 1 Page, and 1 for every 4,096 bytes that it has or a part of them. A folder counts as 1, also `/`, and so does a link. A file that is removed counts as long as a stream leads to it. It has no errors.

## seek

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | How far, in the way in which processors store negative numbers (two's complement) | 0 from the start, 1 from the position, 2 from the end | 0 |
| Answer | The new position | The size of the file | 0 | 0 |

With 0 in word 2 and 1 in word 3, it only returns the position.

Errors, in order: word 3 is above 2: `InvalidArgument` with 3. The caller is no user of the stream: `NotFound`. The new position is negative, or 2^48 or more: `InvalidArgument` with 2.

## read_at and write_at

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | How many bytes | The place in the file | 0 |
| Answer | How many bytes there are, or how many the server has taken | 0 | 0 | 0 |

They are [`read`](streams.md#read) and [`write`](streams.md#write), but begin at this place, and leave the position as it is. `write_at` does that also if the stream was opened with 4 in `how`.

The errors are those of `read` and `write`. After the number of bytes, one more counts: the place is 2^48 or more: `InvalidArgument` with 3.

## set_size

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | The size in bytes | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

What is behind the new end is lost. What is added is full of zeros, at most 1 MiB in one request. The position stays. The time changes, also if the size does not.

Errors, in order: the size is 2^48 or more: `InvalidArgument` with 2. The caller is no user of the stream: `NotFound`. The stream is not for writing: `NotAllowed`. The file would become more than 1 MiB longer: `TooFar`. There is no room: `Full`. If it fails, the size stays as it was.

## look_at

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path, or 0 for a stream | The stream, or 0 for a path | 0, or 1 to look at a link itself | 0 |
| Answer | 48, the number of bytes in the buffer | 0 | 0 | 0 |

The bytes:

| Bytes | Hold |
|---|---|
| 0 to 7 | The size of a file, the length of the target of a link, or 0 for a folder |
| 8 to 15 | The time of the last change, in whole seconds |
| 16 to 23 | Its number |
| 24 to 27 | Billionths of a second for the time |
| 28 to 31 | 1 for a file, 2 for a folder, 3 for a link |
| 32 to 35 | Where it is, or for a removed file where it was: 1 for the disk or the RAM instead of it, 2 for `/bin`, 3 for `/usr`, 4 for `/tmp`, 5 for `/usb` |
| 36 to 39 | 1 if the caller may [change something](#errors) at this place, otherwise 0. If the caller sees nothing, 0 |
| 40 to 47 | 0 |

A stream also works if its file was renamed or removed. For a stream, word 3 changes nothing.

Errors, in order: word 3 is above 1: `InvalidArgument` with 3. Words 1 and 2 are both 0, or none of them is: `InvalidArgument` with 2. For a stream: the caller has no buffer: `NotAllowed`. It is no user: `NotFound`. For a path: those of [`look_up`](#look_up).

## set_time

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path, or 0 for a stream | The stream, or 0 for a path | Whole seconds since 1970 | Billionths, and 2^32 more to mean a link itself |
| Answer | 0 | 0 | 0 | 0 |

Errors, in order:

1. Words 1 and 2 are both 0, or none of them is: `InvalidArgument` with 2. The seconds are 2^48 or more: 3. The billionths are 1,000,000,000 or more, a bit above 2^32 is set, or 2^32 is set for a stream: 4.
2. For a stream: the caller is no user: `NotFound`. The stream is not for writing: `NotAllowed`.
3. For a path: the path. It does not exist: `NotFound`. It is a file, and the path ends with `/`: `NotAFolder`. The caller may not change something here: `NotAllowed`. The time of `/home`, `/tmp` and the top folder can be changed.

[On a stick](#usb), it fails with `NotAllowed`.

## make_link

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the target | The length of the path | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The target lies at the start of the buffer, and the path of the new link behind it.

Errors, in order: the caller has no buffer: `NotAllowed`. The target is empty, has more than 1,024 bytes, or [breaks the rules](#links): `InvalidArgument` with 1. The path. Something with this path exists: `AlreadyExists`. The path ends with `/`: `NotAFolder`. The caller may not change something here, or it is a stick: `NotAllowed`. There is no room: `Full`.

## read_link

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path | 0 | 0 | 0 |
| Answer | The length of the target, which is at the start of the buffer | 0 | 0 | 0 |

Errors, in order: the path. It does not exist: `NotFound`. It is no link: `NotALink`, also with a `/` at the end.

## entries

The words, the order and the errors are those of [`list`](#list). But links are in it, with the kind 3, and an entry has 32 bytes and the name:

| Bytes | Hold |
|---|---|
| 0 to 7 | The size, as for [`look_at`](#look_at) |
| 8 to 15 | The time of the last change |
| 16 to 23 | The number, never 0 |
| 24 to 27 | Billionths of a second for the time |
| 28 | 1 for a file, 2 for a folder, 3 for a link |
| 29 | The length of the name |
| 30 to 31 | 0 |
| From 32 on | The name |

**`list` leaves links out,** because older programs do not know the kind 3.

## space_at

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the path | 0 | 0 | 0 |
| Answer | How many Pages this place has for files | How many of them are free | The place, as for [`look_at`](#look_at) | 0 |

`/bin` and `/usr` have as many as they use, and none are free. For a stick, both numbers are 0, because the server does not know them.

Errors, in order: the path. It does not exist: `NotFound`. It is a file, and the path ends with `/`: `NotAFolder`.

## Reading and writing

`read` and `write` are specified in [Streams](streams.md). For files:

- `read` returns 0 bytes at the end of the file.
- `write` replaces bytes, and makes the file longer where it goes beyond the end. If there is room for only a part, it takes that part. On a disk, the free blocks can lie apart, and then the server tries smaller parts first. If there is none for the first byte, it fails with `Full`.

## Settings

The server expects a [start page](start-page.md#settings-for-servers) with these settings:

| Name | Means | Built in |
|---|---|---|
| `limit` | How many Pages it has for files in RAM, apart from `/bin`, `/usr` and `/tmp` | 4,096 |
| `tmp` | How many Pages `/tmp` has | 4,096 |
| `disk` | `yes`: use [the disk](#where-files-are-kept). `no`: keep everything in RAM | `no` |

It can serve 256 programs at once, and one for which an admission waits counts too. The next one gets `LimitReached`. A program that starts many others, or admits many, can use up these places, and all of the room for files.

## Example

Program 20 sees everything, and its current folder is `/home`.

| Step | Request | In the buffer | Answer |
|---|---|---|---|
| 1 | `make_folder(4)` | `work` | Success |
| 2 | `open(10, 10)`, which is writing and making | `work/a.txt` | Stream 7, size 0 |
| 3 | `write(7, 5)` | `hello` | 5 |
| 4 | `remove(4, 2)` | `work` | `NotEmpty` |
| 5 | `rename(10, 5)` | `work/a.txtb.txt` | Success |
| 6 | `write(7, 1)` | `!` | 1. The stream still leads to the same file |
| 7 | `look_up(11)` | `/home/b.txt` | 1, 6, the time, and the number of the file |
| 8 | `list(1, 0)` | `/` | 64 bytes, 0: `bin`, `home` and `tmp`, all folders. This image has no `/usr` |
