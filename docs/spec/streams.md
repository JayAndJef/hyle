# Streams

A stream is a row of bytes that a program reads or writes in pieces: the text that somebody types, the contents of a file, or what a program prints. This page specifies the requests for that, protocol 5, version 3.

There is no server only for streams. [The file server](files.md), [the terminals](terminal.md), [the pipes](pipes.md) and [the network](network.md) each speak this protocol, next to one of their own. So a program that can print does not need to know whether its text goes to a screen or into a file.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** nothing keeps one program from using up all places of a server together with programs that it has started.

## Numbers and users

A stream has a **number**. The server chooses it, from 1 on, and never uses one for a second stream. Two servers can use the same number, so only server and number together name a stream.

A program can use a stream only if it is one of its **users**. It becomes one in three ways:

- It has opened the stream, with a request of the server's own protocol.
- The server's own protocol says so, as for the program that controls a terminal.
- Another user has [admitted](#admitting-a-program) it.

For everybody else, the stream does not exist: the answer is `NotFound`. A program can be a user of 64 streams of one server.

**All users share one position.** If two programs write into the same file through one stream, the second one goes on where the first has stopped. A program that opens the file again gets a stream of its own, with its own position.

A stream ends with its last user. A user is gone when it calls `close`, or when it ends. An admission that has not been used yet counts as a user.

## Admitting a program

A program gets its first streams from the one that starts it. These are the usual three: **`stdin`** for reading, **`stdout`** for printing, and **`stderr`** for messages about errors. [The start page](start-page.md) says where each of them leads.

1. The creator makes the new program with [`create`](process-server.md#create).
2. It calls `admit` for each stream that the program may use, at the server of that stream.
3. It writes the numbers of the streams into the start page, and starts the program.
4. The program sends its first request to the server, no matter which one. The server finds the admissions, and the program is a user of all these streams from then on.
5. If the program never starts, or shall not use a stream any more that it has not touched, the creator calls `take_back`. When the program has ended, that is not needed, but does no harm.

**Only the creator counts.** If a request comes from a program for which admissions wait, the server first asks the root program for [its creator](process-server.md#creator). Then it carries out those from the creator, and forgets all others for this program. Otherwise a program could guess the next number, and tell the server something about a program that is not its own.

An admission belongs to the program that has given it, until it is used. It ends with that program, and with the one that is admitted. So the server [watches](process-server.md#watch) both. Each program can have 256 admissions waiting at one server.

- If the program uses the stream already, nothing changes.
- If it is a user of 64 streams, the server forgets the admission.
- A creator can also admit a program that runs already. That counts from the next request of the program on.
- A server without room for another client answers the request in step 4 with `LimitReached`. The admissions stay.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x5_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x5_0001` | `buffer` | The same. The buffer has at least 16 Pages. A server with many clients can give the later ones less, but at least 1, as its page says |
| 16 | `0x5_0010` | [`read`](#read) | Returns the next bytes. Can **wait** |
| 17 | `0x5_0011` | [`write`](#write) | Adds bytes. Can **wait** |
| 18 | `0x5_0012` | [`close`](#close) | Gives up a stream |
| 19 | `0x5_0013` | [`admit`](#admit) | Lets another program use a stream |
| 20 | `0x5_0014` | [`take_back`](#take_back) | Ends admissions that were not used |
| 21 | `0x5_0015` | [`kind`](#kind) | Says what is behind a stream |
| 22 | `0x5_0016` | [`read_now`](#read_now-and-write_now) | Like `read`, but never waits |
| 23 | `0x5_0017` | [`write_now`](#read_now-and-write_now) | Like `write`, but never waits |
| 24 | `0x5_0018` | [`ready`](#ready) | Says whether a stream can be read or written now |
| 25 | `0x5_0019` | [`listen`](#listen) | Says where the caller hears that a stream is ready |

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

This also succeeds if there is no such program, or if nobody who uses this server has created it. Then the server keeps nothing, because the admission could never count. If another client has created the program, the admission stays until the first request of that program, and [does not count then](#admitting-a-program). Admitting the same program twice changes nothing.

Errors, in order:

1. The program is 0 or above 2^48 − 1, or is the caller: `InvalidArgument` with 2.
2. The caller is no user of the stream: `NotFound`.
3. The caller has 256 admissions waiting at this server, the server has nearly no memory left, or it watches 256 programs already: `LimitReached`.

## take_back

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Ends everything that the caller has admitted this program to and that the program has not used yet. What it has used stays. If nothing else waits for the program, it does not count towards the 256 any more that the server watches. It has no other errors, also if there is nothing to end.

## kind

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | 0 | 0 | 0 |
| Answer | 1 for a file, 2 for a terminal, 3 for a pipe, 4 for [a connection](network.md#the-connection-as-a-stream) | 1 for reading, 2 for writing, 3 for both | For a file its [number](files.md#look_up), otherwise 0 | 0 |

A program can use this to leave out colours in a file, or to notice that it reads from the file into which it writes. It must expect other numbers in word 1 later.

Error: the caller is no user of the stream: `NotFound`.

## Requests that do not wait

A program that waits in `read` hears nothing else: no other stream, and no signal. These four requests let it wait for several things at once, with one Notification for all of them.

1. It calls [`listen`](#listen) once at each server, with a capability for its Notification.
2. It asks with `read_now`, `write_now` or `ready`.
3. If the answer is that the stream is not ready, the server **remembers the question,** and signals once as soon as the answer would be another one.
4. The program waits for its Notification, and asks again.

**One question of each kind is remembered** for each program and stream: one for reading, and one for writing. Asking again changes nothing. A question is forgotten when the server has signalled, when the program closes the stream, and when it ends. Without `listen`, nothing is remembered.

A signal is no promise: somebody else can have read the bytes before the program asks. Then the answer is `NotYet` again, and the question is remembered again.

**A stream is ready for reading** if `read` would not wait. That is so at the end too, and if the server has lost what is behind the stream. **It is ready for writing** if `write_now` would take at least one byte of a long text, or would fail. **For a pipe, 4,096 bytes must be free,** so that a short text always fits. Each question about writing that a pipe remembers waits for that. Files are always ready, also those on [a stick](files.md#usb), where the four requests can take as long as the stick does.

## read_now and write_now

The words and errors are those of [`read`](#read) and [`write`](#write), with one more at the end: if the server would let the program wait, the answer is [`NotYet`](protocol.md#errors). So `LimitReached` never means that too many others wait. It only comes if the server has nearly no memory left to remember the question, also without `listen`.

If others wait in `read` for the same stream, the bytes that come next are for them.

**`write_now` with up to 4,096 bytes into a pipe takes all of them or none.** So such a text is never mixed with that of another program. If there is too little room for it, the answer is `NotYet`. A longer text can be taken in part, as with `write`.

## ready

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | 1 for reading, 2 for writing, 3 for both | 0 | 0 |
| Answer | The same numbers for what is ready, or 0 | 1 if the other end is gone, otherwise 0 | 0 | 0 |

What the program has asked for and what is not ready is remembered. **The other end is gone** for a pipe without a writer or without a reader, and for [a connection](network.md#the-connection-as-a-stream) that has ended. A direction for which the stream is not made is never ready, and is not remembered.

Errors, in order: word 2 is not 1, 2 or 3: `InvalidArgument` with 2. The caller is no user of the stream: `NotFound`. The server has nearly no memory left to remember the question: `LimitReached`.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 | Capability |
|---|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 | A Notification with the Write right |
| Answer | 0 | 0 | 0 | 0 | |

It follows [the rules for signals](protocol.md#hearing-of-something-later). It has nothing to do with a `listen` of the server's own protocol, such as [that of a terminal](terminal.md#listen). Questions that are open stay if a program calls it again. If one event answers several of them, that is one signal.

Errors, in order: no capability has arrived, or it cannot be signalled: `InvalidArgument` with 5. The server has no room for another client, or 192 others listen already: `LimitReached`. Each one needs a slot in the server, which has 255. In `files`, every stream is always ready, so it keeps nothing here, and has no such limit.

### Example

Program 32 waits for a pipe and a terminal at once. It has called `listen` at both.

| Step | Program | Server | Request | Answer |
|---|---|---|---|---|
| 1 | 32 | `pipes` | `ready(1, 1)` | 0, 0. `pipes` remembers it |
| 2 | 32 | `terminal/1` | `ready(1, 1)` | 0, 0. The terminal remembers it |
| 3 | 32 | | Waits for its Notification | |
| 4 | 31 | `pipes` | `write_now(2, 6)` | 6. `pipes` signals program 32 |
| 5 | 32 | `pipes` | `ready(1, 1)` | 1, 0 |
| 6 | 32 | `terminal/1` | `ready(1, 1)` | 0, 0 |
| 7 | 32 | `pipes` | `read_now(1, 65536)` | 6 |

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
