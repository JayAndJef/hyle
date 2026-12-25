# The screen

The screen server draws text on the screen. It keeps four grids of characters, one for each [terminal](terminal.md), and shows one of them. It is an ordinary program, offers the service `screen`, and speaks protocol 8, version 1.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** pictures, a mouse, several terminals side by side, more than one screen, and changing the resolution. There is no way for a program to read what is on the screen.

## What is on the screen

The screen shows characters of one size in rows and columns, both counted from 0 at the top left. The server has a font in three sizes: 8 × 16, 12 × 24 and 16 × 32 pixels. It takes the largest one with which at least 100 columns fit, and otherwise the smallest. What is left at the right and at the bottom stays black. All four grids have the same size.

**Example:** on 1,280 × 800 pixels, 12 × 24 gives 106 columns and 33 rows. On 1,920 × 1,080, 16 × 32 gives 120 columns and 33 rows.

**A cell** is one place in a grid. It has 8 bytes:

| Bytes | Hold |
|---|---|
| 0 to 3 | The character, as a number of Unicode |
| 4 | The colour of the character |
| 5 | The colour behind it |
| 6 | Bit 0 for bold, bit 1 for underlined, bit 2 for exchanging both colours. The others are 0 |
| 7 | 0 |

A character that the font does not have appears as an empty box. The characters 0 to 31 and 127 to 159 appear as spaces. Bold text has a brighter colour, if its colour is one of the first eight.

**The 256 colours** have the numbers that terminals use on other systems: 0 to 7 are black, red, green, yellow, blue, magenta, cyan and white, and 8 to 15 are brighter ones. 16 to 231 are a cube with 6 steps each of red, green and blue. 232 to 255 are greys. A new grid is full of spaces in colour 7 on 0.

## Who may use it

Whoever may connect to the name `screen`. `init` says which program draws which terminal, with [`give`](#give). Nobody else can draw.

**Alt+1 to Alt+4** choose which terminal is visible. The server handles these four keys itself, with or without Shift, but not together with Ctrl. All others go to the program of the visible terminal. Terminal 1 is visible at first.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x8_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x8_0001` | `buffer` | The same. The buffer has 16 Pages |
| 16 | `0x8_0010` | [`give`](#give) | Says which program draws a terminal |
| 17 | `0x8_0011` | [`size`](#size) | Returns columns and rows |
| 18 | `0x8_0012` | [`draw`](#draw) | Changes cells |
| 19 | `0x8_0013` | [`cursor`](#cursor) | Places the cursor |
| 20 | `0x8_0014` | [`listen`](#listen) | Says where the program hears of keys |
| 21 | `0x8_0015` | [`next_key`](#next_key) | Returns a key |

No operation waits, and the protocol has no errors of its own. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. `buffer` and all operations from 17 on fail with `NotAllowed` if `init` has not given the caller a terminal. That counts after all wrong arguments.

## give

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The terminal, from 1 to 4 | The program | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The grid is cleared, and the program that has drawn it before has it no more. Keys that nobody has asked for are lost. The program need not exist yet, or be a client. From then on, the server keeps keys for it, also before it calls `listen`.

If the program ends, its text stays until the next `give`.

Errors, in order: the terminal is not from 1 to 4: `InvalidArgument` with 1. The program is 0 or above 2^48 − 1: 2. The caller is not `init`: `NotAllowed`. The program has another terminal already: `AlreadyExists`.

## size

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | Columns | Rows | 0 | 0 |

It never changes while the server runs. It has no other errors.

## draw

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The row | The column | How many cells | 0 |
| Answer | 0 | 0 | 0 | 0 |

The cells are at the start of the buffer. The first one goes to this row and column, the others follow to the right and then in the next rows. If the terminal is visible, they are on the screen when the answer comes. The server draws only those that have changed.

Errors, in order:

1. The caller has no buffer: `NotAllowed`.
2. The row or the column is outside the grid: `InvalidArgument` with 1 or 2.
3. There are no cells, more than 8,192, or more than fit behind the first one: `InvalidArgument` with 3.
4. A cell has a number that is no character, or a bit that must be 0: `InvalidArgument` with 3. Nothing has changed then.

## cursor

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The row | The column | 1 to show it, 0 to hide it | 0 |
| Answer | 0 | 0 | 0 | 0 |

The cursor is a cell with both colours exchanged. If they were exchanged already, it shows them the usual way round. It is hidden at first.

Errors, in order: word 3 is above 1: `InvalidArgument` with 3. The row or the column is outside the grid: 1 or 2.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 | Capability |
|---|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 | A Notification with the Write right |
| Answer | 0 | 0 | 0 | 0 | |

It follows [the rules for signals](protocol.md#hearing-of-something-later). The server signals when there is a new key for this terminal.

Error: no capability has arrived, or it cannot be signalled: `InvalidArgument` with 5.

## next_key

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The [key](keyboard.md#keys) that was pressed first, or 0 if there is no other | 0 | 0 | 0 |

The server keeps 64 keys for each terminal. Further ones are lost. It has no other errors.

## Settings

The server expects a [start page](start-page.md#settings-for-servers). The first setting has no built-in value, and without it the server ends.

| Name | Means | Built in |
|---|---|---|
| `screen` | The four words of [`screen`](process-server.md#screen) at the root program, as decimal numbers with a comma between two | |
| `font` | 16, 24 or 32, the height of the characters | Chosen as above |
| `colours` | `dark`, or `light`: colours 0 and 7 change places, and so do 8 and 15. So normal text is black on white | `dark` |

`init` also [permits](process-server.md#give_memory) it to use the memory of the screen. It can draw on screens with 16 to 32 bits for a pixel, in whole bytes, whose memory has at most 60 MiB. With any other, it writes the reason to the log and ends.

## Example

Program 14 has terminal 2, on a screen with 106 columns. Terminal 1 is visible.

| Step | Program | Request | Effect |
|---|---|---|---|
| 1 | 14 | `draw(0, 104, 3)` with the cells `a`, `b`, `c` | `a` and `b` are at the end of row 0, and `c` at the start of row 1. The screen stays as it is |
| 2 | | Somebody presses Alt+2 | Terminal 2 is on the screen, with the three characters |
| 3 | | Somebody presses `x` | Program 14 gets a signal |
| 4 | 14 | `next_key()` | `0x78` |
| 5 | 15 | `draw(0, 0, 1)` | `NotAllowed` |
