# Design: `/home` on a USB stick

`stick-disk` serves the blocks of one partition on a USB stick. This page shows how it makes sure that no write lands in a wrong place, and that `flush` never promises too much. [A stick for /home](../spec/stick-disk.md) says what it promises. [From `write` to a USB stick](stick.md) explains the commands for a stick and the orders for `usb`, which are the same here.

**Not tested:** no real stick has been used yet. The tests use a stick, a clock, drivers and a file server on paper. **Known limits:**

- **Without the server `clock`, a driver that hangs can hold up `files` for [more than 20 seconds](../spec/stick-disk.md#reading-and-writing).** A program with one Thread cannot wait for messages and watch a counter at the same time. So the server looks for a new clock for 2 seconds, and takes no messages meanwhile. After that, only the next message or signal wakes it.
- A stick can keep the last writes in its cache, and lose them, without ever saying so. Nobody notices that. If a stick does not know the command for the cache, the log says so.
- If somebody changes the card and the reader does not say so, nobody notices.

## The parts

| Module | Does |
|---|---|
| `front` | Answers the drivers and `files`. It only remembers, and never waits |
| `work` | The three parts of the server's life: searching, serving, and having no stick any more |
| `search` | The result for each stick, and the decision |
| `home` | The one place that reads, writes and stores blocks |
| `cache` | Whether the chosen stick knows the command for its cache |
| `borders` | Finds the partition with the crate `partitions`, as `nvme` does |
| `ledger` | What the next `flush` has to report |

Two crates do the rest. `user/stick-common` has everything that [`stick`](stick.md#the-layers) needs too. From `user/block-server`, only the 8 places are used, because the rest of it expects a device with registers.

`work` is one long function that waits for the stick. While it waits, `front` [answers the messages](stick.md#answering-while-it-works). `front` puts each request for blocks into a queue, and `work` takes one after the other.

## Example: a write whose answer gets lost

The partition begins at sector 64, and a sector has 512 bytes. So block 3 is in the sectors 88 to 95. `files` has written block 2 before, and that has worked. Now it writes block 3, and calls `flush`.

| Step | Command | What happens |
|---|---|---|
| 1 | WRITE (10), 88 to 95 | The stick takes the bytes. The status does not come within 10 seconds |
| 2 | | Nobody knows whether the stick has written them. `home` resets it, and a new *era* begins |
| 3 | READ (10), 0, 1, and twice 2 to 33 | The table is read again, with the list of partitions. It is the same as before |
| 4 | WRITE (10), 88 to 95 | The same write again. It works, and `finish` succeeds |
| 5 | SYNCHRONIZE CACHE (10) | `flush` stores everything. That works too |
| 6 | | **`flush` fails all the same.** Block 2 was written before the reset, and could have been only in the cache |

`files` hears that nobody knows which blocks are stored. It never replaces its last complete state, so that one still counts.

A test compares this with the real commands: `the_example_of_the_design_page_is_true`.

## Eras

An era is a time in which nothing has happened to the stick behind the back of Hyle. `stick-common` counts the eras. One ends with each of these:

- a reset
- an answer with the sense key 6, whatever the code is
- an error about an earlier command. A stick can take a block into its cache, say that this has worked, and fail to store it later. It then says so in its answer to another command, with the code `0x71` or `0x73`. That command was not carried out, so `home` repeats it
- a reason that nobody can read, because it could have been one of these

Two values remember an era, and compare it with the present one:

| Who | Remembers | If it is not the present one |
|---|---|---|
| `home` | In which era the table was read | It reads the table again before the next command, also before a repeated one |
| `ledger` | In which era the oldest write was that can still be lost | `flush` fails, even if the stick has stored its cache |

A write can be lost until SYNCHRONIZE CACHE has worked. If the stick does not know this command, that never ends. So `ledger` keeps such a write also after a `flush` that has worked, until a `flush` has failed because of a new era.

`ledger` also compares how often the stick has reported an error about an earlier command. If there is a new one, `flush` fails even if every write was stored, because the stick itself says that something is lost.

So no code after an error has to remember these rules. If the table is read and the era ends meanwhile, the reading begins anew. Otherwise, the first half could come from another card than the second.

## Why a mistake is hard to make

| Rule | What keeps it |
|---|---|
| No write leaves the partition | Only `stick-common` can build a command. To build a write, it needs a value with the borders, and compares both sectors with them. Only `Borders::find` makes such a value, from a table that it has read |
| Nothing is written before the decision | During the search, a stick is only a `Found`, which cannot write. A `Home` can, and it comes after the decision. The command for the cache has nothing to store. Clients cannot connect to `disk` yet, and `front` refuses requests for blocks |
| Nothing is written to another stick | Each stick has a `Found` of its own. All but the chosen one are dropped at the decision |
| A stick that is gone stays gone | `serve` uses up the only `Found` that is left, and nothing can make a new one. `front` has no way out of the state "gone" either |
| Nobody waits for longer than 20 seconds | `front` notes since when somebody waits. The one function that waits for the stick asks for this limit in each round |

## Answers that come later

`finish`, `flush` and sometimes `buffer` wait for the stick. A server can answer somebody else than its present caller only while it handles a message or a signal. So when a request has ended, the server gives itself a signal without any bits before it waits again. `front` then answers whoever has waited. The kernel knows nothing of that.

At most one request waits at a time, because `files` has one Thread, and a new `files` gets a buffer only after the end of the old one. So two Replies are enough.

## The search

Each stick gets its result as soon as it has arrived. A stick that fits is kept as a `Found` until all drivers have looked. The decision is a function without side effects in `search`. It gets all results, and returns the stick or every reason against it.

**Then `cache` finds out whether the chosen stick knows the command for its cache.** Afterwards, that never changes. If this were left to the first `flush`, a stick that was busy for a moment could look like one that does not know the command. `flush` would then promise too much from there on. Before the first write, asking can lose nothing. But a wrong result would have the same effect later.

So one failure proves nothing here. The table in [the specification](../spec/stick-disk.md#which-stick) has seven reasons to doubt it, and `cache` gives each of them one more attempt, after a look at the table of the partitions. What the second time means depends on the reason:

| Reason | The second time |
|---|---|
| The stick does not answer, or refuses the command in a way that needs a reset | It does not know the command |
| Something was damaged on the way, the stick has started again, something else has happened to it, or an earlier command has failed | Nobody knows, so no stick is used |
| The stick reports a failure, but not which one. For example, the question for the reason gets no answer | The same. This is a result of its own, because it says nothing about the command |

Only the command, its status and the question for the reason share the 3 seconds, not the reset and the table. If the stick cannot be used by then, or its driver hangs, the server treats it like an unknown one, and ends with the code 2.

**An answer counts only if its status agrees.** If a stick sends 8 bytes and says that some of them are missing, it counts as unknown. Otherwise, a wrong size could rule it out, and a copy of it would be used.

**A stick that has disappeared counts as unknown,** unless it is certain that it was the wrong one. It could have been a copy of the right one.

## Memory

These numbers were measured in a test on Linux, with the heap of the runtime and [the rules for the limit](../spec/memory-server.md#the-limit). The file server used all 8 places, and with eight drivers, 28 more sticks were there. The size of the program comes from its file.

| What | Pages with one driver | With eight |
|---|---|---|
| The program itself, with 64 for the stack | 80 | 80 |
| The buffer of `files` | 128 | 128 |
| The buffers of the drivers | 16 | 128 |
| The heap, nearly all of it for the blocks of 8 requests | 144 | 144 |
| The code | 40 | 40 |
| Together | 408 | 520 |

Without optimization, the code has 133 Pages, so the sums are 501 and 613. The test does not count the PageTables, which are about 16 more. `disk.memory` is 800.
