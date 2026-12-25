# The tools

The tools are the programs in `/bin`. Each one is a small program with a [start page](start-page.md), and is started by [the shell](shell.md).

**The rule for all of them:** they have the names and the most common options of the programs on Linux, and each option means the same there. An option that a tool does not have is an error, and it then does nothing. The texts of messages can differ.

**Not done:** long options such as `--all`, and most of the short ones.

| Tool | Does |
|---|---|
| `ls [-a] [-l] [paths]` | Lists folders, sorted by name. `-a` shows names that start with `.`, together with `.` and `..`. `-l` shows kind, size and time, one entry in each row. Into a terminal, it uses columns and colours |
| `cat [files]` | Prints files one after the other. `-` or no argument means `stdin` |
| `cp [-r] from… to` | Copies files. With `-r` also folders |
| `mv from… to` | Gives files and folders another place |
| `rm [-r] [-f] paths` | Removes files. With `-r` also folders with all that is in them. With `-f`, it says nothing about files that do not exist |
| `mkdir [-p] paths` | Makes folders. With `-p` also those on the way, and existing ones are no error |
| `clear` | Clears the terminal |
| `echo [-n] [words]` | Prints its arguments, as the built-in one does |
| `ps` | Lists all programs: number, creator, state, memory and name |
| `free` | Says how much RAM there is, in KiB |
| `date` | Prints date and time in UTC |
| `sleep seconds` | Waits. Parts of a second are allowed, such as `0.5` |
| `reboot` | Restarts the computer |
| `crash` | Reads memory that it does not have, to show what happens then |
| `spin` | Computes for ever, to be ended with Ctrl+C |

**If `to` is a folder,** `cp` and `mv` put everything into it, under the old names. With several sources, it must be one.

## Options and results

Options stand before or between the arguments. Several can share one `-`, as in `ls -la`. After `--`, everything is an argument.

| Result | Means |
|---|---|
| 0 | Everything has worked |
| 1 | Something has failed. The tool has said what on `stderr`, and has gone on with the other arguments |
| 2 | An option is wrong or an argument is missing. `ls` also uses 2 if it cannot list an argument, as on Linux |

A message starts with the name of the tool: `cat: none: not found`.

## Example

| Line | Result |
|---|---|
| `mkdir -p a/b && cp /bin/ls a/b` | `a/b/ls` is a copy |
| `mv a/b/ls a/list; rm -r a/b; ls a` | `list` |
| `rm a` | 1, because `a` is a folder |
| `ls -x` | 2, because there is no such option here |
