# Unix programs

A Unix program is written in C, or in a language that uses the C library, and expects a system like Linux. Hyle can run such a program if it is compiled for Hyle. This page says what it can rely on.

**The measure is POSIX,** the common standard of Unix systems: IEEE Std 1003.1-2024, in its volumes "Base Definitions" and "System Interfaces". The text is [free to read](https://pubs.opengroup.org/onlinepubs/9799919799/). What this page does not mention is as POSIX says. If a program shows a difference that is not written here, that is a mistake in Hyle or on this page.

[The functions of POSIX](unix-functions.md) goes through all 1,243 names of the standard. This page explains what lies behind them.

**Not done:**

- Several Threads in one program, and the network. Both come with M17.
- Programs that were compiled for Linux. They have to be compiled again.
- Libraries that are loaded while a program runs. Everything is linked into the program.
- Making code in memory and running it, as `tcc -run` does. `tcc` can write programs into files.
- Stopping a program for a while, as Ctrl+Z does on Linux.
- The commands of the third volume, "Shell & Utilities". Those that Hyle has are listed in [the tools](tools.md).

## Who does what

The library is `musl`, with a layer below it that is written for Hyle. The picture shows whom a program asks. The kernel knows nothing of all this, and there is no server for Unix.

```mermaid
flowchart LR
    program["The program"] --> library["musl"]
    library --> layer["The layer"]
    layer --> root["The root program"]
    layer --> files["files"]
    layer --> terminal["A terminal"]
    layer --> pipes["pipes"]
    layer --> clock["clock"]
```

The first three boxes are one program. On Linux, the kernel does the work of the layer. So a mistake in the layer harms only the program itself, and a program can do nothing with the library that it could not do without it.

**The layer never uses a request that [waits](protocol.md#rules-that-keep-servers-running),** because the program could not hear a signal then. It uses requests that answer at once, and waits only for its one Notification. There it hears of streams, signals, ended programs and its alarm. The one exception is a file on [a stick](files.md#usb): such a request can take as long as the stick does, no handler runs meanwhile, and the layer asks again if too many others wait there.

**If `pipes` or a terminal ends while a program waits for it, nobody signals.** The program notices that only at its next signal, for example after Ctrl+C, and the request then fails with `EIO`. If it asks only afterwards, it gets `EIO` at once. Programs for Hyle always notice it at once, because they wait at the server itself.

## Three kinds of answers

| | Means |
|---|---|
| **As in POSIX** | It does what the standard says |
| **Different** | It works, and this page says what is different |
| **Missing** | It fails, always, with the error in [the list](unix-functions.md). Without another one there, that is `ENOSYS` |

**What is missing never pretends to have worked.** Nothing about it appears in [the log](log-server.md): whoever may write there can also read what others have written, and no Unix program may do that.

**Fixed answers** are a case of "different": Hyle has no users, so the owner of a file is always the same. They are [listed below](#users-and-rights).

## Programs

| | As in POSIX | Different |
|---|---|---|
| `fork` | The copy has the same memory, descriptors, folder and settings for signals | It fails with `ENOMEM` if the [pot](copies.md#the-pot) has too little left, and with `EAGAIN` if it has 64 programs. All memory of a copy counts at once, also what nobody changes. **A program with several Threads cannot use it** |
| `exec` and its relatives | Number, children, descriptors, folder, alarm, and which signals are ignored or blocked | A file that is not in `/bin` or `/usr` makes the program [untrusted](untrusted-programs.md) for good. The library opens the file first, asks about the place of this stream, and loads it from there, as [the shell](shell.md#commands) does. The same goes for the program after `#!`. If the processor offers no protection, that is `EACCES` |
| `posix_spawn` | The result is the same | It copies nothing, so it is the better choice for a large program |
| `wait` and its relatives | All, also for groups | `WUNTRACED` and `WCONTINUED` never find anything |
| `_exit` | The lowest 8 bits reach the parent | **All programs that it has started end too,** and what they have started |

**The last one matters most.** On other systems, a program that is left behind goes on, and gets a new parent. In Hyle nobody can leave something running that its user does not see. So `nohup` and programs that put themselves into the background do not work.

**Our `bash` waits for what it has started with `>(…)`** before it ends. On other systems it ends at once, and the command there reads the rest of the pipe alone. In Hyle that command would end too early, and `make 2>&1 | tee >(grep error > errors)` would lose lines. What is started with `&` or `<(…)` still ends with the shell.

**A script** begins with `#!` and the path of a program. The layer reads this line, as Linux does. With `#!`, it can have 255 bytes, and it can name one argument. If it is longer or names no program, or if the program is a script itself, that is `ENOEXEC`. What counts for the mark is the file of the program, and not that of the script. So a script in `/home` with `#!/bin/sh` runs without the mark, as if somebody had typed its lines.

**A program for Hyle,** such as `/bin/ls`, can be started with `exec` too.

- It gets its words, and what descriptors 0 to 2 lead to. If that is `/dev/null`, what it prints is lost, and it reads the end.
- It has no environment, and it knows nothing of `/dev`. So `/bin/cat /dev/null` fails. `/usr/bin/cat`, which `bash` finds first, does not.
- `ps`, `free`, `log`, `net`, `ping`, `host`, `fetch`, `reboot` and `shutdown` need [permissions](shell.md#commands) that `bash` does not have. They say so. They work in our own shell.

**Numbers of programs** are never used again. When 2^31 − 1 is reached, `fork` fails with `EAGAIN` until Hyle starts again.

### Groups and sessions

[Groups](copies.md#groups) work as in POSIX, within one session. **A session is a pot:** the program that our shell or `init` has started, and all that has come from it. So nobody can begin a new one, and `setsid` fails with `EPERM`, which POSIX has for the first program of a group. `getppid` returns the real number for the first program too, although its parent is in another session.

## Signals

Signals have the numbers of Linux. What a program can do with them is as in POSIX, with four differences:

1. **A handler runs only in certain functions,** and not between any two instructions: in all that read, write, open, wait or start something, in `sigprocmask`, `sigaction`, `raise`, `kill`, `sched_yield`, `clock_gettime` and `time`, and in `malloc`, `calloc`, `realloc` and `free`, if the last look was more than 10 ms ago. While one of them waits, it runs at once. In `wait` and its relatives, handlers run before the result of a child is fetched and never directly after it, so a handler that leaves with `longjmp` loses no result. So a program that only computes does not notice a signal that it handles. **One that it does not handle ends it at once,** with one exception: `SIGALRM` from the program's own alarm comes only in these functions too.
2. **Faults cannot be handled.** A wrong access ends the program, also if it has a handler for `SIGSEGV`, `SIGBUS`, `SIGILL`, `SIGFPE` or `SIGTRAP`. The parent sees the right signal. The handler runs only for signals that somebody has sent.
3. **Nothing stops and goes on.** `SIGSTOP`, `SIGTSTP`, `SIGTTIN` and `SIGTTOU` cannot be sent: `EINVAL`. A handler for them can be set, and never runs. `SIGCONT` can be sent. A handler for it runs, and otherwise it does nothing.
4. **Nobody learns who has sent a signal.** `si_pid` and `si_uid` are 0, apart from `SIGCHLD`. `sigqueue` is missing, and the signals from `SIGRTMIN` on do not count how often they were sent.

**Who may send to whom** is said in [Copies of programs](copies.md#signals): all programs of a session reach each other. For all others, `kill` fails with `ESRCH`, and never with `EPERM`. `kill(-1, …)` reaches all programs of the session, apart from the caller.

**Ctrl+C** sends `SIGINT` to the group that has [the terminal](#the-terminal). **Ctrl+\ always ends all of it,** without a signal that somebody could handle. So the user can stop everything.

`EINTR` and `SA_RESTART` are as in POSIX.

## Descriptors and files

A program can have 256 descriptors. The table is in the program itself. Behind a descriptor is a [stream](streams.md), and the position belongs to the stream. So all programs that got it with `fork` or `exec` share the position, as in POSIX.

| | Different |
|---|---|
| **`O_NONBLOCK`** | Is shared by descriptors from `dup`, as in POSIX, but not with other programs. So a program cannot surprise its parent with it |
| **`O_APPEND`** | Can be chosen with `open`. Changing it later with `fcntl` fails with `EINVAL` |
| **A descriptor for a folder** | Is no stream: the position in the list is not shared after `fork`. It remembers the path of the folder, without `..` and without the links before them. If somebody renames the folder, `openat` and `fchdir` do not find it any more. The [current folder](files.md#what-a-program-sees) is the same case |
| **`write` to a file** | What it has written is on the disk when it returns. So `fsync` has nothing to do, and many small `write`s [are slow](../design/disk-files.md#what-it-costs) |
| **`..` after a link** | Leads to the folder in which the target lies, as in POSIX. At the top folder of the program, it stays there, wherever that is in the tree |
| **Names** | Cannot contain `:` or bytes that are no UTF-8. Making one fails with `EILSEQ`, and looking for one with `ENOENT`. They can have 252 bytes, and a path 1,024. That is one more than `PATH_MAX` promises, because POSIX counts the 0 at the end |
| **Hard links** | Missing: `EPERM`, as on a disk that cannot store them |
| **Named pipes, sockets and devices as files** | Missing: `EPERM` |
| **Locks** with `fcntl` and `lockf` | Missing: `ENOLCK` |
| **Times of files** | There is only the time of the last change. The other two show the same. `utimensat` sets this one, and ignores the time of the last access |

**The library collects text for `printf` and similar** until it has 64 KiB, and not 1 KiB as `musl` does elsewhere, because each `write` to a file is slow. The constant `BUFSIZ` stays 1,024, because programs use it for arrays of their own. `st_blksize` is 262,144, the largest request that [`files`](files.md) takes. All of this is free to choose in POSIX.

**What `stat` says about things that are no files:**

| | `st_mode` | `st_dev` | `st_ino` |
|---|---|---|---|
| A file, folder or link | `S_IFREG`, `S_IFDIR`, `S_IFLNK` | 1 on the disk, 5 in `/bin`, 6 in `/usr`, 7 in `/tmp`, and 8 in `/usb`. These are the places between which `rename` fails | Its [number](files.md#look_up) |
| A pipe | `S_IFIFO` | 2 | The number of the stream |
| A terminal, also as `/dev/tty` | `S_IFCHR` | 3 | The number of the terminal |
| The other files in `/dev` | `S_IFCHR` | 4 | 1 for `null`, 2 for `zero`, 3 for both with random numbers |
| The folder `/dev` | `S_IFDIR` | 4 | 4 |

**Two different things never have the same pair.** `grep` and `diff` rely on that. For what is `S_IFCHR`, `st_rdev` is `st_dev` × 256 + `st_ino`. `st_nlink` is always 1. `st_size` is the size of a file or the length of the target of a link, and 0 for everything else, also for a folder. So `[ -s folder ]` is always false.

**The layer itself supplies these files.** `/dev` counts as a folder that nobody can change. A list of it has only `.` and `..`, and it cannot be the current folder: `chdir` fails with `EACCES`.

| Path | Is |
|---|---|
| `/dev/null` | Empty when read, and takes everything |
| `/dev/zero` | Zeros without end |
| `/dev/tty` | [The terminal of the session](#the-terminal). Without one, `ENXIO` |
| `/dev/random`, `/dev/urandom` | [Random numbers](random.md). Without a good source, `ENXIO` |
| `/dev/stdin`, `/dev/stdout`, `/dev/stderr`, `/dev/fd/N` | The same as `dup` of this descriptor. If it is closed, `EBADF` |

Everything else about files, such as what a full disk or a stick does, is in [The file server](files.md). [A table](unix-functions.md#errors) says which error of a server becomes which `errno`.

## Users and rights

Hyle has no users. What a program may do is decided by [permissions](../how/permissions.md) that it got from the one that started it. So these answers never change:

| What | Answer |
|---|---|
| The user and the group, real and effective | 1000 and 1000, with the names `user` and `user`, and the folder `/home` |
| The owner of each file | The same |
| The rights of each file | `rwxr-xr-x`, or `r-xr-xr-x` if the program cannot change it |
| `umask` | It returns what was set before, and has no effect |
| `chown` and `setuid` with these numbers, or −1 where that means "as it is" | Success |
| The same with others | `EPERM` |
| `chmod` | See below |

**`chmod` succeeds if the new rights let the owner read and write,** and changes nothing. The other bits are about people who do not exist here. If the owner would lose one of the two, it fails with `EPERM`, because Hyle cannot protect the file in this way. So `tar` reports an error for a folder that its owner could only read. **Every file counts as a program that may be started,** also after `chmod -x`. Whether it is one shows when somebody starts it. In `/bin` and `/usr`, `chmod` always fails with `EROFS`. A link has no rights of its own: `fchmodat` with `AT_SYMLINK_NOFOLLOW` fails with `EOPNOTSUPP` for one, as POSIX wants it then.

## Memory

| | Different |
|---|---|
| `mmap` of new memory | [Counts at once](memory-server.md#the-memory-of-a-program), and not at its first use. So `ENOMEM` comes early, and a program is never ended later because RAM is missing |
| `mmap` with `PROT_NONE` | Keeps the addresses and counts nothing. `mprotect` then makes them usable |
| `mprotect` for memory that is in use | Works if nothing changes. Otherwise it is missing: `ENOTSUP`. A file that was mapped only for reading can be written to all the same, because the layer had to fill it, so there `PROT_WRITE` works too |
| Write and execute together | Never: `ENOTSUP` |
| `mmap` of a file with `MAP_PRIVATE` | The file is read at once. Changes that others make later do not show, which POSIX leaves open |
| `mmap` of something else, such as a pipe or a folder | `ENODEV` |
| `mmap` with `MAP_SHARED` | A file that is only read works as with `MAP_PRIVATE`. Everything else is missing: `ENOTSUP` |

**The stack** has 1 MiB, or more if the program asks for that when it is linked. It does not grow, and lies in ordinary memory, not where [programs for Hyle](memory-server.md#addresses) have theirs. It counts for each copy: a program with a stack of 8 MiB needs 2,048 Pages for each `fork`, so a session with 16,384 Pages has room for about 7.

## The terminal

**Whoever starts a session names its terminal** in [the start page](start-page.md), and admits the first program to both of its streams, whatever descriptors 0 to 2 are. So `cat x | less` can read keys from `/dev/tty`. Each descriptor that leads to the terminal can be read and written, as on Linux.

`TERM` is `hyle`, with a description in `/usr/share/terminfo`. [Terminals](terminal.md) lists the codes.

| Setting | |
|---|---|
| `ICANON`, `ECHO`, `ISIG`, `ICRNL`, `VMIN`, `VTIME` | As in POSIX |
| The keys for signals and for editing a line | Fixed, as in [the table of the terminal](terminal.md#three-ways-of-reading). `tcsetattr` ignores other values and succeeds, as POSIX wants if a part of a request can be done. `tcgetattr` shows the real ones |
| Keys that Hyle does not have: `VSUSP`, `VSTART`, `VSTOP`, `VLNEXT`, `VDISCARD`, `VREPRINT`, `VEOL`, `VEOL2` | Always `_POSIX_VDISABLE`. So Ctrl+Z, Ctrl+S and Ctrl+Q are ordinary characters |
| `VQUIT` | Ctrl+\, which **never reaches a program,** also without `ISIG` |
| `OPOST` | Can be switched off, and changes nothing: the character 10 always leads to the start of the next row |
| `IEXTEN`, `ECHOE`, `ECHOK` | Can be set and read, so `tcgetattr` shows what was chosen. The terminal always behaves as if they were set |
| `IXON`, `IXOFF`, `INLCR`, `IGNCR`, `ISTRIP`, `ECHONL`, `NOFLSH`, `TOSTOP`, speed, parity, and all about modems | Can be set and read, and change nothing |

**Closing the last descriptor for the terminal** closes nothing at its server, so `/dev/tty` works at any time.

These settings belong to the terminal, and stay when the program ends. Our own shell sets the usual ones again after each line.

**The group in front** is the one that gets Ctrl+C. When a session begins, that is the group of its first program. `tcsetpgrp` sets it. If a program reads from the terminal while another group of its session is in front, that fails with `EIO`. POSIX wants to stop the program instead, which Hyle cannot. **If the group in front belongs to no program of the session, everybody in it can read.** That is so for the second program in a line of our own shell, such as `less` in `/usr/bin/grep a b | less`, because each one there has a session of its own. `tcgetpgrp` then returns that number, and no group of the session has it, as POSIX allows.

The size of a terminal never changes, so `SIGWINCH` never comes.

## Time

`CLOCK_REALTIME` and `CLOCK_MONOTONIC` count at the same speed. Pauses are exact to [about 1 ms](clock.md). Nobody can set the clock: `EPERM`.

**A program cannot learn how much processor time it has used,** because only [whole shares](process-server.md#time_of) are counted. `clock` returns −1, `CLOCK_PROCESS_CPUTIME_ID` fails with `EINVAL`, and the times in `times`, `getrusage` and `wait4` are 0. So `time` in `bash` shows only how long something took.

The time zone comes from `TZ` in the form of POSIX, such as `CET-1CEST,M3.5.0,M10.5.0/3`. There are no files for names such as `Europe/Berlin`: they mean UTC. Without `TZ`, the zone is the difference that [`clock`](clock.md#zone) knows, without a change in summer, and its name is that difference, such as `+01`, or `UTC`.

## What a program finds

| | |
|---|---|
| The environment | What its parent gives it. Our own shell sets `HOME=/home`, `PATH=/usr/bin:/bin`, `TERM=hyle`, `LANG=C.UTF-8`, `USER=user`, `LOGNAME=user`, `SHELL=/bin/bash` and `PWD` |
| Text | UTF-8, in the locale `C.UTF-8`. There is no other one. The capital of `ß` is `ẞ`, while other libraries leave it as it is |
| `/bin/sh`, `/bin/bash`, `/usr/bin/bash` | `bash`. As `sh`, it follows POSIX more closely |
| `/usr/bin/env` | Is there, for scripts that begin with it |
| `/usr` | What belongs to the Unix programs. Only `init` can change it |
| `/tmp` | A folder in RAM, empty after each start of Hyle |
| `/usr/etc` | The place of files that `musl` looks for in `/etc` on other systems, such as `passwd` |
| `uname` | `Hyle`, `hyle`, the version of Hyle, and `x86_64` |
| Random numbers | From [`random`](random.md). If the computer has no good source, `getentropy` fails with `ENOSYS`. The library then protects its stack and heap with a number that somebody could guess |

## Extras from Linux

These are not in POSIX. Each is here because a program needs it, and no other one is added without an entry:

| Extra | For | What works |
|---|---|---|
| `getopt_long`, `asprintf`, `strcasestr`, `memrchr` and similar functions that ask nobody | Many | As `musl` has them |
| `getrandom` | Rust's `std` | All, as `getentropy`. `GRND_NONBLOCK` changes nothing |
| `sysconf(_SC_NPROCESSORS_ONLN)` | `make` | 1 |
| `ioctl` with `TIOCGWINSZ` | `less`, `vim`, `nano` | The size. Setting it is missing |
| `wait3`, `wait4` | `bash`, `make` | As `waitpid`, with times of 0 |
| `gettimeofday` | Nearly all | As `clock_gettime`. It was in POSIX until 2024 |
| `setitimer`, `getitimer` | `bash`, and `alarm` in `musl` | `ITIMER_REAL`. The others fail with `EINVAL` |
| `sysinfo` | `musl`, for `sysconf(_SC_PHYS_PAGES)` | The memory of the [pot](copies.md#the-pot), and the time since the start of Hyle. The rest is 0 |
| `futex`, only from inside `musl` | `sem_wait` and `pthread_cond_timedwait`, also with one Thread | Waiting until a time. Waking finds nobody, because there is only one Thread |
| `usleep`, `utime` | `less`, `vim` | As `nanosleep` and `utimensat` |
| `vfork` | Many | Is `fork` |
| `eaccess`, `getgrouplist` | `bash` | As `access` and `getgroups` |
| `madvise` | `musl` | Success without effect. `MADV_DONTNEED` fails with `EINVAL`, because programs rely on what it does |
| `statfs`, `fstatfs` | `tar`, `grep` | As `statvfs`. The kind of the file system is 0, "unknown" |

**Any other `ioctl`** fails with `ENOTTY`.

## Limits

| | |
|---|---|
| Descriptors of a program | 256, of which at most 64 lead to the same server |
| Programs in a session | 64, or fewer if the [pot](copies.md#the-pot) has no room for more |
| Words and environment for `exec` | All that fits into [the start page](start-page.md) with 256 KiB. Otherwise `E2BIG` |
| Ranges of memory from `mmap` | About 120, then `ENOMEM`. Ranges next to each other with the same access are one |
| `NAME_MAX`, `PATH_MAX`, `LINK_MAX`, `CHILD_MAX`, `OPEN_MAX` | 252, 1,024, 1, 63 and 256. `limits.h` and `sysconf` say the same |
| A write into a pipe that is never split (`PIPE_BUF`) | 4,096 bytes |
| Bytes that a pipe holds | 65,536 |

## What the layer asks for

| For | It asks |
|---|---|
| Copying, replacing, waiting, signals, groups | [The root program](copies.md) |
| Memory | [The root program](memory-server.md) |
| `read`, `write`, `poll` | The server of the stream, with [requests that do not wait](streams.md#requests-that-do-not-wait) |
| Files and folders | [`files`](files.md) |
| `pipe` | [`pipes`](pipes.md) |
| Settings of the terminal, its size and the group in front | [The terminal](terminal.md) |
| Time, pauses and alarms | [`clock`](clock.md) |
| Random numbers | [`random`](random.md) |

A program for which one of these names was [not allowed](process-server.md#allow) gets `EACCES` for what needs it. If the server does not run, it is `EIO`.

**No Unix program contains the instruction `syscall` outside of the layer.** Some files of `musl` have it, for Linux. There it would reach Hyle's kernel with another meaning, so Hyle replaces these files, and a check looks through each finished program.

## Example

A program with the number 31 runs this, with descriptor 1 at `terminal/1`:

```c
int main(void) {
    write(1, "a", 1);
    if (fork() == 0) { write(1, "b", 1); _exit(3); }
    int status;
    wait(&status);
    printf("%d\n", WEXITSTATUS(status));
}
```

| Step | Program | What the layer does |
|---|---|---|
| 1 | 31 | `write_now(2, 1)` at `terminal/1`: the answer is 1 |
| 2 | 31 | `copy` twice, `admit` for the stream, `admit_to` for its folder, and `begin`. `fork` returns 32 |
| 3 | 31 | `wait_now(0)`: `NotYet`. It waits for its Notification |
| 4 | 32 | `fork` returns 0. It connects to `terminal/1`, writes `b`, and calls `exit(3)` |
| 5 | 31 | The Notification comes. `wait_now(0)` returns 32 and the code 3 |
| 6 | 31 | Prints `3`, so the terminal shows `ab3` |
