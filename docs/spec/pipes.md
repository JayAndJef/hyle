# Pipes

A pipe carries bytes from one program to another: what one writes, the other reads, in the same order. The server `pipes` keeps them. It is an ordinary program, offers the service `pipes`, and speaks two protocols: [streams](streams.md), and protocol 14, version 1, for making pipes.

The shell uses it for `ls | grep txt`: `stdout` of the first program and `stdin` of the second lead to the two ends of one pipe.

It serves up to 256 programs at once. At most about 120 of them can have a buffer, because the root program [lets a program share](memory-server.md#share) no more than 128 ranges.

**Not done:** nothing keeps one program from using up all pipes together with programs that it has started.

## The two ends

A pipe has two [streams](streams.md#numbers-and-users): one for writing and one for reading. Each has its own number and its own users. A pipe holds 65,536 bytes.

| What happens | The others notice |
|---|---|
| Somebody reads from an empty pipe | It **waits** until there are bytes, or until the writing end has no user any more. Then the answer is 0, the end |
| Somebody writes into a full pipe | It **waits** until there is room for at least one byte |
| The last user of the writing end is gone | Readers get the bytes that are left, and then the end |
| The last user of the reading end is gone | `write` fails with `NoReader`, also one that is waiting. The bytes in the pipe are lost |
| Both ends have no user | The pipe is gone |

An admission counts as a user until it is used or taken back. So a pipe does not end before the program that was admitted has begun. **Whoever makes a pipe should close its own ends,** or a reader waits for bytes that can only come from itself.

A program that never uses its stream keeps its admission until it ends. `pipes` [hears of its end](streams.md#admitting-a-program), and forgets the admission. So in `sleep 1 | cat`, `cat` ends after a second, although `sleep` never writes.

If several programs read, each byte goes to one of them. Whoever has waited longest gets its answer first.

**`read` and `write` can wait for 30 programs together,** as many as [`sleep`](clock.md#sleep) can, because a server can keep only so many requests. The next one gets `LimitReached`. [Requests that do not wait](streams.md#requests-that-do-not-wait) have no such limit. So the shell has at most 7 commands in a pipeline, which is 28 for all four shells.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0xe_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0xe_0001` | `buffer` | The same. The buffer has 16 Pages |
| 16 | `0xe_0010` | [`make`](#make) | Makes a pipe |

The requests of [protocol 5](streams.md#operations) do the rest, with the same buffer. `kind` answers 3 for a pipe.

| Number | Name | Means |
|---|---|---|
| 100 | `NoReader` | Nobody can ever read what is written |
| 101 | `Full` | The memory of the server is used up |

## make

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The stream for reading | The stream for writing | 0 | 0 |

The caller is the only user of both.

Errors, in order: a word is not 0: `InvalidArgument` with 0. The caller is a user of more than 62 streams here: `LimitReached`. There are 128 pipes: `LimitReached`. There is no memory left: `Full`.

## When nobody reads

`cat large | head` should end as soon as `head` has seen enough. So [the runtime](start-page.md#what-the-streams-are-for) ends a program whose `stdout` leads to a pipe without a reader, without a message and with the code 141. That is the number with which a program ends in this case on Linux.

## Example

The shell, program 20, runs `ls | cat`.

| Step | Program | Request | Answer |
|---|---|---|---|
| 1 | 20 | `make()` | 1 for reading, 2 for writing |
| 2 | 20 | `admit(2, 31)`, `admit(1, 32)` | Success. 31 will be `ls`, and 32 `cat` |
| 3 | 20 | `close(1)`, `close(2)` | Success |
| 4 | 32 | `read(1, 65536)` | Waits |
| 5 | 31 | `write(2, 6)`, `a.txt` and 10 | 6. Program 32 gets the 6 bytes |
| 6 | 32 | `read(1, 65536)` | Waits |
| 7 | 31 | Ends | Program 32 gets 0, the end |
| 8 | 20 | `take_back(31)` | Success, with nothing to end |
| 9 | 32 | Ends | Nobody uses the pipe, so it is gone |
| 10 | 20 | `take_back(32)` | Success, with nothing to end |
