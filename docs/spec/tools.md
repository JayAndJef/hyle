# The tools

The tools are the programs in `/bin`. Each one is a small program with a [start page](start-page.md), and is started by [the shell](shell.md).

**The rule for all of them:** they have the names and the most common options of the programs on Linux, and each option means the same there. An option that a tool does not have is an error, and it then does nothing. The texts of messages can differ.

**Not done:** long options such as `--all`, and most of the short ones.

| Tool | Does |
|---|---|
| `ls [-a] [-l] [paths]` | Lists folders, sorted by name. `-a` shows names that start with `.`, together with `.` and `..`. `-l` shows kind, size and time, one entry in each row. Into a terminal, it uses columns and colours |
| `edit [file]` | [Changes a text](#edit) |
| `cat [files]` | Prints files one after the other. `-` or no argument means `stdin` |
| `cp [-r] from… to` | Copies files. With `-r` also folders |
| `mv from… to` | Gives files and folders another place |
| `rm [-r] [-f] paths` | Removes files. With `-r` also folders with all that is in them. With `-f`, it says nothing about files that do not exist |
| `mkdir [-p] paths` | Makes folders. With `-p` also those on the way, and existing ones are no error |
| `grep [-F] [-i] [-n] [-v] [-c] [-r] text [paths]` | [Prints the lines with a text](#grep) |
| `wc [-l] [-w] [-c] [files]` | [Counts lines, words and bytes](#wc-head-and-tail) |
| `head [-n number] [files]`, `tail [-n number] [files]` | [Prints the first or last lines](#wc-head-and-tail) |
| `sort [-r] [-n] [-u] [files]` | [Sorts lines](#sort) |
| `find [paths] [-name pattern] [-type f\|d]` | [Lists everything in folders](#find) |
| `df` | Says how much room there is for files, in KiB |
| `clear` | Clears the terminal |
| `echo [-n] [words]` | Prints its arguments, as the built-in one does |
| `ps` | [Lists all programs](#ps) |
| `free` | Says how much RAM there is, in KiB |
| `date` | Prints date and time, in [the time zone of the user](clock.md#zone). `ls -l` uses it too |
| `sleep seconds` | Waits. Parts of a second are allowed, such as `0.5` |
| `log [-n number]` | [Prints what the servers have reported](#log) |
| `net` | [Shows the network](#the-network) |
| `ping [-c number] computer` | [Asks another computer for answers](#the-network) |
| `host name` | [Shows the addresses for a name](#the-network) |
| `fetch [-o file] address` | [Gets a page or a file](#fetch) over HTTP |
| `reboot` | Restarts the computer |
| `shutdown` | [Switches the computer off](#shutdown) |
| `crash` | Reads memory that it does not have, to show what happens then |
| `spin` | Computes for ever, to be ended with Ctrl+C |

**Some mistakes would destroy files,** so the tools refuse them as on Linux, with the result 1:

| Refused | Because |
|---|---|
| `cp a a`, `mv a a`, also with two different paths to the same file | It would empty the file, or change nothing |
| `cat a >> a` | It would never end |
| `cp -r d d/e`, `mv d d/e` | A folder cannot lie in itself |
| `rm -r` with a path that ends in `.` or `..`, or that is only `/` | It would remove the folder in which somebody works |

They compare the [numbers](files.md#look_up) of the files for that.

**On [a stick](files.md#usb), some things differ:** `mv a A` changes the case of the name, and is not refused. `mv` between `/usb` and another place fails, and says that `cp` can copy it. `cp -r` refuses the second one of two names that are the same there, such as `a` and `A`, instead of replacing the first one.

**[Links](files.md#links):**

- `rm` removes a link itself, and never goes through one, also not inside a folder. A path to a link to a folder with `/` at its end is refused, also with `-f`.
- `cp` follows a link that is named in the command. With `-r`, it copies links inside a folder as links. A link that is named counts as what is behind it, also with `-r`, unlike on Linux.
- **`cp -r` never goes through a link that it finds inside the target.** If a folder or file would have to go there, `cp` leaves the link, prints a message and goes on. Linux writes a file to where the link leads. `cp` also writes nothing through a link that it has made itself.
- `cp a gone` makes the target of the link `gone`, if that does not exist.
- `mv` renames a link itself. To [another place](files.md#rename), it makes a new link with the same target. What the new link replaces is removed only when the link exists.
- `mkdir -p gone` fails if `gone` is a link that leads to nothing.
- `ls` shows links too, and `ls -l` with their target. A link to a folder that is named in the command counts as the folder, but with `-l` only if the path ends with `/`.
- `find` and `grep -r` do not follow links inside a folder.
- `edit` and `fetch -o` replace the file to which a link leads, and the link stays. If `NAME.new` is a link, neither writes through it: `fetch` refuses it, and `edit` replaces it after a question.
- **Somebody can exchange a folder for a link while `rm -r` or `cp -r` works in it.** Nothing behind this link changes. The rest of this folder fails, or with `rm -f` counts as gone.
- All comparisons above use [numbers](files.md#look_up) and the real folders from the file server. **A path must never be shortened as text,** because `a/..` need not be the folder of `a`.

**If `to` is a folder,** `cp` and `mv` put everything into it, under the old names. With several sources, it must be one.

## ps

One row for each program, with these columns:

| Column | Shows |
|---|---|
| `NUMBER`, `CREATOR` | Its number and that of its creator |
| `STATE` | `new`, `running`, `ending` or `ended`. A `!` follows if the program is [untrusted](untrusted-programs.md) |
| `KIB` | Its memory |
| `SHARE` | Its [share of the processor's time](process-server.md#processor-time) in percent, such as `12.5`. A program without one of its own shows whose share it uses, such as `of 14` |
| `SECONDS` | How long the programs with this share have run together, such as `3.041`. Empty for a program without one of its own. `SHARE` and `SECONDS` are both empty for a program that has ended |
| `NAME` | Its name |

## log

Prints [the old lines of the log server](log-server.md#read), the oldest first, up to the end that the first answer names. If lines are dropped meanwhile, it ends the line that it has begun, prints `log: some lines are missing` to `stderr`, and goes on.

`-n number` prints only that many lines from the end, as for `tail`. Each line starts with the number of the program that has written it. `ps` shows which one that is, if it still runs.

**Example:** `log | grep disk` shows what the servers said about the disk, and `log -n 5` the last five lines.

## shutdown

Asks [`power`](power.md) to switch the computer off. Unlike on Linux, it takes no time and no options, and acts at once.

If the computer does not switch off, it prints `shutdown: this computer does not switch off by itself. Hold the power button.`, and the result is 1. That can take 8 seconds. If it cannot reach `power`, or gets any other answer, it prints `shutdown: the power server: ` with the reason and `. Hold the power button.`, and the result is 1 too.

**What a finished tool has written to the disk survives.** Text in `edit` that is not saved is lost, and a tool that still runs in another terminal is cut off. Without a disk that Hyle can use, all files are in RAM, and are lost too.

## The network

These three and `fetch` may use the service [`network`](network.md#who-may-do-what). If something fails, they print the reason to `stderr`, and the result is 1. If `net` does not run, such as without a card that Hyle knows, all four print `there is no network here, and log says why`.

| Tool | Prints |
|---|---|
| `net` | One line each: `state`, `address`, `router`, `names`, `card`, `received` and `sent`, with a space before the value. The state is `ready`, `no card`, `no cable` or `no address`. `no card` means that the driver has not offered it yet, or that it is gone. Without an address, the lines that need one are missing, and without a card those that need that. If there is a network, the result is 0, otherwise 1 |
| `ping` | For each answer `56 bytes from 10.0.2.2: 0.231 ms`, and for a missing one `no answer from 10.0.2.2`. It asks 4 times, or as often as `-c` says, from 1 to 1,000. It begins once each second, and waits for 1 second at most. If at least one answer has come, the result is 0, unless something else has failed |
| `host` | One address in each line |

A computer is an address such as `10.0.2.2`, or a name.

## fetch

`fetch http://example.org/a.txt` prints what is there to `stdout`. With `-o file`, it writes it to this file. `http://` can be left out, and a port can follow the name, as in `10.0.2.2:8080/a`.

- **HTTPS does not work yet.** An address with `https://` leads to `fetch: https is not possible yet`, and the result 1. If a server sends `fetch` on to such an address, the same happens.
- **It waits without a limit** for a server that stays silent. Ctrl+C ends it.
- It asks with HTTP/1.1 and `Connection: close`, and understands answers with a length, in pieces (`chunked`), or up to the end of the connection. It follows up to 5 answers that name another address.
- If the status is not 200, it prints it to `stderr`, such as `fetch: 404 Not Found`, and the result is 1. The page is not printed. Numbers from 100 to 199 say that the real answer comes later, so `fetch` waits for that one, apart from 101.
- The lines before the page can have 64 KiB together. If there are more, `fetch` fails.
- **If the connection breaks off before the end,** the result is 1. With `-o`, the text goes into a new file with `.new` at the end of its name first, as [with `edit`](#edit), so an old file stays as it is then, and `fetch` removes the new one. If there is such a file already, such as after Ctrl+C, `fetch` changes nothing and fails.
- **It prints what comes, without a check.** Bytes from outside can also contain [codes for the terminal](terminal.md#what-can-be-printed). They can change colours and the cursor, but type nothing. In its own messages, `fetch` replaces them with `?`.

## edit

A full-screen editor for text in UTF-8, up to 16 MiB. The last row shows the name of the file, whether it has changed, and the keys.

| Key | Does |
|---|---|
| Arrows, Home, End, Page Up, Page Down | Moves |
| Ctrl+Home, Ctrl+End | Goes to the start or the end of the text |
| Ctrl+S | Saves. Asks for a name if there is none |
| Ctrl+N | Saves under another name, which is the name of the file from then on |
| Ctrl+Q | Ends. If something has changed, it asks: save, throw away, or go on |
| Ctrl+F | Searches, from the cursor on and then from the start. Enter goes to the next place, and Escape ends it |
| Ctrl+Z, Ctrl+Y | Takes back the last change, or makes it again |
| Ctrl+K, Ctrl+U | Cuts a line, and puts in what was cut |

**Saving never leaves half a file.** The text goes into a new file beside the old one, with `.new` at the end of its name, and then takes its place with [`rename`](files.md#rename). If there is something with this name already, such as after a power cut, `edit` asks whether to replace it. If saving fails, the text stays in the editor. That is so too if the name of the file has more than 248 bytes, because there is no room for `.new`. Ctrl+N then saves it elsewhere.

**`edit` asks before it replaces a file that it does not know:** one that has appeared since, or that somebody else has changed since it was opened or saved here. It compares the number, the size and the time of the file. A change in the moment between this look and the end of saving is not noticed.

**Text that is not saved is lost if a server crashes that the terminal or the shell needs,** because [`init`](init.md) then ends the shell with all its programs. The same happens in a power cut.

A file that does not exist is an empty text, and is made when it is saved.

A file that is not UTF-8, or is larger, is not opened, and nothing happens to it. Tabs are shown as spaces up to the next multiple of 8. A character that a terminal [does not show](terminal.md#what-can-be-printed) appears as its number, such as `<301>`. A line that is wider than the screen moves sideways. `edit` needs a terminal for `stdin` and `stdout`, and otherwise ends with 1.

## grep

Prints each line that has the text in it. An empty text is in every line.

| Option | Means |
|---|---|
| `-F` | The text counts as it is |
| `-i` | Upper and lower case of the letters A to Z do not matter |
| `-n` | Shows the number of each line: `3:text` |
| `-v` | Prints the lines without the text |
| `-c` | Prints only how many lines there are |
| `-r` | Searches folders with all that is in them, in the order of [`list`](files.md#list). Without a path, the current folder |

**It knows no patterns.** On Linux, characters such as `.` and `*` have a meaning in the text. Here, a text with one of `\ [ ] * . ^ $` is refused with the result 2 unless `-F` is given.

**With several files, or if `-r` finds a folder among the paths,** each row starts with the file: `a.txt:text`, `a.txt:3:text`, or `a.txt:2` for `-c`. The file has the path as it was given, and what `-r` has found below it. For `-r` without a path, it has only the part below the current folder.

A folder without `-r` is an error. The result is 0 if a line was printed, 1 if there was none, and 2 after any error, also if lines were printed.

## wc, head and tail

**`wc`** prints the numbers always in the order lines, words, bytes, and then the name of the file. Without options, it prints all three. It counts the characters 10, so a last line without one does not count. Words are separated by spaces and the characters 9 to 13. For several files, a last row has the sums and the name `total`. The widths of the columns can differ from Linux.

**`head` and `tail`** print 10 lines, or as many as `-n` says. The number has only digits: `-n -1`, `-n +3` and `-n 1K` have a meaning of their own on Linux, and are refused. For several files, a row `==> name <==` comes before each, with an empty line before all but the first.

## sort

Sorts the lines of all files together, by their bytes. If the last line has no character 10 at its end, it gets one.

| Option | Means |
|---|---|
| `-n` | Sorts by the number at the start of the line, after spaces and tabs. It can have a `-` before it and a part after a point. A line without a number counts as 0, also one with `+5`. Lines with the same number are sorted by their bytes |
| `-r` | Turns the order round |
| `-u` | Prints only the first of several equal lines. With `-n`, lines with the same number are equal |

## find

Lists each path, and for a folder everything below it, a folder before what is in it. Without a path, it begins with `.`, and prints `.`, `./a` and so on.

| Option | Only shows |
|---|---|
| `-name pattern` | What has a name like this. `*` stands for any characters and `?` for one. `[` and `\` have a meaning on Linux, and are refused |
| `-type f`, `-type d` | Files, or folders |

**The paths come first, and then the options,** each as a word of its own. Everything else is refused. If both options are given, both must fit.

## Options and results

Options stand before or between the arguments. Several can share one `-`, as in `ls -la`. After `--`, everything is an argument. `find` has [rules of its own](#find).

| Result | Means |
|---|---|
| 0 | Everything has worked |
| 1 | Something has failed, and the tool has said what on `stderr`. If it was about one of several arguments, it has gone on with the others. If an option is wrong or an argument is missing, it has done nothing |
| 2 | The same, but only from `ls`, `grep` and `sort`. For `grep`, 1 means that no line was found |
| 141 | It has printed into [a pipe without a reader](pipes.md#when-nobody-reads), and says nothing |

`rm -f` without a path does nothing, and that is no mistake.

A message starts with the name of the tool: `cat: none: not found`.

## Example

| Line | Result |
|---|---|
| `mkdir -p a/b && cp /bin/ls a/b` | `a/b/ls` is a copy |
| `mv a/b/ls a/list; rm -r a/b; ls a` | `list` |
| `rm a` | 1, because `a` is a folder |
| `ls -x` | 2, because there is no such option here |
