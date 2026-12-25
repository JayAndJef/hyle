# The start page

A new program gets one number from the one that starts it, the argument of [`begin`](process-server.md#begin). For a tool such as `ls`, that is too little: it needs the words of its command, and streams for its text. The start page holds both. The argument is its address.

The kernel and the root program know nothing about it. It is an agreement between programs, and the runtime reads and writes it on both sides.

**Not done:** an environment, which is a list of names and values as in Unix.

## Where it is

The creator puts it into the new program with [`fill`](process-server.md#fill), with access 1, which is only reading. It can have up to 64 Pages in a row, and starts at a multiple of 4,096. An argument of 0 means that there is no start page.

A program whose argument means something else has no start page either. `init` is one, and so is every program that is made to be started with a number. So the page of a program says whether it expects a start page.

## Its contents

All numbers have the lowest byte first.

| Bytes | Hold |
|---|---|
| 0 to 7 | `locOSrun` in ASCII |
| 8 to 11 | The version of this format, 1 |
| 12 to 15 | How many bytes of the page are used, all parts included |
| 16 to 19 | How many words there are |
| 20 to 23 | 0 |
| 24 to 55 | `stdin` |
| 56 to 87 | `stdout` |
| 88 to 119 | `stderr` |
| From 120 on | The words, one directly after the other |

**A stream** has 32 bytes: the [name of the service](protocol.md#text) with 24 bytes, and the [number of the stream](streams.md#numbers-and-users) there. If all 32 are 0, the program has no such stream.

**A word** is its length in 4 bytes, and then its text in UTF-8, without a zero at the end. For a tool, word 0 is the name under which it was called, as in Linux. The others are its arguments. The length can be 0.

After the last word, everything up to the end of the Page is 0.

## Settings for servers

A server gets its settings as words too. Each has the form `name=value`, such as `limit=16384`. Here word 0 is the name of the server. A server ignores a name that it does not know, and writes that to the log. For a value that makes no sense, it uses the one that it has built in, and writes that to the log too.

## What the program checks

A creator can do whatever it wants with a new program anyway. So a mistake here harms only the new program. The runtime checks before `main` runs:

1. The bytes 0 to 11 are as above, and the number of used bytes is from 120 to 262,144.
2. Every word ends within the used bytes, and is UTF-8. After the last word, no used byte is left.
3. The name of a stream is a valid name or empty, and its number is 0 exactly if the name is empty.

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
| 0 | `locOSrun`, 1, 132, 2, 0 |
| 24 | `terminal/1`, filled up to 24 bytes, and 1 |
| 56 | `files`, filled up to 24 bytes, and 5 |
| 88 | `terminal/1`, filled up to 24 bytes, and 2 |
| 120 | 2, `ls` |
| 126 | 2, `-l` |
| 132 | Nothing: the used bytes end here |
