# The shell

The shell reads commands from a [terminal](terminal.md) and starts programs. Hyle has one for each terminal. It offers no service.

**The rule for its language:** it is a strict part of bash. Every line that the shell accepts does the same in bash, with [four exceptions](#where-it-differs-from-bash). Everything else that has a meaning in bash is refused with a message, before any part of the line runs. So nobody has to learn a second language, and a real bash can replace this shell later.

**Not done:** variables, scripts, programs in the background, and everything else that is [refused](#what-is-refused).

## A line

A line is a list of pipelines with `;`, `&&` or `||` between them, and is carried out from left to right. `a; b` runs both. `a && b` runs `b` only if the last result is 0, and `a || b` only if it is not. If one is left out, the result stays, so in `a && b || c`, `c` runs if `a` or `b` has failed. A `;` at the end is allowed. An empty line does nothing.

**A pipeline** is a row of up to 7 commands with `|` between them. Each one reads what the one before it prints. All of them run at the same time. The shell goes on when all have ended, and the result is that of the last one.

If one of them cannot be started, the others run all the same: `nosuch | wc -l` prints 0, and its result is 0. As soon as one has ended, or could not be started, the shell calls [`take_back`](streams.md#take_back) for it at `pipes`, while the others still run. So `sleep 1 | cat` ends after a second.

A command is a row of words, with redirections anywhere between them. The first word names the command, and the others are its arguments.

| Written | Means |
|---|---|
| Space, Tab | The end of a word |
| `'text'` | The text as it is |
| `"text"` | The text as it is, apart from `\"`, `\\`, `` \` ``, `\$` and `$?` |
| `\x` | The character `x` as it is |
| `*` | Any row of characters, also none, in the path of a file |
| `~` as a whole word, or `~/` at its start | `/home` |
| `$?` | The [result](#results) of the last command |
| `#` at the start of a word | The rest of the line is a comment |

**In this order,** right before each command runs: the shell replaces `~`, `$?` and `*` in all its words, then it carries out the redirections, and then it starts the command. So `echo * > new` does not see `new`.

`*` never stands for `/`, and does not find a name that starts with `.` unless the pattern has this point too. The names that fit become words of their own, in the order of their bytes, as in bash with `LC_ALL=C`. If none fits, the word stays as it is. A pattern with a `/` at its end finds only folders, and they keep the `/`. [Links](files.md#links) are found like files, also if they lead to nothing, and those to a folder count as folders too. The same goes for Tab.

**Redirections:**

| Written | Does |
|---|---|
| `> file` | `stdout` goes into the file, which is made or emptied first |
| `>> file` | The same, but the text is added at the end |
| `< file` | `stdin` comes from the file |
| `2> file`, `2>> file` | The same as `>` and `>>`, for `stderr` |

The `2` must stand directly before the `>`, and be a word of its own without quotes: `echo 2> a` empties `a`. `echo x2> a`, `echo "2"> a` and `echo \2> a` print into it. Every other word that has only digits is refused there, also `02`, because it is the number of a stream in bash. In a pipeline, a redirection counts more than the pipe.

**What the shell itself says about a command goes to the `stderr` of this command,** as far as its redirections have been carried out: `nosuch 2> e`, `cd none 2> e` and `cat 2> e < none` all put the message into `e`.

They are carried out from left to right before the command runs, so with `> a > b`, both files are emptied and only `b` gets the text. If one fails, the command does not run and its result is 1.

## Where it differs from bash

| Case | Bash | This shell |
|---|---|---|
| `cat < folder` | Opens the folder, and `cat` fails | The redirection fails, and `cat` does not run |
| Somebody renames the current folder, or removes it | Stays in the folder, whatever its name is | [Keeps the path](files.md#what-a-program-sees). Commands fail with "not found", or work in a new folder with the old name |
| `cd //` | `pwd` prints `//` | `pwd` prints `/` |
| `cd link`, where `link` is a [link](files.md#links) to a folder | `pwd` prints the path with `link`, and `cd ..` leads back to the folder that holds it | `pwd` prints the path of the real folder, and `cd ..` leads to the folder above that one. In bash, `cd -P` does this |

**The second one matters:** after `mv ~/a ~/b; mv ~/c ~/a`, a shell in `~/a` sees the files that were in `c`. So `rm *` would remove those.

## What is refused

A line with any of these is refused as a whole, unless the character is in quotes, behind a `\`, or in a comment:

| What | Examples |
|---|---|
| Programs in the background, groups | `&`, `\|&`, `(`, `)`, `{`, `}` |
| Everything with `$` other than `$?` and `` ` ``, also within `"` | `$NAME`, `$(ls)` |
| `!`, also within `"` | `!!` |
| `?`, `[` and `]` | `a?` |
| Other redirections | `1>`, `3>`, `12>`, `02>`, `0<`, `2<`, `2>&1`, `>&`, `&>`, `<<`, `<>`, `>\|` |
| More than 7 commands in a pipeline | |
| A built-in command in a pipeline, apart from `echo` | `cd a \| cat`. In bash, it would run in a copy of the shell and change nothing here |
| `*` in the name of a redirection | `> a*` |
| A redirection without a command | `> a` |
| `~` at the start of a word with something else behind it, and `~` directly after `=` or `:` | `~root`, `~"/x"`, `a=~` |
| `^` at the start of a command, and `%` there also in quotes | `^a^b`, `%1`, `'%1'` |
| Control characters other than Tab, also in quotes | The character 1 |
| `NAME=value` and `NAME+=value` before a command | `A=1` |
| A first word that bash keeps for its language | [The list](#words-that-belong-to-bash) |
| The name of a command that is built into bash and that this shell does not have | [The list](#words-that-belong-to-bash) |
| A line that is not finished | An open quote, or `\`, `&&`, `\|\|` or `\|` at the end |
| Nothing where a command must be | `a ;; b`, `&& a`, `;` |

The result of a refused line is 2. A line can have 4,096 bytes. A command with all its words must fit into a [start page](start-page.md) of 64 Pages. If the names for a `*` make it longer, only this command fails, with the result 126.

### Words that belong to bash

As the first word of a command and without quotes, these are refused:

- **Of its language:** `if then else elif fi case esac for select while until do done in function time { } ! [[ ]] coproc`
- **Built in:** `. : [ alias bg bind break builtin caller command compgen complete compopt continue declare dirs disown enable eval exec export false fc fg getopts hash history jobs kill let local logout mapfile popd printf pushd read readarray readonly return set shift shopt source suspend test times trap true type typeset ulimit umask unalias unset wait`

Those that are built in are refused with quotes too. If `*` puts one of them, or a name with `%` at its start, in the first place, that shows only when the command runs. Then its result is 2, and the rest of the line does not run. In a pipeline, none of its commands runs then.

## Commands

**Built in:**

| Command | Does |
|---|---|
| `cd [folder]` | Changes the current folder. Without an argument to `/home`, and `cd -` to the one before, which it also prints. With more than one argument, the result is 2 |
| `pwd` | Prints the current folder. It ignores arguments that are no options |
| `echo [-n] [words]` | Prints its arguments, with one space between two. With `-n` without a new line at the end |
| `exit [number]` | Ends the shell with the lowest 8 bits of this number, or with the last result. [`init`](init.md) starts a new one. With an argument that is no number, the result is 2 and the line goes on. With more than one, the result is 2 as well, but the rest of the line does not run |
| `help` | Lists the commands. This is the only one that prints something else than bash |
| `allow permissions command` | [Runs a command](#programs-that-may-use-the-network) with permissions for the network. bash has no such word |

**`echo`** takes every argument at the start for an option if it consists of `-` and one or more `n`, such as `-nn`. If there is also an `e` or `E` among these letters, and no other, that would be an option of bash which this shell does not have. Then the result is 2. For the other three, an argument that starts with `-` is refused in the same way, apart from `cd -` and negative numbers. If the option stands in the line as it is, the whole line is refused before anything runs. If it comes from a `*`, that shows only when the command runs.

**In a pipeline,** the shell starts `/bin/echo` for `echo`, which prints the same.

**All others are programs.** A name with a `/` is a path. Without one, the shell looks in `/bin`, and then in `/usr/bin`. A [link](files.md#links) counts as what it leads to. Unix programs [search the other way round](unix.md#what-a-program-finds), so `cat` can be another program in `bash`.

**What a program gets:**

| Part | Is |
|---|---|
| Streams | Those of the shell, unless they are redirected or lead to [a pipe](pipes.md) |
| Files | All that the shell sees, with the same current folder |
| Services | `files`, `clock`, `pipes` and the terminal of the shell |
| `inspect` | Only `/bin/ps` and `/bin/free` |
| The service `power` | Only `/bin/reboot` and `/bin/shutdown` |
| The service `log` | Only `/bin/log` |
| The service [`network`](network.md#who-may-do-what) | Only `/bin/net`, `/bin/ping`, `/bin/host` and `/bin/fetch`, and what [`allow`](#programs-that-may-use-the-network) starts |
| The service `network-listen` | Only what `allow` starts |
| Priority | 20 |
| Memory | Half of what the shell has left. In a pipeline, all commands together get this half, in equal parts. A program gets at most 16,384 Pages, and only a [Unix program](#unix-programs) more, because all its copies [share its limit](copies.md#the-pot) |
| Trust | If its file is not in `/bin` or `/usr`, it is [untrusted](untrusted-programs.md) |
| Name for lists | The last part of its path, up to 24 bytes, with `_` for everything that [a name](protocol.md#text) cannot have |

Trust, `inspect`, `power`, `log` and `network` depend on the file itself, and not on the name in the command. Only `init` can change files in `/bin` and `/usr`, so no other program can get them by taking the name.

**The shell opens the file first, and then asks [`look_at`](files.md#look_at) about this stream.** The place in the answer decides about trust, and the [number](files.md#look_up) about the other four. It reads the program from the same stream, and never uses the path a second time. Otherwise another program could exchange a link between the check and the start. A copy of `/bin/ls` in `/home` is untrusted.

**On a processor on which the kernel [cannot protect others](untrusted-programs.md#if-the-processor-cannot-do-this),** the shell does not start untrusted programs. It prints `untrusted, and this processor offers no protection` after the name, and the result is 126. If the file is no program, that counts first.

### Unix programs

A file with the number 72 in byte 7 of its header is a [Unix program](unix.md). The tools that build such programs write it there. In other files, it is 0. The shell starts them like all others, with these additions:

| Part | Is |
|---|---|
| Permission | [`copies`](copies.md#the-permission), so that it can use `fork` and `exec` |
| Services | Also [`random`](random.md) |
| Streams | It is admitted to both streams of the terminal, also if `stdin` or `stdout` lead elsewhere |
| [Start page](start-page.md#version-2) | Version 2, with the terminal and [the environment](unix.md#what-a-program-finds) |
| Its words | `PWD` in the environment is the current folder. There is no way to set others in this shell. `env A=1 ./a` does it for one command |
| The group in front | In a pipeline, that of the first Unix program that has been started. The shell [sets it](terminal.md#set_front-and-front). The others can [read the keyboard](unix.md#the-terminal) too |
| `umask` | 022 |

**The number is no protection,** because everybody can write it into a file of their own. It only says how a program wants to be started. `copies` gives nothing that a program could not have by starting others, and all of it stays within its [limit](copies.md#the-pot).

**After Ctrl+C,** the shell asks the terminal which group is in front, and [sends](copies.md#send_signal) signal 2 to it. If no program is in it any more, or if several Unix programs run in one pipeline, it sends the signal to each program that it has started, and to its group. A program that has ended is still in its group until somebody fetches its result, as on Linux. So Ctrl+C does nothing if there are only such programs in the group. Then the shell goes on waiting, because the program may handle the signal. Programs for Hyle in the same line end at once, as ever.

**Ctrl+\ ends all of them,** without asking.

After each line, the shell sets [the usual mode](terminal.md#set_mode) of the terminal again, and puts no group in front.

### Programs that may use the network

A program of the user can reach no other computer, unless the line says so:

| Line | The program may |
|---|---|
| `./a` | Not use the network |
| `allow network ./a` | Open connections to others |
| `allow listen ./a` | Accept connections from others |
| `allow network,listen ./a` | Both |

- `allow` counts for one command. In a pipeline, it stands in front of each command that needs it. Unlike the other built-in commands, it is allowed there.
- The rest of the line is a command as usual, but a program: a built-in one is refused with the result 2, apart from `echo`. So is a line in which the permissions are missing, are given twice or are not one of these two, or in which no command follows. The word and the permissions must stand in the line themselves, and not come from a `*`. Quotes change nothing, as with every command.
- If the shell does not have such a permission itself, it says so, and the result is 126. That also goes for the four tools without `allow`.
- For the four tools that have `network` anyway, `allow listen` adds the other one.
- If `net` does not run, the program starts all the same, and finds no such service.

## Results

| Result | Means |
|---|---|
| 0 to 255 | What the program has returned, or the lowest 8 bits of it |
| 1 | A redirection has failed, or a built-in command, if nothing else is said above |
| 2 | The line was refused |
| 126 | The path leads to a folder or to a file that is no program, or the program could not be started. Or it is untrusted, and this processor offers no protection |
| 127 | There is no such command |
| 130 | Ctrl+C has ended it. In a pipeline, it ends all programs. A [Unix program](#unix-programs) can handle it, and then has a result of its own |
| 131 | Ctrl+\ has ended it. This too ends all of them |
| 141 | It has printed into [a pipe without a reader](pipes.md#when-nobody-reads) |
| 128 + a number | It has crashed. The number is that of the Unix signal for this fault: 4 for a wrong instruction, 8 for a wrong calculation, 11 for everything else. Or a [signal](copies.md#signals) with this number has ended it |

After a crash, the shell prints what has happened: the kind of the fault, the address of the instruction, and for a forbidden access the address that the program wanted.

**After Ctrl+C,** the rest of the line does not run. The result is 130 if this has ended a program, and otherwise that of the last one, which was faster. There are two exceptions, because a Unix program can handle Ctrl+C. If the last program of the pipeline is one, only its own result counts: the line goes on, unless that is 130. And if all programs that still ran have handled it, the line goes on too. After Ctrl+\, it goes on, as after any other command that has failed.

While a command runs, the shell [watches](process-server.md#watch) it and [listens](terminal.md#listen) to its terminal, with one Notification for both. It does not use `wait` until the command has ended, because it would not hear Ctrl+C then.

## Typing

The shell reads by [keys](terminal.md#three-ways-of-reading) while it waits for a command, and leaves the terminal reading by lines while one runs.

| Key | Does |
|---|---|
| Left, Right, Home, End, Ctrl+A, Ctrl+E | Moves within the line |
| Backspace, Delete | Removes a character |
| Ctrl+W | Removes the word before the cursor |
| Ctrl+U | Removes everything before the cursor |
| Up, Down | Goes through the last 100 lines |
| Tab | Completes the name of a command or a file. If there are several, it completes what they share, and a second Tab lists them |
| Ctrl+L | Clears the screen |
| Ctrl+C | Forgets the line, and begins a new one. `$?` is 130 then |
| Ctrl+D | In an empty line: ends the shell. Otherwise it is Delete |
| Enter | Runs the line |

The prompt is the current folder, followed by `$` and a space, unless [the settings](settings.md) say something else. It always begins at the start of a row, also if a program has not ended its last line. A character that a terminal [does not show](terminal.md#what-can-be-printed) appears in the line as its number, such as `<301>`.

## Settings

The shell gets a [start page](start-page.md#settings-for-servers) with this setting:

| Name | Means | Built in |
|---|---|---|
| `prompt` | What it shows before each line, as [the settings of the user](settings.md#settings-of-the-user) describe | `{folder}$ ` |

## Example

The folder `/home` has the files `a.txt` with `one`, and `b c.txt` with `two`.

| Line | Prints | Result |
|---|---|---|
| `cat *.txt` | `one`, `two` | 0 |
| `echo "$?" '$?'` | `0 $?` | 0 |
| `cat none && echo yes` | `cat: none: not found`, on `stderr` | 1 |
| `echo hi > new; cat < new` | `hi` | 0 |
| `echo hi \| cat` | `hi` | 0 |
| `cat none \| wc -l` | `0`, and on `stderr` the message of `cat` | 0 |
| `crash` | The reason and two addresses | 139 |
