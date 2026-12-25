# The shell

The shell reads commands from a [terminal](terminal.md) and starts programs. locOS has one for each terminal. It offers no service.

**The rule for its language:** it is a strict part of bash. Every line that the shell accepts does the same in bash. Everything else that has a meaning in bash is refused with a message, before any part of the line runs. So nobody has to learn a second language, and a real bash can replace this shell later.

**Not done:** pipes, variables, scripts, programs in the background, and everything else that is [refused](#what-is-refused).

## A line

A line is a list of commands with `;` or `&&` between them. `a; b` runs both. `a && b` runs `b` only if `a` has returned 0. A `;` at the end is allowed. An empty line does nothing.

A command is a row of words, with redirections anywhere between them. The first word names the command, and the others are its arguments.

| Written | Means |
|---|---|
| Space, Tab | The end of a word |
| `'text'` | The text as it is |
| `"text"` | The text as it is, apart from `\"`, `\\`, `` \` ``, `\$` and `$?` |
| `\x` | The character `x` as it is |
| `*` | Any row of characters, also none, in the name of a file |
| `~` at the start of a word, alone or before `/` | `/home` |
| `$?` | The [result](#results) of the last command |
| `#` at the start of a word | The rest of the line is a comment |

`*` never stands for `/`, and does not find a name that starts with `.` unless the pattern has this point too. The names that fit become words of their own, in the order of their bytes, as in bash with `LC_ALL=C`. If none fits, the word stays as it is.

**Redirections:**

| Written | Does |
|---|---|
| `> file` | `stdout` goes into the file, which is made or emptied first |
| `>> file` | The same, but the text is added at the end |
| `< file` | `stdin` comes from the file |

They are carried out from left to right before the command runs, so with `> a > b`, both files are emptied and only `b` gets the text. If one fails, the command does not run and its result is 1.

## What is refused

A line with any of these is refused as a whole, unless the character is in quotes or behind a `\`:

| What | Examples |
|---|---|
| Pipes, programs in the background, groups | `\|`, `\|\|`, `&`, `(`, `)`, `{`, `}` |
| Everything with `$` other than `$?` and `` ` ``, also within `"` | `$NAME`, `$(ls)` |
| `!`, also within `"` | `!!` |
| `?`, `[` and `]` | `a?` |
| Other redirections | `2>`, `>&`, `&>`, `<<`, `<>`, `>\|` |
| `*` in the name of a redirection | `> a*` |
| A redirection without a command | `> a` |
| `~` with a name | `~root` |
| `NAME=value` and `NAME+=value` before a command | `A=1` |
| A first word that bash keeps for its language | `if`, `for`, `while`, `function`, `time` |
| The name of a command that is built into bash and that this shell does not have | `export`, `source`, `test`, `kill` |
| A line that is not finished | An open quote, `\` or `&&` at the end |
| Nothing between two commands | `a ;; b`, `&& a` |

The result of a refused line is 2. A line can have 4,096 bytes. A command with all its words must fit into a [start page](start-page.md) of 64 Pages.

## Commands

**Built in:**

| Command | Does |
|---|---|
| `cd [folder]` | Changes the current folder. Without an argument to `/home`, and `cd -` to the one before, which it also prints |
| `pwd` | Prints the current folder |
| `echo [-n] [words]` | Prints its arguments, with one space between two. With `-n` without a new line at the end |
| `exit [number]` | Ends the shell with this result, or with the last one. `init` starts a new one |
| `help` | Lists the commands. This is the only one that prints something else than bash |

`echo` refuses arguments at the start that bash would take for its options `-e` and `-E`.

**All others are programs.** A name with a `/` is a path. Without one, the shell looks in `/bin` only.

**What a program gets:**

| Part | Is |
|---|---|
| Streams | Those of the shell, unless they are redirected |
| Files | All that the shell sees, with the same current folder |
| Services | `files`, `clock` and the terminal of the shell |
| `inspect` | Only `/bin/ps` and `/bin/free` |
| The service `power` | Only `/bin/reboot` |
| Priority | 20 |
| Memory | 16,384 Pages, or half of what the shell has left if that is less |

The last two permissions depend on the full path of the file. Only `init` can change files in `/bin`, so no other program can get them by taking the name.

## Results

| Result | Means |
|---|---|
| 0 to 255 | What the program has returned, or the lowest 8 bits of it |
| 1 | A redirection has failed, or a built-in command |
| 2 | The line was refused |
| 126 | The file is no program, or could not be started |
| 127 | There is no such command |
| 130 | Ctrl+C or Ctrl+\ has ended it |
| 128 + a number | It has crashed. The number is that of the Unix signal for this fault: 4 for a wrong instruction, 8 for a wrong calculation, 11 for everything else |

After a crash, the shell prints what has happened: the kind of the fault, the address of the instruction, and for a forbidden access the address that the program wanted.

If somebody stops a command with Ctrl+C, the rest of the line does not run either.

## Typing

The shell reads by [keys](terminal.md#two-ways-of-reading) while it waits for a command, and leaves the terminal reading by lines while one runs.

| Key | Does |
|---|---|
| Left, Right, Home, End, Ctrl+A, Ctrl+E | Moves within the line |
| Backspace, Delete | Removes a character |
| Ctrl+W | Removes the word before the cursor |
| Ctrl+U | Removes everything before the cursor |
| Up, Down | Goes through the last 100 lines |
| Tab | Completes the name of a command or a file. If there are several, it completes what they share, and a second Tab lists them |
| Ctrl+L | Clears the screen |
| Ctrl+C | Forgets the line, and begins a new one |
| Ctrl+D | In an empty line: ends the shell. Otherwise it is Delete |
| Enter | Runs the line |

The prompt is the current folder, followed by `$` and a space.

## Example

The folder `/home` has the files `a.txt` with `one`, and `b c.txt` with `two`.

| Line | Prints | Result |
|---|---|---|
| `cat *.txt` | `one`, `two` | 0 |
| `echo "$?" '$?'` | `0 $?` | 0 |
| `cat none && echo yes` | `cat: none: not found`, on `stderr` | 1 |
| `echo hi > new; cat < new` | `hi` | 0 |
| `echo hi \| cat` | A message that pipes are not supported | 2 |
| `crash` | The reason and two addresses | 139 |
