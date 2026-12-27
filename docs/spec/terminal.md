# Terminals

A terminal is the place where a person and programs exchange text. Programs print into it, and read what is typed. Hyle has four, and each one fills the whole [screen](screen.md) when it is visible.

Each terminal is a program of its own, so if one crashes, the others go on. They offer the services `terminal/1` to `terminal/4`, and speak protocol 7, version 2, together with [streams](streams.md). What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** marking and copying text, tabs of another width than 8, and characters made of several numbers of Unicode. Many escape codes are ignored.

## Its two streams

| Stream | For |
|---|---|
| 1 | Reading what is typed |
| 2 | Printing |

They last as long as the terminal, also without users.

**The controller** is the program that `init` has named with [`control`](#control). That is the shell. It is a user of both streams from then on, and [admits](streams.md#admitting-a-program) the programs that it starts.

If the controller ends, only `init` can name a new one. If a terminal ends, [`init` also ends its shell](init.md#when-a-program-ends). Other programs keep their streams.

## Three ways of reading

**By lines** is the normal way. The terminal shows what is typed, and lets the person correct it. `read` returns text only when a line is finished. Until then, it **waits**.

| Key | Does |
|---|---|
| Enter | Finishes the line. The byte 10 at its end is a part of it |
| Backspace, Ctrl+H | Removes the last character |
| Ctrl+W | Removes the last word, with the spaces behind it |
| Ctrl+U | Removes the whole line |
| Ctrl+D | In an empty line: the end, so one `read` returns 0 bytes. Otherwise it finishes the line without the byte 10 |
| Ctrl+C | Removes the line, and [asks the running program to stop](#stopping-a-program) |
| Tab, and all other characters without Ctrl and Alt | Join the line |

Together with Ctrl, a letter means the same as its capital. All other keys do nothing: those without a character, Escape, and other characters with Ctrl or Alt.

A line can have 1,024 bytes together with the byte 10, so Enter always fits. Characters that do not fit are ignored. One `read` never returns more than one line. If a program asks for fewer bytes than a line has, the next `read` returns the rest. If a program has ended while it waited, its line goes to the next one that reads.

**By keys:** one program gets every [key](keyboard.md#keys) at once, and the terminal shows nothing by itself. The shell and editors use this. A program asks for it with [`set_keys`](#set_keys), and gets the keys with [`next_key`](#next_key). While it lasts, `read` waits.

- When a program changes to keys, all that was typed and not read becomes keys again: finished lines, the unfinished one, and Ctrl+D. The person sees the text a second time if the program shows it.
- When that program changes back or ends, the terminal reads as [the mode](#set_mode) says, by lines or as bytes. Keys that it has not fetched count as if they were typed at this moment, also Ctrl+C.
- So nothing is lost if somebody types ahead. The terminal keeps 4,096 keys that nobody has read, in all three ways together. It ignores further ones, apart from Ctrl+C and Ctrl+\ where they stop a program.

**As bytes** is for Unix programs such as `vim`. [`set_mode`](#set_mode) switches the lines off. Then every key becomes bytes at once, which `read`, `read_now` and `ready` of [streams](streams.md) see. `read` waits only if there are none.

| Key | Bytes |
|---|---|
| A character | Its UTF-8 |
| Enter | 10, or 13 if the mode says so |
| Backspace, Ctrl+H, Tab, Escape | 127, 8, 9, 27 |
| Shift+Tab | `ESC [ Z` |
| Ctrl with a letter | 1 to 26. So Ctrl+M is always 13, and Ctrl+J always 10, whatever Enter gives |
| Ctrl with Space or `@`, `[`, `]`, `^`, `_` or `/`, `?` | 0, 27, 29, 30, 31, 127 |
| Ctrl with any other character, Enter, Tab or Backspace | The same as without Ctrl |
| Up, Down, Right, Left | `ESC [ A`, `B`, `C`, `D` |
| Home, End | `ESC [ H`, `ESC [ F` |
| Insert, Delete, Page Up, Page Down | `ESC [ 2 ~`, `3`, `5`, `6` |
| F1 to F4 | `ESC O P`, `Q`, `R`, `S` |
| F5 to F12 | `ESC [ 15 ~`, `17`, `18`, `19`, `20`, `21`, `23`, `24` |
| Alt with a key that gives a character or one of the bytes up to 127 | 27 and then the same |
| One of the keys from Up to F12 with Shift, Alt or Ctrl | The number 1 + 1 for Shift + 2 for Alt + 4 for Ctrl is added, as in `ESC [ 1 ; 5 A`, `ESC [ 3 ; 5 ~` and `ESC [ 1 ; 2 P` |

`ESC` stands for the byte 27, and the spaces are not sent. These are the bytes of `xterm`. **Ctrl+\ never becomes a byte.** Shift with Page Up and Page Down neither, because they scroll.

- If the mode says that the terminal shows what is typed, it shows characters as usual, goes to the next row for 10 and 13, and shows every other byte below 32 as `^` and a letter, such as `^A`, and 127 as `^?`.
- When a terminal changes from lines to bytes, what was typed and not read can be read at once, also the unfinished line. A Ctrl+D that nobody has read becomes the byte 4. When it changes back, unread bytes stay as they are, and count as finished.
- While a program reads by keys, that comes first.
- The bytes of one key are never separated by those of another one, but one `read` can end in the middle of them.

**In all three ways,** Shift with Page Up and Page Down scrolls by one screen, through the last 1,000 lines that have left it at the top. The terminal handles these two itself. Any other key leads back to the end.

## Stopping a program

| Key | When | Effect |
|---|---|---|
| Ctrl+C | Reading by lines or as bytes | The controller gets a signal. If [the mode](#set_mode) switches that off, it is the character 3 |
| Ctrl+C | Reading by keys | An ordinary key for the program that has asked for keys |
| Ctrl+\ | Always | The controller gets a signal. If it reads by keys itself, it gets the key instead. The unfinished line stays |

The terminal ends nothing. The controller hears the signal, asks with [`next_stop`](#next_stop), and decides. For Unix programs, it can ask with [`front`](#set_front-and-front) which group is meant. Ctrl+\ is for a program that reads by keys and hangs.

For Ctrl+C and Ctrl+\, the terminal shows `^C` or `^\`, unless they are ordinary keys, or [the mode](#set_mode) shows nothing.

## What can be printed

Text is UTF-8. Bytes that are not appear as the character U+FFFD. A character can be split over several requests, if the same program sends its parts one after the other. **A character takes one column, or two** if it is a wide one, such as those of Chinese and most pictures. The widths are those of `musl`, so that programs and the terminal agree. One without a width, such as an accent that belongs to the character before, is not shown. A wide one that does not fit into the last column goes to the next row. If a half of a wide one is replaced, the other half becomes a space. If the font does not have a character, a box appears. The [font](screen.md) has no wide ones, so such a character appears as a box with an empty column behind it.

**After the last column,** the cursor stays there until the next character comes, which then goes to the next row. So a full row followed by the character 10 leaves no empty row.

| Character | Effect |
|---|---|
| 7 | Nothing |
| 8 | One column to the left |
| 9 | To the next column that is a multiple of 8, or to the last one |
| 10 | To the start of the next row. In the last row of [the region](#the-region), the region moves up |
| 13 | To the start of the row |
| All others below 32, and 127 to 159 | Nothing |

**Escape codes** begin with the character 27. Those that matter here go on with `[`. The terminal understands these, with the same meaning as on other systems:

| Code | Does |
|---|---|
| `A`, `B`, `C`, `D` | Moves the cursor up, down, right or left by a number of places |
| `G`, `d` | Moves the cursor to a column or a row |
| `H`, `f` | Moves the cursor to a row and a column, both from 1 on |
| `J` | Clears from the cursor to the end (0), from the start to the cursor (1), or everything (2). 3 does the same as 2, and also forgets the lines for scrolling back |
| `K` | Clears the row: from the cursor on (0), up to it (1), or all of it (2) |
| `m` | Chooses the look: 0 for normal, 1 bold, 4 underlined, 7 exchanged, 22, 24 and 27 for the end of these. 30 to 37, 90 to 97 and `38;5;N` for the colour, 39 for the usual one. 40 to 47, 100 to 107, `48;5;N` and 49 for the colour behind. `38;2;R;G;B` and `48;2;R;G;B` choose the colour that comes closest |
| `E`, `F` | Moves the cursor to the start of a row further down or up |
| `@`, `P`, `X` | Inserts empty places, removes places, or clears places, from the cursor on in its row |
| `L`, `M` | Inserts empty rows at the cursor, or removes rows there. What is below moves, down to the end of the region |
| `S`, `T` | Moves the region up or down |
| `r` | Chooses [the region](#the-region) that moves, by its first and last row. Without numbers, that is all. The cursor goes to the start |
| `s`, `u` | Remembers the place and the look of the cursor, and returns to it |
| `n` | With 6, the terminal answers with the place of the cursor, as `ESC [ row ; column R`. With 5, it answers `ESC [ 0 n` |
| `c` | The terminal answers `ESC [ ? 1 ; 2 c` |
| `?7h`, `?7l` | Goes on in the next row after the last column, or stays there |
| `?25h`, `?25l` | Shows or hides the cursor |
| `?1049h`, `?1049l` | Changes to an empty second screen without scrolling back, and returns to the first, with the cursor and the look from before |

**Some codes have no `[`:** `ESC 7` and `ESC 8` are `s` and `u`. `ESC D` moves the cursor one row down, `ESC M` one row up, and `ESC E` to the start of the next row. At the edge of the region, the region moves. `ESC c` puts everything back to its normal state, clears the screen, and moves the cursor to its start.

**At the edges:** `E` and `F` stop where `A` and `B` do. `u` without `s` before does nothing. The two screens share the region, the place that `s` remembers, and the place of the cursor. `?1049l` on the first screen does nothing.

**The answers to `n` and `c` come as if somebody had typed them,** and only while the terminal reads as bytes. Each byte counts like a key. An answer that does not fit as a whole is left out, and if the mode shows what is typed, it is shown too. **Those that nobody has read are thrown away** when the terminal stops reading as bytes, or a program changes to keys. So neither a text nor a program that has ended can type anything into a shell.

### The region

Some programs keep a row at the edge, such as `vim` its last one, and move only the rest. The region is these rows, and usually the whole screen.

- It has at least two rows. A code `r` for fewer is ignored. A last row below the screen counts as the last one of the screen.
- Going to the next row, by the character 10 or because a row is full, moves the region up if the cursor is in its last row. In the last row of the screen below the region, nothing moves.
- `L` and `M` do nothing outside the region. `A` and `B` stop at its edge if the cursor is in it, and otherwise at the edge of the screen. `H`, `f` and `d` can leave it.
- A row that leaves the screen is kept for scrolling back only if the region is the whole screen, and not on the second screen.

Cleared places take the chosen colour behind. It ignores every other code as a whole, also one with more than 32 numbers. A code can be split over several requests. **The normal state:** the cursor is shown, the region is the whole screen, a full row goes on in the next one, the first screen is there with the normal look, `u` has nothing to return to, and no code is unfinished. The terminal returns to it when the program that has asked for keys ends, when the controller sets the mode, and with [`control`](#control).

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x7_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x7_0001` | `buffer` | The same. The buffer has 16 Pages. If 32 programs have one already, it has 1 |
| 16 | `0x7_0010` | [`control`](#control) | Names the controller |
| 17 | `0x7_0011` | [`listen`](#listen) | Says where a program hears of keys |
| 18 | `0x7_0012` | [`set_keys`](#set_keys) | Changes the way of reading |
| 19 | `0x7_0013` | [`next_key`](#next_key) | Returns a key |
| 20 | `0x7_0014` | [`next_stop`](#next_stop) | Says whether somebody wants to stop the running program |
| 21 | `0x7_0015` | [`size`](#size) | Returns columns and rows |
| 22 | `0x7_0016` | [`set_mode`](#set_mode) | Chooses lines or bytes, and more |
| 23 | `0x7_0017` | [`mode`](#mode) | Returns that |
| 24 | `0x7_0018` | [`set_front`](#set_front-and-front) | Says which group is in front |
| 25 | `0x7_0019` | [`front`](#set_front-and-front) | Returns that |
| 26 | `0x7_001a` | [`forget`](#forget) | Throws away what was typed |

None of these waits. Of the requests of [streams](streams.md), only `read` does. **The operations from 22 on are for every user of one of the two streams,** and fail with `NotAllowed` for all others. The protocol has no errors of its own. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0.

## control

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The program is the controller and a user of both streams. The one before is not the controller any more, and loses keys and streams. If it waits in `read`, it gets `NotFound`. Keys that it has not fetched count as typed. **The terminal starts afresh for the new one:** the [mode](#set_mode) is 15, its number and the group in front are 0, and the screen is in its [normal state](#what-can-be-printed). The Notification that the old one has sent with [`listen`](#listen) is deleted. Ctrl+C and Ctrl+\ that it has not fetched stay for the new one. The new program need not exist yet, or be a client.

Errors, in order: the program is 0 or above 2^48 − 1: `InvalidArgument` with 1. The caller is not `init`: `NotAllowed`. The terminal has no memory left: `LimitReached`.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 | Capability |
|---|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 | A Notification with the Write right |
| Answer | 0 | 0 | 0 | 0 | |

It follows [the rules for signals](protocol.md#hearing-of-something-later). The server signals a program that reads by keys when there is a new key, and also after `set_keys(1)` if keys are there already. It signals the controller when somebody wants to stop the running program.

Errors, in order: no capability has arrived, or it cannot be signalled: `InvalidArgument` with 5. The caller is not a user of stream 1: `NotAllowed`. The terminal has kept 27 from others already: `LimitReached`. For the controller, one more place is always left.

## set_keys

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 1 for keys, 0 for lines | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

If the controller asks for keys while another program has them, that one loses them, and the controller also gets those that were not fetched yet. 0 changes nothing about the keys if the caller does not have them.

If the controller calls this, the terminal first forgets that somebody wanted to stop a program. So an old Ctrl+C cannot reach the next command.

Errors, in order: word 1 is above 1: `InvalidArgument` with 1. The caller is not a user of stream 1: `NotAllowed`. Another program has the keys, and the caller is not the controller: `AlreadyExists`, also with 0.

## next_key

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The [key](keyboard.md#keys) that was pressed first, or 0 if there is no other | 0 | 0 | 0 |

Error: the caller has not asked for keys, or has lost them: `NotAllowed`.

## next_stop

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 1 after Ctrl+C, 2 after Ctrl+\, 0 if neither was pressed since the last request | 0 | 0 | 0 |

If both were pressed, the last one counts.

Error: the caller is not the controller: `NotAllowed`.

## size

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | Columns | Rows | 0 | 0 |

It never changes while the terminal runs.

Error: the caller is not a user of one of the streams: `NotAllowed`.

## set_mode

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The mode | A number that the terminal only keeps | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The mode is the sum of:

| Bit | Value | Means | Without it |
|---|---|---|---|
| 0 | 1 | Reading by lines | Reading as bytes |
| 1 | 2 | The terminal shows what is typed | It shows nothing |
| 2 | 4 | Ctrl+C signals the controller | Ctrl+C is the character 3 |
| 3 | 8 | Enter gives 10 | Enter gives 13. For lines, that does not finish the line, but Ctrl+J does |

At the start, the mode is 15 and the number is 0. **They belong to the terminal, and stay when a program ends,** as on other systems. When the controller calls this, the screen returns to its [normal state](#what-can-be-printed) too.

The number is for the library of Unix programs, which has more settings than the terminal.

Error: word 1 is above 15: `InvalidArgument` with 1. It counts before `NotAllowed`.

## mode

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The mode | The number | 0 | 0 |

## set_front and front

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request `set_front` | The number of a [group](copies.md#groups), or 0 for none | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |
| Request `front` | 0 | 0 | 0 | 0 |
| Answer | The number | 0 | 0 | 0 |

The terminal does not check whether there is such a group, and does nothing with it: other programs can still read. The shell uses the number after Ctrl+C, and the library of Unix programs before it reads.

Error of `set_front`: the number is above 2^48 − 1: `InvalidArgument` with 1. It counts before `NotAllowed`.

## forget

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

All that was typed and that nobody has read is gone, in all three ways of reading.

## Reading and writing

`read` and `write` are specified in [Streams](streams.md). For terminals:

- `write` takes everything, and what it shows is on the screen when the answer comes, if the terminal is visible.
- Several programs can wait in `read`. The first one gets the next line. Up to 8 programs can wait, and another one gets `LimitReached`.
- `init` is a user of no stream unless it is the controller.

## Settings

The server expects a [start page](start-page.md#settings-for-servers). It has no built-in number, and without it the server ends.

| Name | Means | Built in |
|---|---|---|
| `number` | 1 to 4, which terminal this is | |

It can serve 256 programs at once. The next one gets `LimitReached`.

## Example

The shell, program 20, controls terminal 1. It has started `cat`, program 31, without arguments.

| Step | What happens | Effect |
|---|---|---|
| 1 | Program 20 has called `set_keys(0)` and `admit(1, 31)` before | The terminal reads by lines |
| 2 | Program 31: `read(1, 65536)` | It waits |
| 3 | Somebody types `hallo`, Backspace, Backspace, Backspace, `llo`, Enter | The row shows `hallo` |
| 4 | | Program 31 gets 6 bytes: `hallo` and 10 |
| 5 | Program 31 prints them, and reads again | It waits |
| 6 | Ctrl+C | The terminal shows `^C`, and signals program 20 |
| 7 | Program 20: `next_stop()` | 1. It ends program 31 with `stop` |
