# Tests of the C library from outside

These programs in C check whether [Unix programs](../../../docs/spec/unix.md) find in Hyle what POSIX and [the list of functions](../../../docs/spec/unix-functions.md) promise. Whoever wrote them has read only these pages and the standard, and not the code below the library.

Each file is one program, and needs only `check.h` from here. A program prints a line `FAIL file:line what, errno N` for each failure, and at its end `ok NAME COUNT` or `FAILED NAME BAD of COUNT`, with the exit code 0 or 1.

**They run on Linux too,** where all have to pass. That shows that a test expects the right thing. `uname` decides about the few checks that hold only in Hyle. Compile them like this:

```sh
gcc -std=gnu17 -Wall -Wextra -O2 -o files files.c
```

With a `musl` that nobody has changed, add `-DPLAIN_MUSL`, because it lacks a few functions.

| Program | Checks |
|---|---|
| `files` | Opening, reading, writing, positions, sizes, times, rights, removing, and `FILE` on top. Everything runs twice: in `/tmp`, and in the current folder, which is on the disk |
| `folders` | Folders, their lists, links, `rename`, functions with `at` in their name, `nftw`, `glob`, `realpath`, `statvfs`. Also twice |
| `descriptors` | `dup`, `fcntl`, shared positions after `dup` and `fork`, `O_NONBLOCK`, and the limit of descriptors |
| `pipes` | Order, the end, waiting, `SIGPIPE`, 300,000 bytes in both directions, full pipes, and writes that nobody splits |
| `poll` | `poll`, `ppoll`, `select`, `pselect`: what is ready, timeouts, signals, 25 pipes at once |
| `processes` | `fork`, all kinds of `wait`, exit codes, ends by signals and faults, `abort`, `atexit`, groups |
| `exec` | `exec` in all forms, scripts, what a new program keeps, `posix_spawn` with actions and attributes. With `/bin/sh` also `system` and `popen` |
| `signals` | Handlers, blocked and waiting signals, `sigsuspend`, `sigwait`, `EINTR` and `SA_RESTART`, alarms, jumps, `sigaltstack` |
| `clocks` | The clocks, pauses, `TZ`, `getdate` |
| `memory` | `mmap`, `munmap`, `mprotect`, files in memory, large amounts, the stack |
| `terminal` | Names, size, settings, reading without lines, the group in front. Skipped if descriptor 0 is no terminal. **Nobody should press a key meanwhile** |
| `limits` | Users, `passwd` and `group`, `sysconf`, `getrlimit`, priorities, `umask` |
| `system` | `uname`, the files in `/dev`, random numbers, `syslog`, `fmtmsg`, `wordexp` |
| `rest` | `ftok`, `dlopen`, locks and semaphores of one Thread, `pthread_atfork`, addresses of the network |
| `differences` | Everything that the pages call "Different" or "Missing". Does nothing outside of Hyle |

The programs make a folder of their own in `/tmp`, and `files` and `folders` also one in the current folder. They remove it at the end. `exec` and `differences` start themselves again, by the path in `argv[0]`, or as `/usr/bin/NAME` if that has no `/`.

## Not tested

| What | Why |
|---|---|
| Keys that somebody types: lines, Ctrl+C, Ctrl+\, Ctrl+D | A program cannot press keys, and Hyle has no `posix_openpt` |
| `EIO` after the end of a server, `EBUSY` on a stick, a disk that fails | The tests cannot cause it |
| `ENFILE` with 128 pipes in Hyle | It would disturb other programs |
| `fork` after the number 2^31 − 1 | It would take too long |
| The mark for untrusted programs, and the pot | A program cannot see them. Only their effects are tested: `ENOMEM` or `EAGAIN` |
| `clock_settime` that works, `setuid` to other users | Nobody may do that |
| What `syslog` writes | A program cannot read the log. The test only calls it |
| `O_SYNC`, `fsync` after a power cut | Nothing shows it to a running program |
| `psignal`, `psiginfo`, `sigfillset`, `sigdelset`, `FD_CLR`, `dlclose` | They ask nobody |
| `tmpnam` | The compiler of Linux warns of it. `mkstemp`, `mkdtemp` and `tmpfile` are tested |
| `grantpt`, `unlockpt`, `ptsname`, `ptsname_r` | Nobody can have a descriptor for them |
| `posix_devctl`, `dbm_open` and its relatives, `posix_mem_offset`, `posix_typed_mem_open` | They are not declared, so a test with them cannot be compiled |
| Locks between programs or after the end of their owner, cancelling, a second Thread, sockets | They come with M17 |
| Functions that the library does alone, such as `strlen`, `qsort` and `printf` with all its forms | `musl` has tests of its own |
