# The start page

A new program gets one number from the one that starts it, the argument of [`begin`](process-server.md#begin). For a tool such as `ls`, that is too little: it needs the words of its command, and streams for its text. The start page holds both, and for [Unix programs](unix.md) also their environment and all their descriptors. The argument is its address.

The kernel and the root program know nothing about it. It is an agreement between programs, and the runtime reads and writes it on both sides.

## Where it is

The creator puts it into the new program with [`fill`](process-server.md#fill), with access 1, which is only reading. It can have up to 64 Pages in a row, and starts at a multiple of 4,096. An argument of 0 means that there is no start page.

A program whose argument means something else has no start page either. `init` is one, and so is every program that is made to be started with a number. So the page of a program says whether it expects a start page.

**There are two versions.** The runtime reads both. A program for Hyle ignores what only version 2 has, apart from the word about [streams that lead nowhere](#version-2). A Unix program needs version 2.

## Its contents

All numbers have the lowest byte first.

| Bytes | Hold |
|---|---|
| 0 to 7 | `hyle-run` in ASCII |
| 8 to 11 | The version of this format, 1 or [2](#version-2) |
| 12 to 15 | How many bytes of the page are used, all parts included |
| 16 to 19 | How many words there are |
| 20 to 23 | 0. In version 2, how many descriptors there are |
| 24 to 55 | `stdin` |
| 56 to 87 | `stdout` |
| 88 to 119 | `stderr` |
| From 120 on | The words, one directly after the other. In version 2, they begin at 216 |

**A stream** has 32 bytes: the [name of the service](protocol.md#text) with 24 bytes, and the [number of the stream](streams.md#numbers-and-users) there. If all 32 are 0, the program has no such stream.

**A word** is its length in 4 bytes, and then its text in UTF-8, without a zero at the end. For a tool, word 0 is the name under which it was called, as in Linux. The others are its arguments. The length can be 0.

After the last word, everything up to the end of the Page is 0.

### Version 2

| Bytes | Hold |
|---|---|
| 120 to 143 | The name of the service of [the terminal of the session](unix.md#the-terminal), or 0 |
| 144 to 151 | The number of the program itself |
| 152 to 159 | The number of its creator. Neither of the two is 0 or above 2^48 − 1 |
| 160 to 167 | The set of [signals](copies.md#operations) that the program ignores |
| 168 to 175 | The set of signals that it blocks |
| 176 to 191 | When its alarm is due: whole seconds since 1970 and billionths, each with 8 bytes. There are fewer than 1,000,000,000 billionths. Both are 0 if it has none |
| 192 to 199 | After how many billionths of a second the alarm comes again, or 0. Without an alarm, it is 0 |
| 200 to 203 | How many entries the environment has |
| 204 to 207 | What `umask` was set to |
| 208 to 211 | Which streams lead nowhere, as a sum: 1 for `stdin`, 2 for `stdout`, 4 for `stderr` |
| 212 to 215 | 0 |
| From 216 on | The words, then the environment, and then the descriptors |

**An entry of the environment** has the form of a word: its length, and then its text. The text can be any bytes but 0. In version 2, the same goes for the words. A program for Hyle ends with the code 358 if a word is not UTF-8.

**A stream that leads nowhere** has no service. A program that prints there loses its text, and does not print to the log. One that reads there finds the end.

**A descriptor** has 56 bytes, and then the path of a folder if it is one. They are in the order of their numbers, each number comes once, and is from 0 to 255:

| Bytes | Hold |
|---|---|
| 0 to 3 | Its number |
| 4 to 7 | What it is: 1 for a stream, 2 for a folder, 3 for `/dev/null`, 4 for `/dev/zero`, 5 for `/dev/random` |
| 8 to 11 | The sum of 1 for reading, 2 for writing, 4 if every write goes to the end, and 8 for `O_NONBLOCK` |
| 12 to 15 | The number of the lowest descriptor that is the same as this one, because one of them came from `dup`. That one stands before it in the page, has its own number here, and the same bytes 4 to 11 and 16 to 47, and the same path. Otherwise its own number |
| 16 to 47 | The stream, as in bytes 24 to 55 of the page. 0 if it is none |
| 48 to 51 | The length of the path of a folder, which is not 0. Otherwise 0. The path can have any bytes but 0 |
| 52 to 55 | 0 |

**The descriptors count for a Unix program,** and the three streams at the start of the page for one of Hyle. Whoever starts a program fills in both. The two streams of the terminal in bytes 120 to 143 have the numbers [1 and 2](terminal.md#its-two-streams).

The program's own number is here because no request returns it. After `fork`, the copy gets its number as the argument of [`begin`](process-server.md#begin), and no start page.

## Settings for servers

A server gets its settings as words too. Each has the form `name=value`, such as `limit=16384`. Here word 0 is the name of the server. A server ignores a name that it does not know, and writes that to the log. For a value that makes no sense, it uses the one that it has built in, and writes that to the log too.

## What the program checks

A creator can do whatever it wants with a new program anyway. So a mistake here harms only the new program. The runtime checks before `main` runs:

1. The bytes 0 to 11 are as above, and the number of used bytes is from 120, or 216 in version 2, to 262,144.
2. Every word ends within the used bytes. In version 1, it is UTF-8, and after the last word, no used byte is left.
3. The name of a stream is a valid name or empty, and its number is 0 exactly if the name is empty.
4. In version 2, no word and no entry of the environment has the byte 0. Every entry and every descriptor with its path ends within the used bytes, and after the last descriptor, none is left. The numbers of the descriptors rise, and all that is 0 above is 0. A number for which there is no meaning above is wrong, and so is a sum with an unknown part. A stream that leads nowhere has no name.

A program for Hyle checks only what it uses of version 2: the sizes, that its words are UTF-8, its three streams, and which of them lead nowhere. So it takes a word with the byte 0, as in version 1.

If something is wrong, the program ends with the code 358, which is 256 + 102. After a panic, it is 357, or 256 + 101. A shell shows the lowest 8 bits. It cannot end with a code above 255 itself, so nobody can take its `exit` for such a failure.

The program cannot find out how many Pages it was given. So if the argument is no address of a Page, or fewer Pages are there than bytes 12 to 15 say, it crashes.

## What the streams are for

The runtime connects to the service of a stream when the program first uses it.

| Stream | Used by |
|---|---|
| `stdin` | Whatever the program reads |
| `stdout` | `print!` and `println!` |
| `stderr` | `eprint!` and `eprintln!`, and the reason of a panic |

**A program without a start page prints to [the log](log-server.md)** with all four. So does a server that has a start page without streams, if it may connect to `log`.

**If nobody can read the text any more,** because `stdout` leads to [a pipe without a reader](pipes.md#when-nobody-reads), `print!` ends the program with the code 141.

**If a stream has gone** in another way, the text is lost and the program goes on. A tool that wants to know uses the functions that return an error.

## Example

The shell starts `ls -l` with `stdout` in stream 5 of `files`:

| Bytes | Hold |
|---|---|
| 0 | `hyle-run`, 1, 132, 2, 0 |
| 24 | `terminal/1`, filled up to 24 bytes, and 1 |
| 56 | `files`, filled up to 24 bytes, and 5 |
| 88 | `terminal/1`, filled up to 24 bytes, and 2 |
| 120 | 2, `ls` |
| 126 | 2, `-l` |
| 132 | Nothing: the used bytes end here |
