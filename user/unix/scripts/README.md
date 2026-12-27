# Scripts that print the same as on Linux

These scripts for `bash` check whether [Unix programs](../../../docs/spec/unix.md) work together in Hyle as they do on Linux: the shell, the usual tools, files, pipes and signals. Whoever wrote them has read only that page, and not the code below the programs.

**Linux says what is right.** The scripts contain no expected output. The gate `unix` runs each one with `bash` on Linux and in Hyle, and compares what they print and their exit codes. A line that starts with `--` names the part that follows, so a difference is easy to find.

Each script is one file and needs no other. Run it like this, in an empty folder, which it fills:

```sh
env -i LC_ALL=C.UTF-8 TZ=UTC0 PATH=/usr/bin:/bin bash /path/NAME.sh </dev/null 2>&1 | cat
```

- **Output goes into a pipe.** Then all programs append to it, in the order in which they write.
- **No signal may be ignored at the start.** `bash` cannot change that later, so `traps`, `pipelines` and others would print something else.
- **The versions of the tools should be close.** The scripts were written with `bash` 5.3, and use its new `${ command; }`. They print no messages of tools that change between versions, as far as we know.

| Script | Checks |
|---|---|
| `subshells` | What `( )` keeps from its parent, and that nothing in it changes the parent: variables, folder, options, descriptors |
| `pipelines` | Exit codes, `PIPESTATUS`, `pipefail`, `!`, 16 parts in a row, and readers and writers that end early |
| `traps` | `trap` with `EXIT`, `INT`, `TERM`, `USR1`, `ERR`, `RETURN` and `DEBUG`, in subshells and during `wait` |
| `functions` | Words, `local`, recursion 400 deep, functions in place of commands, `export -f`, names as words |
| `here-documents` | Quoting, tabs, several at once, here strings, and 200,000 bytes, which do not fit into a pipe |
| `substitutions` | `$( )`, `${ ; }`, `<( )` and `>( )`, with up to 1,000,000 bytes |
| `arrays` | Numbers and names as keys, slices, `mapfile`, sorting, 20,000 values |
| `expansions` | `${ }` in all forms, braces, splitting, quotes, letters of several bytes |
| `globs` | `*`, `?`, `[ ]`, hidden files, `**`, extended patterns, and the options for them |
| `redirections` | Every kind, also with descriptors up to 200, `noclobber`, `<>`, moving, `/dev/fd` |
| `exec` | With a command, and without one to change the descriptors of the shell. Ends with the exit code 21 |
| `read-and-printf` | The options of `read`, and the formats of `printf` |
| `getopts` | Joined options, options with a word, both kinds of errors |
| `arithmetic` | Operators, bases, limits, errors, loops, small programs |
| `conditions` | `[ ]`, `[[ ]]`, regular expressions, `case`, `select`, `&&` and `\|\|` |
| `strict` | When `set -e`, `-u` and `pipefail` end a script and when they do not. Also `-x`, `-v`, `-n` and `-a` |
| `exit-codes` | 0 to 255, 126, 127 and 128+n, those of the tools, and scripts with and without `#!` |
| `background` | `$!`, `wait`, `wait -n`, `kill`, `jobs`, and 40 programs at the same time: 20 subshells, each with a `sleep` |
| `coproc` | Questions and answers over two pipes, and `timeout` |
| `sorting` | `sort`, `uniq`, `comm`, `join`, `cut`, `paste`, `tr`, `nl`, `seq` and similar tools |
| `pieces` | `head`, `tail`, `tail -f`, `tee`, `split`, `csplit`, `dd`, `od`, checksums, and readers that stop early |
| `sed` | Addresses, commands, the hold space, scripts in files, `-i` |
| `awk` | Fields, arrays, functions, numbers, `getline`, programs that `awk` starts, small programs |
| `search` | `grep -r`, `find` with `-exec` and `-delete`, and `xargs`, also with `-P4` |
| `diff` | All formats, folders, `cmp`, `diff3`, `sdiff`, and turning one file into the other with what `diff -n` says |
| `tar` | A tree of files out and in again, plain and with `gzip`, through pipes, parts of it, and damaged archives |
| `files` | `mkdir`, `cp`, `mv`, `rm`, `ln -s`, `test`, `touch -d`, `stat`, `ls` |
| `make` | A project that builds only what changed, `-j4`, pattern rules, failing recipes, the language |
| `compile` | `cc`, `ar` and `make`: a C program of several files with a library, building only what changed, errors, and running it. `cc` is `gcc` on Linux and `tcc` in Hyle |
| `report` | A larger one: a report from the 4,000 lines of a log |
| `build` | A larger one: it makes a site from templates, skips what is new enough, and packs a release |
| `large` | Up to 2.8 MB at a time through up to eleven programs, with checksums |

The scripts take about 13 seconds on Linux together, and most of that is `sleep`. A few wait up to 0.5 seconds for something that another program does meanwhile. On a very slow computer that could be too short.

**`files` and others delete.** Every `rm` names something in the folder of the script, or the one file from `mktemp`. After a `cd` that fails, no script deletes anything. Please keep it so: a bare `rm *` after a failed `cd` would empty another folder.

## Not tested

| What | Why |
|---|---|
| Rights and owners, `umask`, `ls -l` with rights, 126 for a file that nobody may execute | Hyle has only one user, and [every file shows the same rights](../../../docs/spec/unix.md) |
| `ln` without `-s`, named pipes, `flock` | They are missing in Hyle by design |
| Stopped programs: `fg`, `bg`, `set -m`, Ctrl+Z | Nothing can stop in Hyle |
| Programs that outlive their parent, `nohup`, `setsid` | They end with their parent in Hyle |
| `time`, `times`, `ulimit`, `nproc`, `uname`, `id` | They print something else by design |
| Names with `:` or with bytes that are no UTF-8 | Hyle does not allow them |
| `patch` and `ed` | Hyle has neither. `diff` applies its output with `awk` |
| Keys, lines and signals from a terminal | The input is `/dev/null` |
| The capital letter of `ß` | `musl` says `ẞ`, and the C library of Linux leaves `ß` as it is |
| Lists of files without `sort` | The order in a folder is not fixed. `ls` and patterns sort alone |
| Messages of tools for errors | Their words change between versions. Only the exit codes count |
| More than a few MiB | `/tmp` in Hyle holds 16 MiB |
