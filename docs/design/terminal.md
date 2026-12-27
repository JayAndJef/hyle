# Design: from a key to the screen

This page says how the programs behind a terminal work together, and why there are so many. The pages in the [specification](../spec/terminal.md) say what each one promises, and the reference of each crate says how it is built.

**Not done:** nobody has tried this on a real computer yet. Whether drawing is fast enough there is unknown, because QEMU ignores how a Page is cached.

## Who asks whom

```text
 keyboard ◄── screen ◄── terminal/1 … terminal/4 ◄── shell ──► files ──► clock
                                 ▲                     │ starts      ▲
                                 └──────────── tools ◄─┘             │
                                                 └───────────────────┘
```

For a line with `|`, the shell and its tools are clients of [`pipes`](pipes.md#how-the-shell-uses-it) too.

An arrow points from a client to its server. Requests go only that way, and a client has a lower [priority](../spec/init.md#what-it-starts) than its server. So no two programs can ever wait for each other.

**News goes the other way as a signal.** A server never sends text or keys to a client by itself. It signals, and the client asks. So a client that hangs or has crashed holds up nobody.

## The way of one key

Somebody types `l` while the shell of terminal 1 waits for a command.

| Step | Who | What happens |
|---|---|---|
| 1 | Kernel | Interrupt 1 comes. It signals `keyboard` |
| 2 | `keyboard` | Reads the byte from its port, makes the key `l` of it, and signals `screen` |
| 3 | `screen` | Asks for the key with `next_key`. It is not Alt with a number, so it belongs to the visible terminal. `screen` signals `terminal/1` |
| 4 | `terminal/1` | Asks for the key. The shell reads by keys, so the terminal shows nothing and signals the shell |
| 5 | `shell` | Asks for the key, puts `l` into its line, and prints it with `write` |
| 6 | `terminal/1` | Changes one cell of its grid, and sends it to `screen` with `draw` |
| 7 | `screen` | Draws 288 pixels |

These are seven steps, but only one small message each. Nobody can type so fast that it matters. For printed text it does, and there only steps 6 and 7 happen, for many characters at once.

**When a tool reads,** the terminal handles the key itself: it shows it, lets the person correct the line, and answers the waiting `read` after Enter. So `cat` needs no code for Backspace.

**When a Unix program such as `vim` reads,** the key becomes bytes at step 4, and a `read` gets them at once. If nobody waits in `read`, the terminal signals those who have [asked whether they can read](../spec/streams.md#requests-that-do-not-wait).

## One queue for three ways of reading

The terminal keeps what was typed as keys, and next to each key which bytes it stands for. [All three ways of reading](../spec/terminal.md#three-ways-of-reading) use this one queue. So a program can change the way at any time, and nothing gets lost.

A number says how many keys at the start of the queue are finished. `read` returns only those. By lines, they are the finished lines. As bytes, all keys are finished. While a program reads by keys, none are.

| Change | What happens to the queue |
|---|---|
| Lines to bytes | All keys are finished. A Ctrl+D stands for the byte 4 now |
| Bytes to lines | All keys stay finished, and a line ends behind the last one. The answers of the terminal go |
| Either to keys | None are finished. The answers of the terminal go |
| Keys to either | The queue is emptied, and each key is typed again |

**Example:** the terminal reads as bytes. Somebody presses `a` and Up, and nobody reads.

| Step | The queue | `read` would return |
|---|---|---|
| Both keys are pressed | `a`, Up | `a` and `ESC [ A` |
| The shell calls `set_keys(1)` | `a`, Up | Nothing, so it waits |
| The shell calls `next_key` | Up | Nothing |
| The shell calls `set_keys(0)` | Up | `ESC [ A` |

**An answer of the terminal is in the queue too,** such as the place of the cursor. Nobody has pressed it, so it is marked, and only a program that reads as bytes ever gets it. Each of its bytes takes the place of one key. The terminal answers in the middle of a `write`, before it looks at the next byte, because that one can move the cursor.

## How wide a character is

A Unix program works out by itself where the cursor is, with the function `wcwidth` of its library `musl`. If the terminal counted in another way, the text of `vim` would be in the wrong places. So the terminal has the widths of `musl` 1.2.6 as two lists, in `crates/protocol/src/terminal/widths.rs`, where `edit` and the shell use them too. They were made from the answers of that function for all characters. A new `musl` needs new lists.

**A wide character takes two cells:** the first one has the character, and the second one a space. Nothing else marks them. Before the terminal changes a cell, it looks whether the one to the left has a wide character. If so, that one becomes a space.

`screen` knows nothing of this. Its font has no wide characters, so it draws a box, and then the empty cell.

## How much one request can cost

A program can print 65,536 bytes with one `write`, and some codes have only 2 or 3 bytes and change the whole screen. Two things keep that small:

- **Moving rows moves no cells.** The terminal keeps a list of which row is where, and changes only this list. A row that is kept for scrolling back is copied once.
- **An empty row is not emptied again.** So whoever wants to make work must first print into each row.

Measured on the host in a release build, with 120 × 33 cells: the slowest of 18 texts takes 0.04 s for a whole request. It has `ESC [ 99 S` again and again. Nobody has measured it in Hyle.

## Who can have what

A terminal serves 256 programs, but a program has only 255 slots, and its memory has a limit.

| What | How many | Without one |
|---|---|---|
| Buffers with 16 Pages | 32 | The next ones have 1 Page. So all buffers together have at most 736 Pages |
| Slots for `listen` of [streams](../spec/streams.md#listen) | 192 | `LimitReached` |
| Slots for [the terminal's own `listen`](../spec/terminal.md#listen) | 28, and the last one only for the controller | `LimitReached` |

Both kinds of `listen` have slots of their own. A Unix program that waits for several things needs the first kind. The second one is for shells and for programs that read by keys. The last slot is kept for the controller, because a shell that hears of no key is of no use.

If the memory of the server is nearly used up, whatever needs a place in a list fails with `LimitReached`. The server goes on, and so does everybody who has a place.

## Who obeys which setting

[The settings of the user](../spec/settings.md#settings-of-the-user) are in one file, but no server reads files. `init` reads it with the crate `settings`, and puts a word onto the [start page](../spec/start-page.md#settings-for-servers) of the program that needs it.

| In the file | Goes to | As |
|---|---|---|
| `keyboard = de` | `keyboard` | `layout=de` |
| `font = 12x24` | `screen` | `font=24`. For `auto`, there is no word, and `screen` chooses |
| `colours = light` | `screen` | `colours=light` |
| `prompt = "> "` | Each `shell` | `prompt=> `, without the quotes |

**So `files` must run before the keyboard and the screen.** `init` reads the file once, right after `files` has answered for the first time, and starts everything else after that. If `files` never answers, what is built in counts, and there are terminals all the same.

**A terminal knows nothing about `colours`.** It asks `screen` for colour 7 on colour 0, whatever that looks like. `screen` exchanges the colours at the last moment, when it turns their numbers into pixels. So nothing else has to know which way round they are.

**Each server checks its words again,** although `init` has done so already. A wrong word costs a line in the log, and the server goes on with what is built in.

## Why so many programs

| Program | Has alone | If it crashes |
|---|---|---|
| `keyboard` | The ports of the keyboard | `init` starts it again, and everything that depends on it |
| `screen` | The pixels, and which terminal is visible | All terminals and shells start again |
| `terminal`, four times | The text of one terminal | Its shell starts again. The other three notice nothing |
| `shell`, four times | One line, and the programs that it has started | A new one takes its place, and the text stays |

Only `keyboard` and `screen` touch a device. The largest part, the terminal with its escape codes, takes text from every program, and it can do no harm beyond its own text.

## Ctrl+C

The terminal knows the key, but not what runs. The shell knows what runs, but does not read the keys meanwhile. So each does its part:

1. The terminal shows `^C`, forgets the unfinished line, and signals the shell. This is `next_stop`, and not a key.
2. The shell waits for this signal and for the end of the program with one Notification. It ends the program with `stop`. In a pipeline, it stops all programs that still run, the last one first. Otherwise a program could read the end of its pipe and still print something.
3. The shell asks for keys again. With that, the terminal forgets a Ctrl+C that came too late, so it cannot hit the next command.

**A Unix program can switch this off** with `set_mode`. Ctrl+C is then the byte 3, as `vim` wants it. The mode belongs to the terminal, and stays when the program ends. So the controller has to call `set_mode` afterwards, which also brings the screen back to its normal state. [The page of the shell](../spec/shell.md) says that it does so after each line.

A program with a higher priority than the shell could hold this up. The tools have priority 20 and the shell 40, so `spin` cannot.

## What a tool may do

The shell passes on only what it has, and before the tool runs:

| What | How |
|---|---|
| Its streams | [`admit`](../spec/streams.md#admitting-a-program) at the terminal, at `files` or at `pipes` |
| Files | [`admit_to`](../spec/files.md#admit_to) with a top folder, a current folder and rights |
| Services | [`allow`](../spec/process-server.md#allow) for each name |

**What does not lie in `/bin` is [untrusted](../spec/untrusted-programs.md).** The shell takes the last part of the path, looks it up in `/bin` too, and compares the numbers of the two files. If they are the same, it uses only the path in `/bin` from then on, because nobody but `init` can change that file. Otherwise, or if one of the requests fails, it asks for the mark with [`mark_untrusted`](../spec/process-server.md#mark_untrusted), before it passes on anything. If that fails too, it stops the program, which has never run.

| Command, in `/home` | Looked up | Number | The program |
|---|---|---|---|
| `ls` | `/bin/ls` | 12 | Is trusted. There is nothing to compare |
| `../bin/ls` | `../bin/ls` and `/bin/ls` | 12 and 12 | Is trusted |
| `./ls`, a copy | `./ls` and `/bin/ls` | 71 and 12 | Is untrusted |
| `./game` | `./game` and `/bin/game` | 72, and there is no such file | Is untrusted |

**A server never asks who has started a program.** Without `admit_to`, a tool sees no files at all, and it can let others in only to what it sees itself. So a tool that is locked into a folder cannot get out by starting another program.

## How it is tested

Each server is a `struct` that makes no system call. So its tests run on any system, with the [stand-ins](runtime.md) for the root program and for devices. For `files`, `terminal` and the root program, one agent wrote the code and another one the tests, both only from the page.

`cargo xtask gate system` then uses all of it together. It presses keys in QEMU, takes pictures of the screen, and turns them back into text with the shapes of the font. Hyle does not know that it is a test.
