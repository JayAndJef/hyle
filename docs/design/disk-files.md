# Design: how a file gets to the disk

A disk can lose its power at any moment. This page says how [the file server](../spec/files.md#where-files-are-kept) stores a change so that afterwards the disk holds all of it or nothing, and never a half. The server does that with the library RedoxFS, and [the decision](../decisions/index.md#72-the-file-system-on-the-disk-is-redoxfs-090) says why that one.

**Not done:** nobody has tried this on a real disk. In QEMU, the test cuts the power once in each build. Thousands of cuts have run only on the host, with an imitation of a disk. The imitation loses, swaps and tears writes, but only as we have imagined it. A real disk that says "stored" too early can still damage the file system, and nothing here can prevent that.

## The parts

```text
 requests ──► FileServer ──► Joined ──┬─► RamFiles      /bin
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
| `Joined` | Whether a file is in RAM or on the disk. Bit 63 of its number says it |
| `DiskFiles` | What is one change, and what happens after a failure |
| `CachedDisk` | When to flush. It keeps blocks that it has read or written |
| `DiskService` | Which requests go to [`disk`](../spec/disk.md), and connects again after its end |

## Nothing is overwritten

**A change never writes into a block that is in use.** It writes a new version into free blocks. That is called *copy-on-write*.

The blocks form a tree. At its top is a **header**, which says where everything else is. A file is a block with its size, its time and pointers to its contents. If the contents change, they get a new block. So the block of the file needs a new pointer and gets a new version too, and so on up to the header. Everything that has not changed is shared by the old and the new tree.

**The header decides which tree counts.** There is room for 256 of them at the start of the file system. Each has a number, its *generation*, and a checksum. Generation 9 lies in block 9, and generation 265 lies there again. When the server starts, the header with a right checksum and the highest generation counts.

So a change has happened when its header is stored, and not before.

## Why the server flushes twice

A disk stores writes in any order, unless somebody calls `flush`. If the header came first and the power failed then, it would lead to blocks that are not there yet. So `CachedDisk` surrounds each header:

1. All new blocks are written, in any order.
2. `flush`: they are stored now.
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

**After a failed read, nothing is written** in the same change. Some functions of the library take it for a name that does not exist, and would go on.

## What else can go wrong

| Case | What the server does |
|---|---|
| The disk is full | Keeps 1 of 64 blocks back, and at least 256, because removing needs new blocks too. A `write` that would need them takes a smaller part |
| A removed file is still open | It stays without a name, and is freed when the last stream closes. If the computer stops before that, the next start frees it. At most 1,020 files can be in this state, because the library damages its list of them beyond that. The next `remove` fails with `Full` then |
| `disk` has ended | Each request fails with `DiskFailed` until it is back. If something was written before the end and not flushed, the next request fails too, and the change is repaired as above |
| Another disk is there afterwards | If its size differs, everything fails until the server starts again. The server does not notice another disk of the same size |
| The file system is damaged | A wrong checksum gives `DiskFailed`. At the start, the server also checks all headers and the list of free blocks. If something is wrong, it does not use the disk and changes nothing on it |
| More names with the same checksum than a block can hold | The library would lose one of them, new or old. The server counts the names when a block of a folder is split, and refuses the new one with `Full` |
| There is too little memory to free a removed file | It is freed later, also if the server has started again meanwhile |
| A new compiler lays out a struct of the library in another way | Old disks could not be read. A test compares the layout with the one of today |
| Somebody has damaged the disk on purpose, with right checksums | The library can panic. The server ends, and the files stay as they are |

The reference of the module `redox` lists each mistake of the library with the function that works around it.

## What it costs

Each change writes about 8 blocks and a header, and flushes twice, also if it changes one byte. So a program writes a long file with large requests, of up to 64 KiB.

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
- **Failures:** the same with writes and flushes that fail, with crashes of the server, and with a disk that is nearly full.
- **More of it:** `HYLE_CUTS=100 cargo test -p files --release --test on_disk cuts` runs 100 sequences of each kind instead of 12.
