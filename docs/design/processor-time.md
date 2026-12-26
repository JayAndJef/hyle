# Design: processor time

This page says how the kernel does what [Processor time](../spec/processor-time.md) specifies: how it counts, and how it finds the Thread that runs next in a bounded number of steps.

| File in `kcore` | Holds |
|---|---|
| `share.rs` | The 64 shares: amounts, what is left, the period. It knows no Threads. Also the calls of `Core` for shares |
| `queue.rs` | The [queues](threads.md#queues) of rings and tickets. It knows no times |
| `request.rs` | Which client pays for a server, and until when |
| `thread.rs` | Who runs, and when time is taken |

## Counting

The kernel keeps for each share its amount, what it has left, what its Threads have used and how often it was set. All times are in ticks of the [clock](threads.md#the-clock). One word has a bit for each share that has time left.

**A Thread names its share by the number and by how often it had been set.** Both are in one word: 64 times the count, plus the number. `set_share` counts one up, so all Threads that had the share lose it at once, without a search. The kernel reads the word through `Shares::right`, which returns no share if the count is old. The count starts at 1, so the word 0 names no share. It would take 2^58 calls until a count comes twice.

**Periods** are counted from boot. If the kernel has slept through some of them, it goes to the current one in a single step.

At each entry, `Scheduler::advance` works in this order:

1. The current Thread pays, at least 1 tick. The time is taken from its turn and from the share that stands for it. What the share does not have any more is free, but counts as used.
2. If the share that stands for the current Thread has nothing left, or if none stands for it, the kernel [decides again](#requests) who pays.
3. If a share is used up, up to 64 [servers move](#when-a-share-is-used-up).
4. If the period is over, the next one begins, and each share has its whole amount again.

`Scheduler::deadline` is the first of three moments: the turn ends, the share that pays has nothing left, or the period ends. The last one counts only if any share has an amount. So without shares, the timer is set as if there were none. While servers are left to move, the deadline is at most 50 microseconds away.

## Finding the next Thread

**Each share has rings of its own in every queue.** So a share that is used up, or gets its next amount, moves nobody: the kernel only looks at other rings. These are the 129 groups:

| Group | Threads |
|---|---|
| 0 to 63 | Those that the share with this number pays for because it is their own |
| 64 to 127 | [Servers](../spec/processor-time.md#requests) that work for a client with this share, whose number is 64 less |
| 128 | Those for which no share stands |

The word with the bits for shares that have time left is at the same time the mask for the first 64 groups, and also for the next 64. So for each priority, three times `marks & mask` gives the rings with covered Threads. Of the first Threads of these rings, the one with the lowest ticket runs. The kernel looks through all 64 priorities at most twice: first only at covered Threads, and if there is none, at all.

**The kernel needs 64 KiB for the first Threads of the rings:** 64 priorities, 128 groups and 8 bytes. Boot takes them from the free RAM. The ring heads of the last group are in the kernel's own data, so Threads can run before that.

## Setting a share

A Ready Thread that loses its share is in the wrong ring. `set_share` moves these Threads one after the other, from the first to the last, to the backs of their queues. That is one step of a [long call](capabilities.md#stopping-halfway) for each. The share has the amount 0 until the last one is moved, and only then gets its amount.

Before these, the call moves the servers for which the share pays as that of their client. They go [to the front](#when-a-share-is-used-up), and each is one step too.

Each run of the call counts the share as set once more. So if somebody uses the share between two runs, that Thread loses it as well. Such a Thread is Ready, Running or waits, and only a Ready one has to be moved.

**Example:** share 9 has two Ready Threads A and B with priority 7, and `set_share` may take one step per run.

| After | Share 9 | Ring of share 9 | Ring of nobody |
|---|---|---|---|
| Before the call | Amount 500, set 1 time | A, B | C |
| The first run | Amount 0, set 2 times | B | C, A |
| The second run | Amount 300, 30 ms left, set 3 times | | C, A, B |

## Requests

A server and the Reply of its request name each other. These words are in the server:

| Byte of the Thread | Holds while it works on a request, and 0 otherwise |
|---|---|
| 568 | The share of the client, stored like its own. 0 if the client uses none |
| 576 | The Reply, plus 1. Byte 56 of the Reply holds the server, plus 1 |
| 584 | Its place in the chain of this client, from 1 to 8 |
| 592 | 1 while it pays for itself, although it has a client |

**The client itself is not stored.** It is as many callers above the server as the place says. Only its share matters, and that is noted when the chain begins.

| Function in `request.rs` | Does | Is called |
|---|---|---|
| `begin` | Connects the server and the Reply. Takes over the client of the caller and the next place, or makes the caller the client | In `pass`, when a message with a Reply arrives |
| `end` | Forgets the request, and gives everybody further down a new client | In `leave_wait`, for the server of a Thread that awaited an answer. In `stop`, for the Thread itself. In `receive`, after all checks |
| `decide` | Lets the client pay if its share has time left, otherwise the server | In `begin`, in `make_ready`, in `advance` as above, and after `end` for the last one of a chain |

`leave_wait` is the only way out of any wait. So a request ends in all cases in which nobody awaits the answer any more: an answer, the end of the Reply or the Endpoint, and `stop` or the end of the caller. A Thread that begins to wait leaves the processor through `pause` and not through `stop`, because it goes on with its request.

**A fault can stop a server** without `stop`: when the handler refuses, or when the Reply for the handler dies. Those two places call `stop` afterwards for this reason.

**Example:** A calls B, B calls C, and C calls D. Each has a share with its own letter. Then somebody stops A.

| | B | C | D, which runs |
|---|---|---|---|
| Before: share and place | a, 1 | a, 2 | a, 3 |
| After | None | b, 1 | b, 2 |

`end` clears the words of B. B awaits an answer, so `end` follows its Reply to C, and from there to D. It stops at a server in place 1, because that one had the Thread above it as its client already. The places 2 to 8 are left, so these are at most 7 steps. Only the last server of a chain can be Ready or Running, so at most one changes its ring.

## When a share is used up

Nobody can look for all servers of a client in one step. That is why they have rings of their own, and why the kernel moves at most 64 at each entry. It takes the last one in the queue of the highest priority, lets it pay for itself, and puts it at the front. Then it takes the one that is the last now. So all have the same order at the end, also if this takes several entries.

A server that has not moved yet is not covered, even if it uses a share with time left itself. If nobody is covered, the kernel can choose such a server to run. It pays for itself from then on.

## What the checks see

`check_all` compares each Ready Thread with its ring, its ticket and its share, and each mark with what it stands for (rules 27 and 28). It also compares each server with the Reply and the caller of its request (rule 29). Two statements hold only while a program runs: that the current period is the right one, and that nobody better waits. `check_running` checks these. Tests call it after `schedule`.
