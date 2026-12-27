# Design: how a file gets to the disk

A disk can lose its power at any moment. This page says how [the file server](../spec/files.md#where-files-are-kept) stores a change so that afterwards the disk holds all of it or nothing, and never a half. The server does that with the library RedoxFS, and [the decision](../decisions/index.md#72-the-file-system-on-the-disk-is-redoxfs-090) says why that one.

**Not done:** nobody has tried this on a real disk. In QEMU, the test cuts the power once in each build. Thousands of cuts have run only on the host, with an imitation of a disk. The imitation loses, swaps and tears writes, but only as we have imagined it. A real disk that says "stored" too early can still damage the file system, and nothing here can prevent that.

## The parts

```text
 requests ──► FileServer ──► Joined ──┬─► Ram           /bin, /usr and /tmp, each by itself
                                      └─► DiskFiles     everything else
                                              │
                                          RedoxFS       which blocks make a file
                                              │
                                          CachedDisk    4 MiB of blocks, and when to flush
                                              │
                                          DiskService ──► the server disk
```

| Part | Decides |
|---|---|
| `Joined` | In which part a file is: on the disk, or in one of the three in RAM. Its number says it: bit 63 for RAM, and bits 60 and 61 for the part |
| `DiskFiles` | What is one change, and what happens after a failure |
| `CachedDisk` | When to flush, and what is begun at the same time. It keeps blocks that it has read or written |
| `DiskService` | Which requests go to [`disk`](../spec/disk.md), and connects again after its end |

Files in [`/usb`](../spec/files.md#usb) take none of these ways. The server asks the program `stick` for them, and what follows here does not hold for a stick. The comment at the top of `user/files/src/lib.rs` shows how such a request waits.

## Nothing is overwritten

**A change never writes into a block that is in use.** It writes a new version into free blocks. That is called *copy-on-write*.

The blocks form a tree. At its top is a **header**, which says where everything else is. A file is a block with its size, its time and pointers to its contents. If the contents change, they get a new block. So the block of the file needs a new pointer and gets a new version too, and so on up to the header. Everything that has not changed is shared by the old and the new tree.

**The header decides which tree counts.** There is room for 256 of them at the start of the file system. Each has a number, its *generation*, and a checksum. Generation 9 lies in block 9, and generation 265 lies there again. When the server starts, the header with a right checksum and the highest generation counts.

So a change has happened when its header is stored, and not before.

## Why the server flushes twice

A disk stores writes in any order, unless somebody calls `flush`. If the header came first and the power failed then, it would lead to blocks that are not there yet. So `CachedDisk` surrounds each header:

1. All new blocks are written, in any order. The server only begins these writes, up to 8 at the same time, and does not look at their results.
2. `flush`: it waits for all of them, and they are stored now. If one has failed, `flush` fails, and no header is written.
3. The header is written.
4. `flush`: it is stored now. Only then does the client get its answer.

RedoxFS itself never flushes. In an earlier test of the library alone, power cuts damaged the file system without these two calls.

## Example: `rename` replaces a file

A disk has 25,600 blocks, which is 100 MiB. Generation 8 counts. A program has written the new version of its notes to `/home/new`, and calls `rename("/home/new", "/home/notes")`.

| Step | The server | If the power fails after it |
|---|---|---|
| 1 | Writes blocks 257 to 260, 271, 273, 274 and 275. All were free. One of them has the entries of `/home`, now with one name less | Generation 8 counts. Both files are there |
| 2 | Calls `flush` | The same |
| 3 | Writes the header with generation 9 to block 9. It points to the new tree, whose top is block 273 | Either generation 9 is stored as a whole and counts, or its checksum is wrong and 8 counts |
| 4 | Calls `flush` | Generation 9 counts. `/home/notes` has the new contents, and `/home/new` is gone |
| 5 | Answers | The same |

Before, 25,324 blocks were free, and afterwards 25,329, because the old notes are gone. **The blocks of the old tree are free only from generation 9 on.** The next change can use them, because by then nothing leads to them any more.

A torn block 9, with a half of the header, is harmless for the same reason: its checksum is wrong, and generation 8 is still in block 8.

## After a failure

The most dangerous case is a write that fails while the computer goes on. Say that step 4 fails. The server answers `DiskFailed` and goes on with generation 8. But the disk can have stored the header of generation 9 all the same.

If the server went on now, the next change would write into free blocks, as seen from generation 8. Some of them belong to the tree of generation 9. If the power failed before the next header, generation 9 would count, with wrong blocks in it.

**So the server first makes the old state the newest one.** It writes the header of generation 8 again, with the number 10, and flushes. From then on, nobody looks at 9. Until that has worked, each request that changes something tries it again, and fails with `DiskFailed`. Each attempt writes the same bytes to the same block, so block 8 stays as it is.

The server also does this at its start. If it has crashed before, what it reads can still be on its way to the disk.

**Nothing from before may still be on its way.** So after any failure, `files` first calls [`finish`](../spec/disk.md#finish) for every place that is taken, and only then writes again. An old write that came later could otherwise replace a block of the new change.

`finish` for a failed write says so, but only `flush` ends the matter for `disk`: the next `flush` after a failed write [always fails](../spec/disk.md#flush). So `files` calls it once right after such a failure, and ignores the answer. Otherwise the repair would fail for a reason from before.

For the same reason, the first `flush` of a new `files` can fail: the old one can have lost a write. So at its start, `files` tries the repair twice. If the second try fails too, the files can be read, and the next change tries again.

**After a failed read, nothing is written** in the same change. Some functions of the library take it for a name that does not exist, and would go on.

## Reading

**A long read is begun in pieces.** The contents of a file lie in records of up to 128 KiB. That is two places in the buffer of `disk`, so both halves are on their way at the same time.

**Who reads from front to back gets the next records early.** The server remembers the last four files that somebody has read, and where each read has ended. If the next one goes on there, or begins at the start of the file, it begins to read the records up to 256 KiB behind it, and does not wait for them. **Example:** a program reads a file of 1 MiB in pieces of 64 KiB.

| It reads | The server waits for | On their way afterwards, the records at |
|---|---|---|
| 0 to 64 KiB | The record at 0 | 128 and 256 KiB |
| 64 to 128 KiB | Nothing, because the whole record is in the cache | The same |
| 128 to 192 KiB | The record at 128 KiB, if it has not come yet | 256 and 384 KiB |

If such a read fails, nobody hears of it. When a program wants these blocks, the server reads them once more.

**What is on its way must not mix with writes.** The disk carries out requests in any order. So before the server writes a block, it finishes every read of the same block, and the other way round. A read that was begun before a write is therefore in the cache before it, and never replaces the new bytes there.

## Links, times and sizes

- **RedoxFS knows links,** and Linux can read those that Hyle makes. The target lies in the block with the time, where a file has its contents if it is short. So a link costs one block. `DiskFiles` never follows one: the server does that for all parts in the same way, because a link on the disk can lead to `/tmp`.
- **Making a link is one change,** with its name and its target. So nobody finds a link without a target after a power cut.
- **A file that gets longer** has zeros written only up to the end of its last record. The records behind that do not exist, and are read as zeros.
- **A file that gets shorter** gives back its records behind the new end. Old bytes can stay in the last record. They are never read, and if the file gets longer again, they are overwritten with zeros first.

## What else can go wrong

| Case | What the server does |
|---|---|
| The disk is full | Keeps 1 of 64 blocks back, and at least 256, because removing needs new blocks too. A `write` that would need them takes a smaller part |
| A removed file is still open | It stays without a name, and is freed when the last stream closes. If the computer stops before that, the next start frees it. At most 1,020 files can be in this state, because the library damages its list of them beyond that. The next `remove` fails with `Full` then |
| `disk` has ended | Each request fails with `DiskFailed` until it is back. If a write had begun before the end and was not flushed, the next request fails too, and the change is repaired as above. Reads that were on their way begin once more at the new server |
| Another disk is there afterwards | If its size differs, everything fails until the server starts again. The server does not notice another disk of the same size |
| The file system is damaged | A wrong checksum gives `DiskFailed`. At the start, the server also checks all headers and the list of free blocks. If something is wrong, it does not use the disk and changes nothing on it |
| More names with the same checksum than a block can hold | The library would lose one of them, new or old. The server counts the names when a block of a folder is split, and refuses the new one with `Full` |
| There is too little memory to free a removed file | It is freed later, also if the server has started again meanwhile |
| A new compiler lays out a struct of the library in another way | Old disks could not be read. A test compares the layout with the one of today |
| Somebody has damaged the disk on purpose, with right checksums | The library can panic. The server ends, and the files stay as they are |

The reference of the module `redox` lists each mistake of the library with the function that works around it.

## What it costs

Each change writes about 8 blocks and a header, and flushes twice, also if it changes one byte. So a program writes a long file with large requests, of up to 256 KiB. [Decision 112](../decisions/index.md#112-a-change-to-a-file-is-stored-when-its-answer-comes-and-requests-are-larger) says why the server does not store them later.

**How much waiting several requests save:** in this table, the disk needs one unit of time for each request and for storing everything in a `flush`, and works on all requests at once. The server itself takes no time. A test measures it on a disk on paper, so a real disk gives other numbers.

| What | One request at a time | Now |
|---|---|---|
| Writing 8 MiB, 64 KiB at once | 1,361 | 505 |
| Making 100 files with 10,000 bytes | 2,115 | 781 |
| Reading 8 MiB, 64 KiB at once | 164 | 35 |
| The same, if the program works for one unit after each piece | 137 | 8 |
| Reading 100 files with 10,000 bytes | 204 | 204 |

Small files gain nothing when they are read, because each block says where the next one is.

These times come from a laptop, with an imitation of a disk that answers at once. So they show the work of the server alone.

| What | A new disk of 1 GiB | After 20,000 changes |
|---|---|---|
| Opening the file system | 13 ms | 330 ms |
| `write` with 64 KiB | 0.1 ms | 0.7 ms, at most 31 ms |
| Making a file with 100 bytes | 0.2 ms | 2.2 ms, at most 59 ms |

It gets slower because the library copies its list of free blocks for each request, and writes it afresh from time to time. The more rows of free blocks there are, the longer that takes.

**A disk with very many gaps can stop everything for seconds.** The library goes through all rows for each block that it frees, so the time grows with the square of their number. Two programs that write large files in turns, and then remove one, make many rows:

| What | 19,015 rows | 95,272 rows |
|---|---|---|
| Removing that file | 0.27 s | 7.8 s |
| The slowest change after that | 0.09 s | 2.1 s |
| Opening the file system | 0.33 s | 9.6 s |
| The same in a debug build | | 208 s |

Whoever asks `files` for something waits meanwhile. The others go on, but slowly: they have only their [shares](../spec/processor-time.md), because `files` has a higher priority in all other time. The library itself would have to change to avoid that.

**Memory:** to list a folder, the server needs 177 KB for each block of 4 KiB with names, because the library returns all names at once. For 5,000 names of 35 bytes, that is 12 MB. If there is less, `list` fails with `Full`. The same goes for a new name when a block of the folder is split.

## How it is tested

The tests keep the files on a disk on paper, in `user/files/tests/on_disk`. All tests of the file server also run there.

- **Power cuts:** programs send random requests. After each single write, the power can fail. Then each write since the last `flush` is lost, stored or torn into pieces of 512 bytes. A new server must open what is left, and find everything that was answered. A checker goes through the tree and makes sure that each block belongs to one thing only.
- **Several requests:** the disk carries them out in any order, also long after their begin. It notices if something else happens to a block while it is written, and if something from before a failure is still in progress when the server writes again.
- **Failures:** the same with writes and flushes that fail, with crashes of the server, and with a disk that is nearly full.
- **More of it:** `HYLE_CUTS=100 cargo test -p files --release --test on_disk cuts` runs 100 sequences of each kind instead of 12.
