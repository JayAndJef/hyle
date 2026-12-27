# Unix programs

A Unix program is written in C, or in a language that uses the C library, and expects a system like Linux. Hyle can run such a program if it is compiled for Hyle. This page says what it can rely on.

**The measure is POSIX,** the common standard of Unix systems: IEEE Std 1003.1-2024, in its volumes "Base Definitions" and "System Interfaces". The text is [free to read](https://pubs.opengroup.org/onlinepubs/9799919799/). What this page does not mention is as POSIX says. If a program shows a difference that is not written here, that is a mistake in Hyle or on this page.

[The functions of POSIX](unix-functions.md) goes through all 1,243 names of the standard. This page explains what lies behind them.

**Not done:**

- Several Threads in one program, and the network. Both come with M17.
- Programs that were compiled for Linux. They have to be compiled again.
- Libraries that are loaded while a program runs. Everything is linked into the program.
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

**The layer never uses a request that [waits](protocol.md#rules-that-keep-servers-running),** because the program could not hear a signal then. It uses requests that answer at once, and waits only for its one Notification. There it hears of streams, signals, ended programs and its alarm.

## Three kinds of answers

| | Means |
|---|---|
| **As in POSIX** | It does what the standard says |
| **Different** | It works, and this page says what is different |
| **Missing** | It fails, always, with the error in [the list](unix-functions.md). Without another one there, that is `ENOSYS` |

**What is missing never pretends to have worked.** In images for tests, the layer also writes the name to [the log](log-server.md), once for each program.

**Fixed answers** are a case of "different": Hyle has no users, so the owner of a file is always the same. They are [listed below](#users-and-rights).

## Programs

| | As in POSIX | Different |
|---|---|---|
| `fork` | The copy has the same memory, descriptors, folder and settings for signals | It fails with `EAGAIN` if the [pot](copies.md#the-pot) has too little left. All memory of a copy counts at once, also what nobody changes. **A program with several Threads cannot use it** |
| `exec` and its relatives | Number, descriptors, folder, alarm, and which signals are ignored or blocked | A file that is not in `/bin` or `/usr` makes the program [untrusted](untrusted-programs.md) for good. If the processor offers no protection, that is `EACCES` |
| `posix_spawn` | The result is the same | It copies nothing, so it is the better choice for a large program |
| `wait` and its relatives | All, also for groups | `WUNTRACED` and `WCONTINUED` never find anything |
| `_exit` | The lowest 8 bits reach the parent | **All programs that it has started end too,** and what they have started |

**The last one matters most.** On other systems, a program that is left behind goes on, and gets a new parent. In Hyle nobody can leave something running that its user does not see. So `nohup` and programs that put themselves into the background do not work.

**A script** begins with `#!` and the path of a program. The layer reads this line, as Linux does. It can have 255 bytes, and one argument.

**A program for Hyle,** such as `/bin/ls`, can be started with `exec` too. It gets its words, and descriptors 0 to 2 if they lead to a stream. It has no environment, and it ignores no signal.

**Numbers of programs** are never used again. When 2^31 − 1 is reached, `fork` fails with `EAGAIN` until Hyle starts again.

### Groups and sessions

[Groups](copies.md#groups) work as in POSIX, within one session. **A session is a pot:** the program that our shell or `init` has started, and all that has come from it. So nobody can begin a new one, and `setsid` fails with `EPERM`, which POSIX allows only for the first program of a group.

## Signals

Signals have the numbers of Linux. What a program can do with them is as in POSIX, with four differences:

1. **A handler runs only at the next call of the library that asks somebody,** or while such a call waits. A program that only computes does not notice a signal that it handles. One that it does not handle ends it at once.
2. **Faults cannot be handled.** A wrong access ends the program, also if it has a handler for `SIGSEGV`, `SIGBUS`, `SIGILL`, `SIGFPE` or `SIGTRAP`. The parent sees the right signal. The handler runs only for signals that somebody has sent.
3. **Nothing stops and goes on.** `SIGSTOP`, `SIGTSTP`, `SIGTTIN`, `SIGTTOU` and `SIGCONT` cannot be sent: `EINVAL`. A handler for them can be set, and never runs.
4. **Nobody learns who has sent a signal.** `si_pid` and `si_uid` are 0, apart from `SIGCHLD`. `sigqueue` is missing, and the signals from `SIGRTMIN` on do not count how often they were sent.

**Who may send to whom** is said in [Copies of programs](copies.md#signals): all programs of a session reach each other. For all others, `kill` fails with `ESRCH`, and never with `EPERM`. `kill(-1, …)` reaches all programs of the session, apart from the caller.

**Ctrl+C** sends `SIGINT` to the group that has [the terminal](#the-terminal). **Ctrl+\\ always ends all of it,** without a signal that somebody could handle. So the user can stop everything.

## Descriptors and files

A program can have 256 descriptors. The table is in the program itself. Behind a descriptor is a [stream](streams.md), and the position belongs to the stream. So all programs that got it with `fork` or `exec` share the position, as in POSIX.

| | Different |
|---|---|
| **`O_NONBLOCK`** | Belongs to the program, and not to all who share the descriptor. So a program cannot surprise its parent with it |
| **`O_APPEND`** | Can be chosen with `open`. Changing it later with `fcntl` fails with `EINVAL` |
| **A descriptor for a folder** | Remembers the path of the folder. If somebody renames the folder, `openat` and `fchdir` do not find it any more. The [current folder](files.md#what-a-program-sees) is the same case |
| **`write` to a file** | What it has written is on the disk when it returns. So `fsync` has nothing to do, and many small `write`s [are slow](../design/disk-files.md#what-it-costs) |
| **`..` after a link** | Leads to the folder in which the target lies, as in POSIX. At the top folder of the program, it stays there, wherever that is in the tree |
| **Names** | Cannot contain `:` or bytes that are no UTF-8: `EINVAL`. They can have 252 bytes, and a path 1,024 |
| **Hard links** | Missing: `EPERM`, as on a disk that cannot store them |
| **Named pipes, sockets and devices as files** | Missing: `EPERM` |
| **Locks** with `fcntl` and `lockf` | Missing: `ENOLCK` |
| **Times of files** | There is only the time of the last change. The other two show the same. `utimensat` sets this one, and ignores the time of the last access |

**The library collects text for `printf` and similar** until it has 64 KiB, and not 1 KiB as `musl` does elsewhere, because each `write` to a file is slow. `st_blksize` is 262,144, the largest request that [`files`](files.md) takes. Both are free to choose in POSIX.

**The layer itself supplies these files.** `ls /dev` does not show them:

| Path | Is |
|---|---|
| `/dev/null` | Empty when read, and takes everything |
| `/dev/zero` | Zeros without end |
| `/dev/tty` | The terminal of the session |
| `/dev/random`, `/dev/urandom` | [Random numbers](random.md) |
| `/dev/stdin`, `/dev/stdout`, `/dev/stderr`, `/dev/fd/N` | The same as `dup` of this descriptor |

Everything else about files, such as what a full disk or a stick does, is in [The file server](files.md). [A table](unix-functions.md#errors) says which error of a server becomes which `errno`.

## Users and rights

Hyle has no users. What a program may do is decided by [permissions](../how/permissions.md) that it got from the one that started it. So these answers never change:

| What | Answer |
|---|---|
| The user and the group, real and effective | 1000 and 1000, with the names `user` and `user`, and the folder `/home` |
| The owner of each file | The same |
| The rights of each file | `rwxr-xr-x`, or `r-xr-xr-x` if the program cannot change it |
| `umask` | It returns what was set before, and has no effect |
| `chown` and `setuid` with these numbers | Success |
| The same with others | `EPERM` |
| `chmod` | See below |

**`chmod` succeeds if the new rights let the owner read and write,** and changes nothing. The other bits are about people who do not exist here. If the owner would lose one of the two, it fails with `EPERM`, because Hyle cannot protect the file in this way. **Every file counts as a program that may be started,** also after `chmod -x`. Whether it is one shows when somebody starts it.

## Memory

| | Different |
|---|---|
| `mmap` of new memory | [Counts at once](memory-server.md#the-memory-of-a-program), and not at its first use. So `ENOMEM` comes early, and a program is never ended later because RAM is missing |
| `mmap` with `PROT_NONE` | Keeps the addresses and counts nothing. `mprotect` then makes them usable |
| `mprotect` for memory that is in use | Works if nothing changes. Otherwise it is missing: `ENOSYS` |
| Write and execute together | Never: `ENOTSUP` |
| `mmap` of a file with `MAP_PRIVATE` | The file is read at once. Changes that others make later do not show, which POSIX leaves open |
| `mmap` with `MAP_SHARED` | A file that is only read works as with `MAP_PRIVATE`. Everything else is missing: `ENOTSUP` |

The stack has 1 MiB, or 8 MiB if the program asks for that when it is linked. It does not grow.

## The terminal

The terminal of a session is the one of descriptor 0, 1 or 2, whichever leads to one first when the session begins. `TERM` is `hyle`, and [Terminals](terminal.md) lists the codes that it understands.

| Setting | |
|---|---|
| `ICANON`, `ECHO`, `ISIG`, `ICRNL`, `VMIN`, `VTIME` | As in POSIX |
| The keys for signals and for editing a line | Fixed, as in [the table of the terminal](terminal.md#two-ways-of-reading). Another value fails with `EINVAL` |
| `VSUSP` | Ctrl+Z is an ordinary character |
| `OPOST` | Can be switched off, and changes nothing: the character 10 always leads to the start of the next row |
| Speed, parity, and all about modems | Can be set and read, and change nothing |

**The group in front** is the one that gets Ctrl+C. `tcsetpgrp` sets it. If a program of another group reads from the terminal, that fails with `EIO`. POSIX wants to stop the program instead, which Hyle cannot.

The size of a terminal never changes, so `SIGWINCH` never comes.

## Time

`CLOCK_REALTIME` and `CLOCK_MONOTONIC` count at the same speed. Pauses are exact to [about 1 ms](clock.md). Only `init` can set the clock: `EPERM`.

**A program cannot learn how much processor time it has used,** because only [whole shares](process-server.md#time_of) are counted. `clock` returns −1, `CLOCK_PROCESS_CPUTIME_ID` fails with `EINVAL`, and the times in `times`, `getrusage` and `wait4` are 0. So `time` in `bash` shows only how long something took.

The time zone comes from `TZ`. Without it, it is the difference that [`clock`](clock.md#zone) knows, without a change in summer.

## What a program finds

| | |
|---|---|
| The environment | What its parent gives it. Our own shell sets `HOME=/home`, `PATH=/usr/bin:/bin`, `TERM=hyle`, `LANG=C.UTF-8`, `USER=user`, `SHELL=/usr/bin/bash` and `PWD` |
| Text | UTF-8, in the locale `C.UTF-8`. There is no other one |
| `/bin/sh` | `bash`, which then follows POSIX more closely |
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

## Limits

| | |
|---|---|
| Descriptors of a program | 256, of which at most 64 lead to the same server |
| Programs in a session | 64, or fewer if the [pot](copies.md#the-pot) has no room for more |
| Words and environment for `exec` | 256 KiB together |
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
