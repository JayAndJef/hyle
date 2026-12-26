# Processor time

Without a limit, one program with a high priority that never stops would freeze the computer. So the first program can divide the processor's time into **shares.** The kernel counts how much of its share a Thread has used. Who gets how much is not decided here, but by the programs that hand out the shares.

**Not done:**

- The kernel does not check that all amounts together are at most the whole time. If they are more, nobody can rely on theirs. A few thousandths should stay free, because the kernel needs some time for itself.
- Spare time is not divided by share. It goes by priority, and within a priority from Thread to Thread. So a program with 100 Threads gets more of it than one with a single Thread.
- A server takes requests in the order in which they come. If 100 Threads of one program wait at a server, the next client waits until all of them are served, whatever share it has. If the share of that program is used up, the server pays for this work, and needs *work ÷ its amount* periods. For 500 ms of work and an amount of 200, that is 25 periods, or 2.5 s, if no time is spare.
- Whoever sends to a server with `send`, or signals it, does not pay for what the server does then. The Write right allows both `send` and `call`, so a server cannot keep its clients from it.
- So one program can use up the own share of a server in every period. The other clients of that server then wait longer, usually less than a period. Nobody else notices.

## Shares

A share is a number from 0 to 63. It has an **amount,** in thousandths of the processor's time. A Thread uses at most one share, and any number of Threads can use the same one.

Time is divided into **periods** of 100 ms, the same for all shares. They begin at boot and go on while the processor sleeps. The kernel keeps for each share how much time it has **left:**

- When a period begins, each share has its whole amount left. An amount of 200 stands for 20 ms here. What was not used before is lost.
- While a Thread is [covered](#who-runs), its time is taken from the share that covers it, until nothing is left.
- All other time is **spare time.** It is free.

**Permission.** Shares are a [capability without an object](devices.md#permissions-without-an-object), like Interrupts and Ports. It names a range of share numbers. `narrow` makes one for a smaller range.

- `set_share` gives a share its amount and starts it afresh: it has the whole amount left, and has used no time. **All Threads that used this number before lose it.** So whoever hands a number out again need not look for them.
- `use_share` lets a Thread use a share.
- `time_used` returns how much time the Threads have run that a share stands for, since `set_share` and in nanoseconds. It counts spare time too.

**Whoever has Shares for a number decides its amount,** also 1,000 thousandths. So a program should get them only if it may decide that, and never to use a share.

At the start, all shares have the amount 0, and no Thread uses one. **A share with the amount 0 covers nobody,** also no requests.

`start` gives a Stopped Thread without a share the caller's own one, and not that of a client for which the caller works. So a program shares its time with all Threads that it makes, and needs no Shares for that. A server that starts Threads for others should call `use_share` before.

## Who runs

A Thread is **covered** if the share that stands for it has time left. That is its own share, or that of a client if the Thread works on a [request](#requests).

**The kernel runs a covered Thread if there is one that is Ready or Running.** Only if there is none, it runs one of the others. Among those that it can choose from, the [priority](threads.md#priorities) decides, and then the place in the queue. So a priority counts fully as long as a program stays within its share. After that, the program runs in the time that nobody with some share left wants.

- There is one queue for each priority. A share that is used up, or gets its next amount, does not change the place of its Threads in it. The kernel only passes over those that are not covered.
- The Running Thread goes on until its turn ends, unless a Ready one is **better.** A covered Thread is better than one that is not. If both are covered, or neither is, the one with the higher priority is better.
- A Thread that is displaced goes to the front of its queue and keeps the rest of its turn. If its turn ends at the same moment as its share, it goes to the back with a new turn.

If no covered Thread is Ready, a Thread can use all of the time, however small its share is.

## Who pays

The time of a Thread includes that of the kernel for its calls and for interrupts that arrive meanwhile, as for [turns](threads.md#priorities). Nobody pays while the processor sleeps.

Whenever the kernel is entered, it first takes the time that has passed, but at least one tick of its clock, then looks at the limits, and only then begins a new period.

### Requests

A server works for its clients. If its own share paid for that, one client that asks all the time could use up the share of a server that all need. So **the client pays:**

1. When a Thread receives a message from a `call`, it **works on this request.** If the caller works on a request itself, both have the same **client,** also if the caller pays for itself at the moment. The share of the client is noted when the first message of the chain arrives, and all its servers have the same one, also if the client gets another share meanwhile. The caller is the client, with its own share, if it works on no request, if no share was noted because that client used none, or if the noted share has lost its users by `set_share`. A client has at most 8 servers in a chain. For a ninth one, the eighth one is the client.
2. The request ends when the caller stops waiting for the answer: when somebody answers, when somebody stops the caller or the server, or when the kernel ends the wait because the Reply or the Endpoint has died. It also ends when the server calls `recv` or `reply_recv` again, if the checks of that call succeed. From then on, the server pays for itself. If the server is Ready at that moment, it goes to the front of its queue, like a Thread that stops waiting. If the caller is woken too, it goes in front of the server.
   **If the server itself waits for the answer of another one then,** it is the client from now on: for that one, and for all further down that had the same client. If it uses no share, they pay for themselves. Where it was the client already, nothing changes. So nobody pays for a server any more after getting the answer. The last one of them can be Running or Ready. Then it is decided at once who pays for it, and a Ready one goes to the front of its queue.
3. If the client's share is used up, every server for which it pays at that moment and that is Running or Ready pays for itself from then on. The Ready ones go to the front of their queues, in the order that they had. The kernel moves 64 of them each time it is entered, or all if there are fewer. It begins with the highest priority, and there with the last one in the queue. Until it has moved all, it looks again after at most 50 microseconds, whatever runs. Those that are still left when the next period begins stay with the client.
4. Whenever a server receives a request, and whenever it stops waiting for something in the middle of one, this is decided again: the client pays if its share has time left at that moment, and otherwise the server pays for itself. It is also decided again whenever the kernel is entered and finds that a running server pays for itself, but has no share or one with nothing left. So it goes on with the client's share if that has got its next amount. A server with a share of its own can always go on, although slowly if that is small. Without one, it can wait for ever if the others use up all of the time.

| Case | What happens |
|---|---|
| A message about a [fault](messages.md#faults) | As for `call`: the Thread with the fault waits for the handler |
| The receiver has passed no Reply | The caller gets `NoReply` at once. So there is no request, and the receiver pays for itself |
| A message from `send`, a signal or an interrupt | The same. Nobody waits for the receiver |
| A server keeps the Reply, and answers later | It pays for itself from its next `recv` on |
| A server gives the Reply to another Thread | The one that has received the message goes on working on it. The other one pays for itself |
| The client uses no share | The server pays for itself |
| Somebody uses `set_share` for the client's share | The same, from then on |

**What a hostile server can do:** use up the share of a client that waits for it, in every period until the client has an answer. A client that does not trust a server should ask it with a Thread that has a small share.

**What a hostile client can do:** let servers pay for requests themselves, by using up its share first, or by stopping the Thread that has asked. That can take the whole share of a server in every period, but not more. So a server with many clients should have an amount that is enough to finish some requests. **It should also have a share for itself alone.** If two servers use the same one, the first can use it up in every period, and the second then never finishes a request that it pays for itself. A server with the amount 20 needs 5 s for 100 ms of work if no time is spare.

## Limits

| What | Limit |
|---|---|
| Shares | 64, with the numbers 0 to 63 |
| Amount | 0 to 1,000 thousandths |
| Period | 100 ms |
| Servers in a chain that one client pays for | 8 |

The kernel looks at the time whenever it is entered, and sets the timer to the next moment at which something changes. So each limit can be passed by the time of one step of the kernel.

**What a share can count on,** if all amounts together are at most 1,000: a share of which one Thread is always Ready or Running gets its whole amount in each period, whatever all others do. This does not hold for a period in which somebody uses `set_share`, because that share gets its whole amount once more. A Thread that waits for a server cannot count on that, because it depends on when the server answers.

## Example

Terminal 1 has share 1 and terminal 2 has share 2, both with the amount 200. All tools have priority 20. In terminal 1, 100 programs compute without end, and in terminal 2 only one. Nothing else runs.

| Time in the period | What happens | Left of share 1 | Left of share 2 |
|---|---|---|---|
| 0 ms | All 101 programs are covered, and take turns of 10 ms. The one of terminal 2 happens to be the first | 20 ms | 20 ms |
| 10 ms | Two programs of terminal 1 run, one after the other | 20 ms | 10 ms |
| 30 ms | Share 1 is used up. Only the program of terminal 2 is covered, so it runs | 0 | 10 ms |
| 40 ms | Nobody is covered. All 101 take turns in the spare time, which is free | 0 | 0 |
| 100 ms | The next period begins | 20 ms | 20 ms |

If the program of terminal 2 is the last in the queue instead, it still gets its 20 ms, from 20 to 40 ms. So terminal 2 has at least 20 % of the processor, however many programs compute in terminal 1.

Now a program in terminal 1 prints a line, at 50 ms. It calls the server `terminal`, which has share 3 and priority 50:

| Step | Covered by | Left of share 1 |
|---|---|---|
| The program prepares the text | Nobody. This is spare time | 0 |
| `terminal` receives the message and draws, for 2 ms | Share 3, because nothing is left of share 1 | 0 |
| `terminal` answers and waits for the next message | Share 3 | 0 |
| The program goes on | Nobody | 0 |
| The next period begins | Share 1 | 20 ms |
| The program prints another line, and `terminal` draws for 2 ms | Share 1 | 18 ms |
