# Streams

A stream is a row of bytes that a program reads or writes in pieces: the text that somebody types, the contents of a file, or what a program prints. This page specifies the requests for that, protocol 5, version 2.

There is no server only for streams. [The file server](files.md), [the terminals](terminal.md), [the pipes](pipes.md) and [the network](network.md) each speak this protocol, next to one of their own. So a program that can print does not need to know whether its text goes to a screen or into a file.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** waiting for several streams at once. Nothing keeps one program from using up all places of a server together with programs that it has started.

## Numbers and users

A stream has a **number**. The server chooses it, from 1 on, and never uses one for a second stream. Two servers can use the same number, so only server and number together name a stream.

A program can use a stream only if it is one of its **users**. It becomes one in three ways:

- It has opened the stream, with a request of the server's own protocol.
- The server's own protocol says so, as for the program that controls a terminal.
- Another user has [admitted](#admitting-a-program) it.

For everybody else, the stream does not exist: the answer is `NotFound`. A program can be a user of 32 streams of one server.

**All users share one position.** If two programs write into the same file through one stream, the second one goes on where the first has stopped. A program that opens the file again gets a stream of its own, with its own position.

A stream ends with its last user. A user is gone when it calls `close`, or when it ends. An admission that has not been used yet counts as a user.

## Admitting a program

A program gets its first streams from the one that starts it. These are the usual three: **`stdin`** for reading, **`stdout`** for printing, and **`stderr`** for messages about errors. [The start page](start-page.md) says where each of them leads.

1. The creator makes the new program with [`create`](process-server.md#create).
2. It calls `admit` for each stream that the program may use, at the server of that stream.
3. It writes the numbers of the streams into the start page, and starts the program.
4. The program sends its first request to the server, no matter which one. The server finds the admissions, and the program is a user of all these streams from then on.
5. When the program has ended, the creator calls `take_back` at every server where it has admitted it. This ends the admissions that were never used.

**Only the creator counts.** If a request comes from a program for which admissions wait, the server first asks the root program for [its creator](process-server.md#creator). Then it carries out those from the creator, and forgets all others for this program. Otherwise a program could guess the next number, and tell the server something about a program that is not its own.

An admission belongs to the program that has given it, until it is used. It ends with that program. Each program can have 64 admissions waiting at one server.

- If the program uses the stream already, nothing changes.
- If it is a user of 32 streams, the server forgets the admission.
- A creator can also admit a program that runs already. That counts from the next request of the program on.
- A server without room for another client answers the request in step 4 with `LimitReached`. The admissions stay.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x5_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x5_0001` | `buffer` | The same. The buffer has at least 16 Pages |
| 16 | `0x5_0010` | [`read`](#read) | Returns the next bytes. Can **wait** |
| 17 | `0x5_0011` | [`write`](#write) | Adds bytes. Can **wait** |
| 18 | `0x5_0012` | [`close`](#close) | Gives up a stream |
| 19 | `0x5_0013` | [`admit`](#admit) | Lets another program use a stream |
| 20 | `0x5_0014` | [`take_back`](#take_back) | Ends admissions that were not used |
| 21 | `0x5_0015` | [`kind`](#kind) | Says what is behind a stream |

The page of the server says whether `read` and `write` wait there. For files, they never do. The buffer is the same one that the server's own protocol uses.

The protocol has no errors of its own, but a server can answer with those of its own protocol. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The sections below list the other errors in the order in which they count.

## read

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | How many bytes at most | 0 | 0 |
| Answer | How many bytes there are | 0 | 0 | 0 |

The bytes are at the start of the buffer. There can be fewer than the program has asked for, also if more follow. **0 means the end.** At a terminal, somebody can type more after the end, so a program can ask again.

Errors, in order:

1. The caller has no buffer: `NotAllowed`.
2. The number of bytes is 0, or larger than the buffer: `InvalidArgument` with 2.
3. The caller is no user of the stream: `NotFound`.
4. The stream is not for reading: `NotAllowed`.
5. The server cannot let another program wait: `LimitReached`.

## write

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | How many bytes | 0 | 0 |
| Answer | How many of them the server has taken | 0 | 0 | 0 |

The bytes are at the start of the buffer. The server takes at least one, or the request fails. If it has taken fewer than all, the program sends the rest again.

The errors are those of `read`, with "for writing" in 4. If the server cannot store a single byte, that is an error of its own protocol.

## close

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The caller is no user of the stream any more. Others can go on using it.

Error: the caller is no user of the stream: `NotFound`.

## admit

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | The program | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The server does not check whether there is such a program, because it cannot. Admitting the same program twice changes nothing.

Errors, in order:

1. The program is 0 or above 2^48 − 1, or is the caller: `InvalidArgument` with 2.
2. The caller is no user of the stream: `NotFound`.
3. The caller has 64 admissions waiting at this server, or the server has nearly no memory left: `LimitReached`.

## take_back

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Ends everything that the caller has admitted this program to and that the program has not used yet. What it has used stays. It has no other errors, also if there is nothing to end.

## kind

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | 0 | 0 | 0 |
| Answer | 1 for a file, 2 for a terminal, 3 for a pipe, 4 for [a connection](network.md#the-connection-as-a-stream) | 1 for reading, 2 for writing, 3 for both | For a file its [number](files.md#look_up), otherwise 0 | 0 |

A program can use this to leave out colours in a file, or to notice that it reads from the file into which it writes. It must expect other numbers in word 1 later.

Error: the caller is no user of the stream: `NotFound`.

## Example

The shell, program 20, runs `ls > a.txt`. It is a user of stream 2 at `terminal/1`.

| Step | Program | Server | Request | Answer |
|---|---|---|---|---|
| 1 | 20 | `files` | Opens `a.txt` for writing | Stream 5 |
| 2 | 20 | Root program | `create(…)` | 31, the number of `ls` |
| 3 | 20 | `files` | `admit(5, 31)` | Success |
| 4 | 20 | `terminal/1` | `admit(2, 31)`, for `stderr` | Success |
| 5 | 20 | `files` | `close(5)` | Success. The stream stays, because of the admission |
| 6 | 31 | `files` | `write(5, 12)` | 12. The server has asked for the creator of 31, which is 20 |
| 7 | 32 | `files` | `write(5, 1)` | `NotFound` |
| 8 | 31 | | Ends | `files` hears of it. Nobody uses stream 5 any more, so it ends |
| 9 | 20 | `terminal/1` | `take_back(31)` | Success. `ls` has asked `terminal/1` nothing, so its admission was still waiting |
| 10 | 20 | `files` | `take_back(31)` | Success. There was nothing left |
