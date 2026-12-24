# The log server

The log server writes the text of all programs to the serial port. It is an ordinary program, offers the service `log`, and speaks protocol 4, version 1.

This page lists its requests. What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** reading from the serial port, keeping old lines, and showing text on the screen. If the server ends, unfinished lines are lost.

## Who may use it

Whoever may [connect](process-server.md#services) to the name `log`. The root program knows nothing about this name. `init` starts the server before all others, and [hands it the ports](process-server.md#give_ports) of the serial port, 0x3f8 to 0x3ff.

The kernel and the root program write to the same port without this server: when the computer starts, when `init` ends, and when they find a mistake in themselves. Such a line can appear in the middle of another one.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x4_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0x4_0010` | [`write`](#write) | Adds text to the line of this program |

There is no `buffer`, no operation waits, and the protocol has no errors of its own.

## write

| | Words 1 to 4 |
|---|---|
| Request | 1 to 32 characters, with the first one in the lowest byte of word 1. The rest is 0 |
| Answer | 0 |

Allowed are the characters from space to `~`, and the end of a line, which is 10.

**Lines never mix.** The server keeps the text of each program until its line ends. Then it writes the whole line, with the number of the program in front, such as `[7] hello`. It also ends a line by itself in two cases:

- The line has 120 characters, and another one comes. The rest follows as a new line.
- The program ends.

Errors, in order:

1. The text has any other character, a character after a zero, or none at all: `InvalidArgument` with 1.
2. The program has ended: `Gone`.
3. 64 other programs have an unfinished line, and this text would leave another one: `LimitReached`. Nothing has been written then.

The serial port is slow: a line of 120 characters takes about 10 ms. If the port is not ready for a long time, the rest of the line is lost.

## Example

| Step | Program | Request | On the serial port |
|---|---|---|---|
| 1 | 7 | `write("one, ")` | |
| 2 | 8 | `write("hello\n")` | `[8] hello` |
| 3 | 7 | `write("two\n")` | `[7] one, two` |
| 4 | 8 | `write("bye")` | |
| 5 | 8 | Ends | `[8] bye` |
