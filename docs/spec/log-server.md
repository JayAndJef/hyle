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

## Example

| Step | Program | Request | On the serial port |
|---|---|---|---|
| 1 | 7 | `write("one, ")` | |
| 2 | 8 | `write("hello\n")` | `[8] hello` |
| 3 | 7 | `write("two\n")` | `[7] one, two` |
| 4 | 8 | `write("bye")` | |
| 5 | 8 | Ends | `[8] bye` |
