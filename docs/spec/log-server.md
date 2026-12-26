# The log server

The log server writes the text of all programs to the serial port, and keeps the last 64 KiB of it. It is an ordinary program, offers the service `log`, and speaks protocol 4, version 2.

This page lists its requests. What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** reading from the serial port, waiting for new lines, and keeping lines on the disk. If the server ends, unfinished lines and all old ones are lost.

## Who may use it

Whoever may [connect](process-server.md#services) to the name `log`. That includes reading what others have written. `init`, all servers and the shells have it. A shell passes it on only to `/bin/log`, so no other tool and no untrusted program can read the log. The root program knows nothing about this name. `init` starts the server before all others, and [hands it the ports](process-server.md#give_ports) of the serial port, 0x3f8 to 0x3ff.

The kernel and the root program write to the same port without this server: when the computer starts, when `init` ends, and when they find a mistake in themselves. Such a line can appear in the middle of another one, and is not kept here. `init` writes [the lines of the kernel](init.md#what-it-starts) from the start of the computer to the log once more.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x4_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x4_0001` | `buffer` | The same. The buffer has 1 Page. Up to 8 programs can have one at the same time, and for others the answer is `LimitReached` |
| 16 | `0x4_0010` | [`write`](#write) | Adds text to the line of this program |
| 17 | `0x4_0011` | [`read`](#read) | Copies old lines into the buffer |

No operation waits, and the protocol has no errors of its own.

## write

| | Words 1 to 4 |
|---|---|
| Request | 1 to 32 characters, with the first one in the lowest byte of word 1. The rest is 0 |
| Answer | 0 |

Allowed are the characters from space to `~`, and the end of a line, which is 10.

**The end of a line** can only be the last character. So one request writes two lines at most.

**Lines never mix.** The server keeps the text of each program until its line ends. Then it writes the whole line, with the number of the program and a space in front, such as `[7] hello`, and the character 10 after it. An empty line is `[7] ` too. The answer comes after that. The server also ends a line by itself in three cases:

- The line has 120 characters, and another one comes that is not the end of the line. The rest follows as a new line.
- The program ends.
- 64 programs have an unfinished line, and another program would leave one too. Then the server ends the line that was started first.

Errors, in order:

1. The text has any other character, the end of a line before the last character, a character after a zero, or none at all: `InvalidArgument` with 1.
2. The program has ended, and the text would start an unfinished line: `Gone`. If it has one already, the server adds the text, and ends the line when it hears of the end.

The serial port is slow: a line of 120 characters takes about 10 ms. If the port is not ready for a long time, about 0.2 s, the rest of the line is lost. From then on, the server looks only once whether the port is ready before it starts a line. If not, the whole line is lost, so a stuck port does not stop the computer. The first line after that starts with the character 10. Until a line is written, no program with a lower priority runs, unless the [shares](processor-time.md) of both the server and the program that writes are used up. When the server starts, it first sends the character 10, because an earlier one may have ended within a line.

**A program can hold up others in two ways:**

- **By writing all the time.** The program that writes pays for the time that the port needs, as long as its share has time left. After that, the server pays with its own share, which `init` makes [small](init.md#what-it-starts). So all others keep their shares, but the lines of other programs come later.
- **With many programs that end within a line at once.** The server then writes up to 64 lines, which takes about 0.7 s in all. Nobody has asked for that at the moment, so the server pays. Once its share is used up, it goes on in the next period, and others run meanwhile.

## read

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | A place in the text | 0 | 0 | 0 |
| Answer | The place of the first byte in the buffer | How many bytes there are, 0 to 4,096 | The end of the text | 0 |

**The place** counts all bytes that the server has kept since it started, from 0 on. A line is kept as it goes to the serial port, with number, space and the character 10. It is kept as soon as it ends, whether or not the port could take it. The character 10 that the server sends when it starts, or after a stuck port, does not count.

The server keeps the last 65,536 bytes. If the place in the request is older than that, the answer begins with the first whole line that is still there. So whoever reads from 0 on, and then always from word 1 plus word 2, gets every line that is still kept, once and in order. Only lines that are dropped while it reads are missing, and it can see that from word 1. If lines were dropped, what it has read last can be half a line. The answer has 0 bytes only if the place is the end of the text.

Errors, in order:

1. The place is after the end of the text: `InvalidArgument` with 1.
2. The caller has no buffer: `NotAllowed`.

## Example

| Step | Program | Request | On the serial port |
|---|---|---|---|
| 1 | 7 | `write("one, ")` | |
| 2 | 8 | `write("hello\n")` | `[8] hello` |
| 3 | 7 | `write("two\n")` | `[7] one, two` |
| 4 | 8 | `write("bye")` | |
| 5 | 8 | Ends | `[8] bye` |
| 6 | 9, `log` | `read(0)` | Nothing. The answer is 0, 31 and 31, and the buffer holds the three lines |
