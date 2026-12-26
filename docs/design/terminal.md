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

`cargo xtask gate system` then uses all of it together. It presses keys in QEMU, takes pictures of the screen, and turns them back into text with the shapes of the font. locOS does not know that it is a test.
