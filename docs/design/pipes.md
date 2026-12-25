# Design: pipes

The server `pipes` keeps bytes between two programs: what one writes, the other one reads. [The page about pipes](../spec/pipes.md) says what it promises. This page says how it works inside. The code is in `user/pipes`.

**Not done:** waiting for several pipes at once. A program that has started others can use up all 128 pipes together with them.

**Not tested:** what happens when the heap has no memory left. On the host, the tests use the memory of Linux for it. They do test what happens when there is none for pipes and buffers.

## Parts

| Part | Knows |
|---|---|
| `Clients`, from the runtime | Which programs have something here, and their buffers. It hears when one ends |
| `Users`, from the runtime | Who uses which stream, and which admissions wait |
| `Pipes` | The pipes, with their numbers and bytes. It knows nothing of programs |
| The list | Who waits in `read` or `write`, the oldest request first |

The first two are [the same as in other servers](runtime.md#the-users-of-streams).

## How bytes go through

```text
 buffer of the writer ──► pipe ──► buffer of the reader
      16 Pages          16 Pages        16 Pages
```

All three are memory of the server. A pipe is a ring: after its last byte comes the first one again. So nothing has to be moved when somebody has read a part.

**Each `read` and `write` takes the same way,** whether or not it has to wait:

1. The server checks it, and puts it into the list.
2. It looks for the oldest request in the list that need not wait.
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

The last user can go in five ways, and `Users` reports all of them in the same way:

- It calls `close`.
- It ends.
- It was an admission, and is taken back.
- It was an admission, and the program that has given it ends.
- It was an admission, and does not count when the program comes. It was not from the creator, or the program uses 32 streams already.

The last one happens before the server looks at the request, so it wakes others also if the request then fails.

**A program waits no more** if it ends, or if it asks something new. The first request then gets `Gone`, as [for every server](runtime.md#the-loop).

**There are 31 Replies:** one for each of the 30 programs that can wait, and one that [stays free](../spec/protocol.md#rules-that-keep-servers-running) for the next request. With the Notification of the server, these are the [32 objects](../spec/process-server.md#make) that a program can have. A request that need not wait gets its answer at once and is never kept, so it works also while 30 others wait.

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
| Lists of users, if 128 programs have given 64 admissions each | 500 |

- **1,100 Pages** are enough for four shells with 7 commands in a pipeline each: 24 pipes and 28 programs.
- **4,900 Pages** are enough for everything that the limits allow: 128 pipes, and 128 programs with a buffer.

These numbers are calculated, and not measured in a running system.

With fewer, some requests fail, and all pipes that exist go on:

| Request | Answer without memory |
|---|---|
| `make` | `Full` |
| `buffer`, `admit` | `LimitReached` |
| The first one of a program with admissions | `LimitReached`. The admissions stay |

For `make`, `admit` and the last row, the server first makes sure that its heap has 16 KiB left. Rust's lists would end the program otherwise.

**128 programs** can have something here at once, because the root program tells a server of the end of [no more than that](../spec/process-server.md#watch).

## How the shell uses it

The code is in `user/shell/src/pipeline.rs`. For a line such as `a | b | c`, the shell takes these steps:

1. It replaces `~`, `$?` and `*` in the words of all commands. If a `*` has become a name that [the shell refuses](../spec/shell.md#what-is-refused), nothing runs.
2. It makes all pipes, here two. If it cannot get all of them, it closes those that it has, and nothing runs. The result is 126.
3. For each command from left to right, it opens the files of the redirections, admits the program to its streams, and starts it. **Then it closes its own ends of the pipes that this command needed,** also if the command could not be started.
4. It waits until a program ends, and calls `take_back` for this one at once. It repeats this until all have ended.

**Without the closing in step 3, a reader would never see the end,** because the shell would still count as a writer. Without `take_back` in step 4, the same happens with a program that ends before it has used its pipe: its admission stays, and counts as a user.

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

Single tests cover each rule and each error of the pages, and each of the five ways in which the last user can go.

A random test compares the server with a model, a simple program that follows the pages. Up to 34 programs make pipes, admit others, read, write, close, take back and end, also while others wait. After each step, the model says who must have an answer by now, and which bytes. Everybody else must still wait, and the server must use exactly as many Pages as the model says.

**The tests of the shell** use this server too, with small tools that take one step at a time. They let the programs of a pipeline end in every order, refuse each single request, and end the server at every moment. After each line, no pipe, stream, admission or program may be left. Random lines must print the same as in a real bash.
