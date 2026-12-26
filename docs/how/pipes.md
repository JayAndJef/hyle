# Streams and pipes

A **stream** is a row of bytes that a program reads or writes in pieces: a file, a terminal or a pipe. `files`, the terminals and `pipes` all understand the same requests `read` and `write`. So a program can print without knowing where its text goes.

For `ls | cat`, the shell connects the two programs with a **pipe:** 65,536 bytes of memory in the server `pipes`. In the picture, follow the text from left to right. The arrows show where bytes go, and each one is a request to a server.

```mermaid
flowchart LR
    ls["ls<br/>program 31"] -->|"write to<br/>stream 2"| pipe
    subgraph pipes["The server pipes"]
        pipe[("The pipe<br/>65,536 bytes")]
    end
    pipe -->|"read from<br/>stream 1"| cat["cat<br/>program 32"]
    cat -->|"write to<br/>stream 2"| terminal["terminal/1"]
```

**A stream has a number, and only the server and the number together name it.** Stream 2 of `pipes` is the writing end of this pipe. Stream 2 of `terminal/1` is something else: what goes there appears on the screen.

## Step by step

| Step | Who | What happens |
|---|---|---|
| 1 | Shell | Asks `pipes` for a new pipe: stream 1 for reading, stream 2 for writing |
| 2 | Shell | Starts `ls`, with stream 2 as `stdout`. Then it gives up stream 2 itself |
| 3 | Shell | Starts `cat`, with stream 1 as `stdin`. Then it gives up stream 1 |
| 4 | `cat` | Asks for bytes. The pipe is empty, so it sleeps |
| 5 | `ls` | Writes `a.txt` and a new line, 6 bytes. `cat` wakes up with them, and prints them |
| 6 | `ls` | Ends. Nobody can write any more, so the next `read` of `cat` returns 0, "the end" |

**Why the shell gives up its ends:** the end comes only when nobody is left who could write. If the shell still counted as a writer, `cat` would wait for ever. On Linux, you have to close the ends of a pipe after `fork` for the same reason.

If `ls` is too fast, the pipe gets full. Then `write` waits until `cat` has read something. If `cat` ends first, `ls` ends too, at its next `write`, as with `SIGPIPE` on Linux.

## One server for all pipes

**A pipe is not a program.** It is an entry in a list of `pipes`, with 16 Pages of memory. The server can have 128 of them.

| | One server for all | One server for each pipe |
|---|---|---|
| Memory for one more pipe | 16 Pages | 16 Pages, and at least 80 for a program |
| What a new `\|` needs | One request | Starting a program |
| If it crashes | All pipes are gone, and [`init`](../spec/init.md#when-a-program-ends) starts the shells again | One pipe is gone |

One server is enough, because it never waits for one client. If `cat` has to wait, `pipes` keeps its request and serves the next one. The terminals are different: there are always four, and a crash of one should not hurt the others. So each is a program of its own.

## Exact pages

- [Streams](../spec/streams.md) has the requests that all three kinds of servers share.
- [Pipes](../spec/pipes.md) says when who waits, and has this example with all requests.
- [Design: pipes](../design/pipes.md) shows the inside of the server.
