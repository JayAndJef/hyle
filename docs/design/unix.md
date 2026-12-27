# Design: from a C program to the servers

A Unix program calls functions such as `read` and `fork`, and Hyle's kernel knows none of them. This page follows such a call through the C library and the layer below it. [Unix programs](../spec/unix.md) says what a program can rely on, and [Copies of programs](../spec/copies.md) what the root program does for it.

**Known limits:**

- **Starting programs is slow:** 10 to 18 ms for each one, and about 6 ms for a copy of `bash`. [What it costs](#what-it-costs) shows where the time goes.
- **A copy shares no memory with its original,** not even the code. A copy of `bash` counts about 3 MB.
- **All Threads of a program would use the same layer,** and it has no lock yet. Several of them come with M17.
- No test runs the [functions in assembly](#fork-returns-twice) outside of Hyle.

## The parts

An arrow means "calls". Everything but the last box is one program:

```mermaid
flowchart LR
    program["The program, such as bash"] --> musl["musl"]
    musl --> start["start"]
    start --> layer["layer: call"]
    layer --> parts["files, io, programs, signals, ..."]
    parts --> servers["The servers"]
```

`musl` was written for Linux. Where it would use the instruction `syscall`, a patch in `ports/musl` lets it call the function `__hyle_syscall` of the layer. It gets the same number and the same up to 6 words as Linux.

| Module of `user/unix` | Does |
|---|---|
| `start` | The first instruction, `__hyle_syscall`, and all assembly code |
| `layer` | The loop that tries, waits and tries again |
| `caller` | Reads and writes the memory that the program names. All other modules use it for that |
| `table` | [Descriptors](../spec/unix.md#descriptors-and-files), and what they lead to |
| `path`, `files` | Paths, links, folders, `stat` |
| `io` | `read`, `write`, `poll`, `pipe` |
| `programs` | `fork`, `exec`, `posix_spawn`, `wait` |
| `signals`, `sending` | Which signals wait or are blocked, and handlers |
| `memory`, `pages` | `mmap`, and which addresses it uses |
| `terminal`, `time`, `system` | `termios`, clocks and alarms, `uname` and the rest |

`cargo xtask unix` makes one object file of all this. It takes the place of `crt1.o`, the file with the start of a program on Linux. So `gcc` and `tcc` link it into every program by themselves.

## Try, wait, try again

**No request here waits at a server.** Each one is a function that returns a `Step`: done, or not yet. `layer::call` does the rest:

1. It tries. If that is enough, it returns the answer.
2. Otherwise it looks for signals, and runs their handlers. If a handler was set up without `SA_RESTART`, most requests end with `EINTR`.
3. It waits for the one Notification of the program. Streams, ended programs, signals and the alarm all signal there.
4. It tries again. What has signalled is not known, so nothing may rely on it.

Three rules came from real mistakes. The first two made `bash` wait for ever, but only in some runs:

| Rule | Without it |
|---|---|
| **Whoever looks at the Notification uses up its signal,** also that of a server. So `call` tries again if step 2 has found one, and does not wait | A pipe has got room, the signal for that is used up in step 2, and nobody signals again |
| **`wait` runs handlers before it fetches a result,** and never afterwards | A handler of `bash` jumps away with `longjmp`, and the result is lost for good |
| **An open folder is remembered without `..`** | `rm -r` opens `a/b/..`, removes `b`, and does not find what it has open |

## `fork` returns twice

The copy has the same memory as the original, but its registers are empty at first. The picture shows who does what:

```mermaid
sequenceDiagram
    participant O as Original
    participant R as root
    participant S as Servers
    participant C as Copy
    O->>O: stores its registers in its memory
    O->>R: copy, until all is there
    O->>S: admit the copy to streams and folder
    O->>R: begin
    R->>C: runs at begin_copy
    C->>C: loads the registers
    C->>S: connects again
```

- **Both return from the same call:** the original with the number of the copy, and the copy with 0.
- **Nothing may change the memory during the copy.** A part that is copied later would not fit to one before it. So the layer allocates nothing meanwhile, and nobody may hold a borrow of it: in the copy, that borrow would never end.
- **Permissions are not in the memory.** The copy has [no capabilities of the original](../spec/copies.md), so it asks each server again. That is why the original has to admit it first.

`exec` goes the other way round. The layer makes a new program from the file and gives it a start page. Then the root program puts its memory in the place of the old one, which keeps its number, its streams and its children. Until that last step, an error leaves the old program as it was.

`posix_spawn` makes the new program directly, without a copy. `make` uses it, and `bash` does not.

## What it costs

Measured in a virtual computer with Zen 4, with loops in `bash` of 200 rounds and in C of 50 rounds:

| For each | Hyle | Linux on the same computer |
|---|---|---|
| Subshell of `bash`: `(:)` | 6 ms | 0.7 ms |
| `sed --version` | 10 ms | 1.3 ms |
| `true` from `coreutils`, a file of 2.1 MB | 17 ms | 1.1 ms |
| `echo a`, sent to `cat` | 25 ms | 1.2 ms |
| Reading 2 MiB of a file | 0.2 ms | not measured |

**The time goes into looking after each Page, and not into copying.** Copying 4 KiB takes 0.07 µs. But `fork` needs about 8 µs for each Page, because the root program maps both Pages for itself, copies, and removes them again. The first use of a new Page takes about 10 µs: the program stops, the kernel tells the root program, and that makes the Page. When `exec` reads a file of 2 MB, that happens 525 times.

**Copies could share the code,** as on Linux. It is left out, because it would touch [how the root program counts memory](root.md), which decides whose memory is whose. It would also help only `fork`. Making several Pages at the first use of one would help everybody, and is the better first step.
