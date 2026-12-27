# Design: pipes

The server `pipes` keeps bytes between two programs: what one writes, the other one reads. [The page about pipes](../spec/pipes.md) says what it promises. This page says how it works inside. The code is in `user/pipes`.

**Not done:** a program that has started others can use up all 128 pipes together with them.

**Not tested:** what happens when the heap has no memory left. On the host, the tests use the memory of Linux for it. They do test what happens when there is none for pipes and buffers. They do not test that [only about 120 programs can have a buffer](#how-much-memory-it-needs), because the root program on paper does not count shares.

## Parts

| Part | Knows |
|---|---|
| `Clients`, from the runtime | Which programs have something here, and their buffers. It hears when one ends |
| `Users`, from the runtime | Who uses which stream, and which admissions wait |
| `Pipes` | The pipes, with their numbers and bytes. It knows nothing of programs |
| The list | Who waits in `read` or `write`, the oldest request first |
| `Questions`, from the runtime | Who has called `listen`, with which Notification, and what each of them has asked |

`Clients`, `Users` and `Questions` are the same as in other servers. The page about the runtime describes [`Users`](runtime.md#the-users-of-streams).

## How bytes go through

```text
 buffer of the writer ──► pipe ──► buffer of the reader
      16 Pages          16 Pages        16 Pages
```

All three are memory of the server. A pipe is a ring: after its last byte comes the first one again. So nothing has to be moved when somebody has read a part.

**Each `read` and `write` takes the same way:**

1. The server checks it. If it has to wait, it goes into the list. If not, the server goes on with step 3 for it.
2. The server looks for the oldest request in the list that need not wait.
3. It copies the bytes, and answers.
4. **Only if somebody has got the answer do the bytes count.** Then those that were read are gone from the pipe, and those that were written are in it.
5. It goes back to step 2, until everybody in the list has to wait.

Step 4 matters if a program has ended and the server has not heard of it yet. Its `read` takes nothing, so the next reader gets the bytes. Its `write` adds nothing.

**The bytes of a waiting `write` stay in the buffer of the writer.** The server copies them when there is room. If the writer changes them before that, the new ones go through. This harms only the writer: the server has checked the length before, and does not read it again. So a waiting request needs no memory of its own.

**One request is little work.** A `read` can empty a pipe, and then those who wait can fill it once more. So at most 128 KiB go in and out. If programs in the list have ended a moment ago, up to 64 KiB for each of them are copied for nothing.

## Who wakes whom

Nobody notes who waits for what. The server repeats steps 2 to 5 after every request and every signal, and looks at the whole list. It has at most 30 entries.

| What happens | Who can go on |
|---|---|
| A `write` | Readers of this pipe |
| A `read` | Writers of this pipe |
| The last user of the writing end is gone | All readers, with the end |
| The last user of the reading end is gone | All writers, with `NoReader` |

The last user can go in six ways, and `Users` reports all of them in the same way:

- It calls `close`.
- It ends.
- It was an admission, and is taken back.
- It was an admission, and the program that has given it ends.
- It was an admission, and the program that it is for ends.
- It was an admission, and does not count when the program comes. It was not from the creator, or the program uses 64 streams already.

The last one happens before the server looks at the request, so it wakes others also if the request then fails.

**A program waits no more** if it ends, or if it asks something new. The first request then gets `Gone`, as [for every server](runtime.md#the-loop).

**There are 31 Replies:** one for each of the 30 programs that can wait, and one that [stays free](../spec/protocol.md#rules-that-keep-servers-running) for the next request. With the Notification of the server, these are the [32 objects](../spec/process-server.md#make) that a program can have. A request that need not wait gets its answer at once and is never kept, so it works also while 30 others wait.

## Requests that do not wait

`read_now`, `write_now` and `ready` are answered at once, and never get into the list. So they work the same if 30 others wait. [The page about streams](../spec/streams.md#requests-that-do-not-wait) says what they promise. If the answer is "not yet", the server remembers a **question**: the program, the stream, and whether it is about reading or writing.

`Questions` has an entry for each program that has called `listen`: the slot with its Notification, and the set of its questions. A program without an entry has no questions, so nothing is remembered for it.

**After every request and every signal,** the server takes these two steps, in this order:

1. It answers those in the list that can go on, as above.
2. It looks at all questions. Those whose answer is another one by now are removed. Each program that has lost at least one gets one signal.

So nobody has to know which event answers which question. If somebody waits in `read` and takes all new bytes in step 1, the pipe is empty again in step 2, and there is no signal.

| A question about | Is answered when |
|---|---|
| Reading | There is at least one byte, or the writing end has no user |
| Writing | 4,096 bytes are free, or the reading end has no user |

**A question about writing is always the same one,** whether it comes from `ready`, or from `write_now` with 5 bytes or with 60,000. The server does not keep the length. So a program can get no signal although its 5 bytes would fit by now. It gets one when 4,096 are free.

| What happens | What the server forgets |
|---|---|
| It has signalled | The questions that were answered |
| The program closes a stream | Its questions about this stream |
| The program ends | Its entry. The slot is free for another program |
| The signal fails, because the program has taken its Notification back | The same. The program has to call `listen` again |
| The program calls `listen` once more | Nothing. The new Notification gets into the same slot |

**192 programs can listen.** The next one gets `LimitReached`, although it may be a client already. The reason is the number of slots: of the 233 that a program can use as it likes, 34 are for the Endpoint, the Notification and the 31 Replies of the server, and for a capability that arrives. That leaves 199.

**Example:** program 31 writes to stream 2, and program 32 reads from stream 1. Both have called `listen`. The pipe has 65,000 bytes, so 536 are free.

| Step | Request | Answer | Free bytes | Questions | Signals |
|---|---|---|---|---|---|
| 1 | 31: `write_now(2, 600)` | `NotYet`, and nothing is written | 536 | 31 about writing to 2 | |
| 2 | 32: `read_now(1, 1000)` | 1,000 | 1,536 | The same. The 600 bytes would fit, but 4,096 are not free | |
| 3 | 32: `read_now(1, 65536)` | 64,000 | 65,536 | | 31 gets one |
| 4 | 32: `ready(1, 1)` | 0, 0 | 65,536 | 32 about reading from 1 | |
| 5 | 31: `write_now(2, 600)` | 600 | 64,936 | | 32 gets one |
| 6 | 31: `write_now(2, 600)` | 600 | 64,336 | | None, because 32 has not asked again |
| 7 | 32: `read_now(1, 65536)` | 1,200 | 65,536 | | |

## When a pipe ends

It is gone when both ends have no user any more. Its 16 Pages then go back to the root program. If only the reading end has none, the bytes can never be read, but the memory stays until the writers have gone too.

The numbers of its streams never come again. The first pipe has 1 for reading and 2 for writing, the second one 3 and 4.

## How much memory it needs

Nothing is reserved at the start. The server asks for 16 Pages for each pipe, and for as many for each program that reads or writes. A shell that only makes pipes and admits others needs no buffer.

| | Pages |
|---|---|
| The program, its stack and a first piece of heap, in a debug build | 250 |
| Each pipe | 16 |
| Each program that reads or writes | 16 |
| The lists, if all 256 programs use up all their limits | 3,520 |

- **1,100 Pages** are enough for four shells with 7 commands in a pipeline each: 24 pipes and 28 programs. That is 250 + (24 + 28) × 16 = 1,082.
- **7,900 Pages** are enough for everything that the limits allow: 128 pipes, 128 buffers, and full lists. That is 250 + (128 + 128) × 16 + 3,520 = 7,866.
- **2,000 Pages** are what `init` gives to `pipes`. With short lists, that is enough for 109 pipes and buffers together: (2,000 − 250) / 16.

**Only about 120 programs can have a buffer.** `pipes` shares each buffer with its client, [a program can have 128 ranges](../spec/memory-server.md#share), and it needs a few for itself. The next one gets `LimitReached` for `buffer`. It can still make pipes, admit others, and ask with `ready`.

**The lists** are nearly all admissions. A test program on Linux filled them, and added up the bytes, each block rounded up to 16 as [in the heap](runtime.md#the-heap):

| List | Entries at most | Bytes for each | Pages |
|---|---|---|---|
| Admissions, if everybody admits everybody | 256 × 256 = 65,536 | 205 | 3,280 |
| Users of streams | 256 × 64 = 16,384 | 35 | 140 |
| Questions | 192 × 64 = 12,288 | 32 | 100 |

All these numbers are calculated or counted on Linux, and not measured in a running system.

With fewer, some requests fail, and all pipes that exist go on:

| Request | Answer without memory |
|---|---|
| `make` | `Full` |
| `buffer`, `admit`, `listen` | `LimitReached` |
| `read_now`, `write_now` and `ready`, if there is a question to remember | `LimitReached` |
| The first one of a program with admissions | `LimitReached`. The admissions stay |

For all of them but `buffer`, the server first makes sure that its heap has 16 KiB left. Rust's lists would end the program otherwise.

**256 programs** can have something here at once, because the root program tells a server of the end of [no more than that](../spec/process-server.md#watch).

## How the shell uses it

The code is in `user/shell/src/pipeline.rs`. For a line such as `a | b | c`, the shell takes these steps:

1. It replaces `~`, `$?` and `*` in the words of all commands. If a `*` has become a name that [the shell refuses](../spec/shell.md#what-is-refused), nothing runs.
2. It makes all pipes, here two. If it cannot get all of them, it closes those that it has, and nothing runs. The result is 126.
3. For each command from left to right, it opens the files of the redirections, admits the program to its streams, and starts it. **Then it closes its own ends of the pipes that this command needed,** also if the command could not be started.
4. It waits until a program ends, and calls `take_back` for this one at once. It repeats this until all have ended.

**Without the closing in step 3, a reader would never see the end,** because the shell would still count as a writer. If a program ends before it has used its pipe, `pipes` hears of that too, and its admission ends. `take_back` in step 4 does it at once, so that the next reader need not wait for the signal.

| What goes wrong | What happens |
|---|---|
| A command cannot be started | It counts as one that has ended. The one behind it reads the end, and the one before it gets `NoReader` |
| The shell cannot hear when a program ends | It stops this program. The others go on |
| `pipes` ends | Reads and writes of the programs fail, so they end. The shell goes on unless [`init`](../spec/init.md) stops it |
| `pipes` ends while the shell makes the pipes, and there is a new one | The numbers begin at 1 again. The shell notices that it has got a number twice, and nothing runs |

## Example

Program 31 writes to stream 2, and program 32 reads from stream 1. The pipe is full: it has 65,536 bytes. The shell has closed its ends.

| Step | Request | Bytes in the pipe | The list | Answers |
|---|---|---|---|---|
| 1 | 31: `write(2, 5000)` | 65,536 | 31 | |
| 2 | 32: `read(1, 4096)` | 61,440 after the `read`, and 65,536 after the `write` | | 32 gets 4,096. 31 gets 4,096 too, because there is no room for more |
| 3 | 31: `write(2, 904)` for the rest | 65,536 | 31 | |
| 4 | 32: `read(1, 65536)` | 0, and then 904 | | 32 gets 65,536, and 31 gets 904 |
| 5 | 32: `read(1, 65536)` | 0 | | 32 gets 904 |
| 6 | 32: `read(1, 65536)` | 0 | 32 | |
| 7 | 31 ends | 0 | | 32 gets 0, the end |
| 8 | 32 ends | The pipe is gone | | |

## How it is tested

Single tests cover each rule and each error of the pages, and each of the six ways in which the last user can go.

A random test compares the server with a model, a simple program that follows the pages. Up to 34 programs make pipes, admit others, read, write, ask without waiting, close, take back and end, also while others wait. After each step, the model says who must have an answer by now, and which bytes. Everybody else must still wait, and the server must use exactly as many Pages as the model says.

**No signal may be missing:** the model also knows which questions are open. A program must get its signal in the very step in which the answer to one of them changes, and no signal in any other step.

**The tests of the shell** use this server too, with small tools that take one step at a time. They let the programs of a pipeline end in every order, refuse each single request, and end the server at every moment. After each line, no pipe, stream, admission or program may be left. Random lines must print the same as in a real bash.
