# Copies of programs

A Unix program starts others by copying itself (`fork`), and by loading another file into itself (`exec`). It also sends signals. This page says what the [process server](process-server.md) offers for that. It belongs to protocol 2, from version 10 on.

Programs written for Hyle need none of this: they use [`create`](process-server.md#create). [Unix programs](unix.md) says how the C library makes the functions of POSIX out of these requests.

**Not done:** sharing memory between original and copy until one of them writes, copying a program with several Threads, stopping a program for a while, and running a handler for a signal while the program only computes.

## The permission

A program can use `copy`, `become`, `create_here`, `handle` and `set_group` only with the permission **`copies`.** `init` has it. Whoever has it can pass it on with [`allow_copies`](#allow_copies), and a copy has it from the start. The [shell](shell.md) gives it to files that carry the mark of the Unix library.

So our own servers and tools can never be copied, whatever they ask for.

**Some programs cannot be copied or replaced at all,** even with the permission: `init`, every program that has got ports, an interrupt, device memory, a device or a [share](process-server.md#processor-time) of the processor's time from `init`, and every program that has [offered](process-server.md#offer) a service. The page calls them **fixed** below.

## The pot

Every program belongs to a **pot.** All programs in a pot share one [limit](memory-server.md#the-limit).

- A program from [`create`](process-server.md#create) begins a new pot, and is its **first program.** Its limit is that of the pot, and counts for its creator, as ever.
- A program from [`copy`](#copy) or [`create_here`](#create_here) joins the pot of the caller. Nothing is set aside for it.

**What counts for a pot** is the sum of what counts for each program in it: its Pages and PageTables, 80 for the program itself, and the limits of the programs that it has started with `create`. A program that is Ending counts at least 80, and one that is Ended counts 80, until its creator has asked for the result or until nobody can ask any more. So the sum never exceeds the limit.

`map` and all other requests that fail with `LimitReached` compare this sum with the limit. So one program of a pot can use what the others leave, and also use up everything. [`usage`](memory-server.md#usage) returns the sum and the limit of the pot, and in word 3 only what counts for programs from `create`. [`next_program`](process-server.md#next_program) returns what counts for the one program.

**A pot has at most 64 programs,** in all states. So a program that copies itself without end soon stops, and leaves room at the servers for the other terminals.

**The first program is always there** as long as another one in its pot is, because all others are in its [family](process-server.md#the-life-of-a-program). A program that is alone in its pot notices nothing of all this.

**Example:** the shell (20) starts `bash` (31) with a limit of 16,384 Pages. `bash` has 500 Pages of memory in use, and copies itself.

| Step | Counts for the pot of 31 | Counts for 20 |
|---|---|---|
| Before | 580 | 16,384 |
| 31 makes the copy 32 | 1,160 | 16,384 |
| 32 ends | 660, until 31 has asked for its result | 16,384 |
| 31 asks | 580 | 16,384 |

PageTables are left out here.

## What a copy is

A copy is a new program with a number of its own. Its creator is the original. **It has the same contents in its memory at the same addresses, but its own Pages:** neither sees what the other one writes later.

| Part | In the copy |
|---|---|
| Ranges of its own memory, and the stack | Copied, with the same access. A Page that was never used is not used in the copy either |
| Ranges that another program shares with the original, such as buffers | Missing. Using such an address ends the copy, like every other one outside its ranges |
| What the original shares with others | Copied like the rest, and shared with nobody |
| Names that it may connect to or offer | The same |
| `copies`, the mark as [untrusted](untrusted-programs.md), the priority, the kind of its Thread, its name for people | The same |
| Its [group](#groups), and which signals it [handles](#signals) | The same |
| Signals that wait | None from before the first `copy`. Those that come later [wait](#signals) |
| Slots | Only slot 1, as in every new program |
| Programs that the original has created | They stay those of the original |
| `inspect` | Missing |
| Files and streams at servers | Nothing, until the original [admits](streams.md#admitting-a-program) it |

**So a copy never has a permission that its original lacks.**

## What `become` does

The caller makes a new program in its own pot with [`create_here`](#create_here), and fills it. Then `become` puts the contents of the new one in the place of the caller. The number of the new one names nothing afterwards.

| Part | After `become` |
|---|---|
| Memory, slots, registers, the kind of its Thread | Those of the new program |
| Its name for people | That of the new program, if it has one |
| The mark as untrusted | It has the mark if the caller or the new program had it. **So it can only be added,** also to [what it has prepared](#the-mark-of-new-programs) |
| Number, creator, pot, group, priority | Those of the caller |
| Programs that the caller has created, and results that wait | They stay |
| Names, `copies`, `inspect` | Those of the caller. What the new program was allowed is forgotten |
| Files and streams at servers | They stay, because servers know the caller by its number |
| Signals that wait | They stay, if the new one [handles](#signals) them. Otherwise the program ends by the lowest one. Those that wait at the new program are lost |
| Connections to servers | Gone. The program connects again. Until then, it is no client of anybody |
| Capabilities with its number, also those that it has lent to others | Taken back. A request that was under way already still counts for the program |
| Its shares for others, its objects from [`make`](process-server.md#make), `listen`, and what it [watches](process-server.md#watch) | Gone |
| Buffers at servers | They stay at the server. The program can ask for them again, and finds the old contents in them. **Whoever does not want that fills them with zeros before.** The Unix library does |
| What others share with it | It is not mapped any more, and can be mapped again |
| Streams to which the number of the *new* program was admitted | Nobody can use them. The caller should not admit it, or call [`take_back`](streams.md#take_back) before |

If it fails, nothing has changed, and both programs are as before.

**It happens in steps:**

1. The Thread of the caller ends, and the number of the new program disappears.
2. The caller loses its connections, `listen` and what it watches, all at once. Until then, it is still a client of its servers. If a program that it watches ends before that, the new contents do not hear of it. Everything else that is "gone" in the table goes before the last step.
3. The root program frees the old memory, at most 256 Pages at a time, as for [a program that ends](process-server.md#how-a-program-ends). It counts until it is gone.
4. Only then does the new contents begin to run.

If a signal that waits ends the program instead, the number of the new one disappears too. Whoever [watches](process-server.md#watch) the new one hears of its end.

For all others, the program is Running all the time. [`next_program`](process-server.md#next_program) counts the old and the new memory for it, but if the program ends meanwhile, only the old one. [`memory`](process-server.md#memory) counts one program. [`is_untrusted`](process-server.md#is_untrusted) shows the mark from the first step on. Requests in its name, which another program can send with a borrowed capability, get `Gone` until the last step. `stop` ends it in between too, and so does a signal that is not in the new set.

### The mark of new programs

**A program that is New gets the mark at its `begin`, if its creator has it then.** The same goes for `become`. [`is_untrusted`](process-server.md#is_untrusted) shows it only from then on. Otherwise a trusted program could prepare a new one, become untrusted, and fill the new one afterwards. A program that has begun before its creator got the mark keeps running without it, because the creator cannot change it any more.

## Signals

A signal is a number from 1 to 64 that one program sends to another. The root program knows only two of them by their meaning: 9 and 17.

**A program says which signals it handles,** with [`handle`](#handle). A new program handles none, unless its creator says so, and a copy the same as its original.

| The signal | What happens |
|---|---|
| Is handled | It waits, and the program gets a signal at the Notification from [`listen`](process-server.md#listen). It fetches it with [`next_signal`](#next_signal). If the same number waits already, nothing is added, but the Notification is signalled again |
| Is not handled | The program [ends](process-server.md#how-a-program-ends), and its family with it. `how` is 3 + 256 × the number |
| Is 9 | The program always ends, whatever it handles |

So a program that only computes, or that hangs, can still be ended by every signal that it does not handle, and by 9.

**Signals for a program that is New wait** until its `begin`. If it does not handle one of them then, it ends by the lowest one, and never runs. The `begin` succeeds all the same, and the end is found like any other. Only 9 ends it at once. So no signal for a group gets lost while a copy is being made.

**The root program itself sends 17** to the creator when a program that it has created is Ended. **17 never ends a program,** whoever has sent it: if it is not handled, it is lost. That holds for `handle` and `become` too. The Notification of the creator is signalled in both cases. So a program that listens can wait for the end of its programs and for signals at the same time, and then ask with [`wait_now`](#wait_now).

**Who may send:** a program can send signals to

- all programs in its own pot, also itself
- all programs in a pot whose first program it has created

For all others the answer is `NotFound`, whether or not there is such a program. **Within a pot, an untrusted program can therefore end a trusted one.** Whoever starts a program outside of its trust and wants to be safe from it uses `create`, and not a copy.

### Groups

A program is in a **group,** which has the number of a program. A program from `create` or `create_here` begins in a group with its own number, and a copy in that of its original. Signals can go to all programs of a group at once. A Unix shell uses this to end all programs of one line.

**A program counts for its group in every state,** also when it is New or Ended, until its creator has asked for the result. So a shell can put the second program of a line into the group of the first one, also if that has ended already.

The group only has meaning together with the pot: two programs of different pots are never in the same group.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 57 | `0x2_0039` | [`allow_copies`](#allow_copies) | Lets a new program use this page |
| 58 | `0x2_003a` | [`create_here`](#create_here) | Makes an empty program in the caller's pot |
| 59 | `0x2_003b` | [`copy`](#copy) | Copies the caller |
| 60 | `0x2_003c` | [`become`](#become) | Replaces the caller by a new program |
| 61 | `0x2_003d` | [`wait_now`](#wait_now) | Like `wait`, without waiting |
| 62 | `0x2_003e` | [`handle`](#handle) | Says which signals a program handles |
| 63 | `0x2_003f` | [`send_signal`](#send_signal) | Sends a signal |
| 64 | `0x2_0040` | [`next_signal`](#next_signal) | Returns a signal that waits |
| 65 | `0x2_0041` | [`set_group`](#set_group) | Puts a program into a group |
| 66 | `0x2_0042` | [`group_of`](#group_of) | Returns the group and the pot of a program |

The rules at the start of [the operations of the process server](process-server.md#operations) hold here too. **A set of signals** is one word, in which bit `n` − 1 stands for signal `n`.

`wait_now` and `next_signal` need no permission, and neither do `send_signal` and `group_of`.

## allow_copies

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The new program gets the permission `copies`. Doing it twice changes nothing.

Errors, in order: the program is not one of the caller: `NotFound`. It is not new any more, or the caller does not have the permission: `NotAllowed`.

## create_here

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The priority | 0, or 1 for [AVX-512](threads.md#floating-point-and-vector-registers) | 0 | 0 |
| Answer | The number of the program | 0 | 0 | 0 |

The same as [`create`](process-server.md#create), but the program joins the caller's pot. It is New, and is filled and started in the same way, or used for `become`. It has no permissions until the caller gives them.

Errors, in order:

1. The priority is above 62: `InvalidArgument` with 1. Word 2 is above 1: 2.
2. The caller does not have `copies`, or is [fixed](#the-permission): `NotAllowed`. The priority is above its own: `NotAllowed`.
3. The computer has no AVX-512: `NotFound`.
4. There is no room for another program, or the pot has 64: `LimitReached`.
5. The pot has less than 80 Pages left, or there is not enough free RAM, as for `create`: `OutOfMemory`.

## copy

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 to begin a copy, or the number from the first answer | 0 to begin, or the address from the last answer | 0 | 0 |
| Answer | The number of the copy | The address from which to go on, or 0 if the copy is complete | 0 | 0 |

Each request copies at most 256 Pages in the order of their addresses. Those of the stack and new PageTables count too. The caller repeats it until word 2 is 0, and then uses [`begin`](process-server.md#begin). Until that, the copy is New. The first request makes the program, and need not copy anything yet. **A request that has copied something succeeds,** also if there is no room for the rest. The next one then fails.

**The caller must not change its ranges between two of these requests.** Otherwise the copy has some of the changes and lacks others, which harms nobody else. What it writes into its memory in between is in the copy if its Page had not been copied yet. The library stores the registers first, and then uses only parts of the stack that the copy does not need.

Errors, in order:

1. Word 1 is 0 and word 2 is not: `InvalidArgument` with 2.
2. The program is not one of the caller: `NotFound`. It is no copy, or it is complete: `NotAllowed`.
3. Word 2 is not the address from the last answer for this copy: `InvalidArgument` with 2.
4. The caller does not have `copies`, or is [fixed](#the-permission): `NotAllowed`.
5. There is no room for another program, or the pot has 64: `LimitReached`. The copy would have more than 128 ranges, which can only be if the caller has changed its own meanwhile: `LimitReached` too.
6. The pot would have more than its limit, or there is not enough free RAM: `OutOfMemory`. This differs from `create`, so that a program can tell memory from places.

If the first request fails, there is no copy. If a later one fails, the copy stays as it is, and the caller can try again or end it with `stop`. **For a copy that is not complete, only `copy`, `stop`, `handle` and `set_group` work.** All other requests that need a new program fail with `NotAllowed`. For a complete copy, all work as for every other new program.

## become

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The new program | The address of the first instruction | The argument | The set of signals that it handles |

[What it does](#what-become-does) is above. On success, there is no answer: the new program begins, with the registers of [every new program](process-server.md#what-a-program-starts-with). If another program has called with a borrowed capability, it gets `Gone`.

Errors, in order:

1. The address is not below `0x7000_0000_0000`: `InvalidArgument` with 2.
2. The program is not one of the caller: `NotFound`. It is not new any more, is a copy that is not complete, or is not in the caller's pot: `NotAllowed`.
3. The caller does not have `copies`, or is [fixed](#the-permission): `NotAllowed`. A program can become fixed between the two requests, by offering a service.

It never fails for lack of memory, because the new program has everything already. But until it succeeds, both count for the pot.

## wait_now

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program, or 0 for whichever ended first | 0, or 1 to keep the result | 0 | 0 |
| Answer | As for [`wait`](process-server.md#wait) | | | |

If `wait` would have to wait, the answer is the error [`NotYet`](protocol.md#errors). With 1 in word 2, the result stays, so that the next request finds it again.

Errors, in order: word 2 is above 1: `InvalidArgument` with 2. Those of `wait`. The program has not ended yet, or for 0, none of the caller's programs has: `NotYet`.

## handle

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | A set of signals | 0 for the caller, or a new program that the caller has created | 0 | 0 |
| Answer | The set from before | 0 | 0 | 0 |

The set replaces the one from before. Bit 8, for signal 9, is ignored here and in `become`, and is never set in an answer.

**If a signal waits at the caller that is not in the new set, the program ends by it,** by the lowest one if there are several, and gets no answer. Signal 17 is the exception: it is lost. At a new program, signals go on waiting until its `begin`.

Errors, in order: the caller does not have `copies`: `NotAllowed`. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.

## send_signal

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | A program, a group, or 0 | The signal, or 0 to send none | 0 for a program, 1 for a group, 2 for all in the caller's pot | 0 |
| Answer | How many programs it has found | 0 | 0 | 0 |

With 0 in word 2, nothing is sent. So a program can find out whether another one is there.

**For a group or a whole pot, the caller itself is left out.** If it belongs to the group, it sends the signal to itself afterwards. If it is alone there, the answer is 0 programs.

**It finds programs in every state.** One that is Ending or Ended ignores the signal. If a program sends itself a signal that it does not handle, it ends and gets no answer.

Errors, in order:

1. The signal is above 64: `InvalidArgument` with 2. Word 3 is above 2: 3. Word 3 is 2 and word 1 is not 0: 1.
2. There is no such program, or the caller [may not send](#signals) to it: `NotFound`. The same goes for a group in which nobody is, or nobody to whom the caller may send.

## next_signal

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | A set of signals, or 0 | 0 | 0 | 0 |
| Answer | The lowest signal of this set that waits, or 0 | The set of all others that wait | 0 | 0 |

The signal in word 1 waits no more. With 0 in the request, all stay. Signal 9 is never in an answer, because it ends a program at once. It has no errors.

## set_group

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program, or 0 for the caller | The group, or 0 for the number of the program | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Errors, in order:

1. The caller does not have `copies`: `NotAllowed`.
2. The program is neither the caller nor created by it, or it is Ending or Ended: `NotFound`.
3. It is not in the caller's pot, or it is the first program of the pot and the group is not its own number: `NotAllowed`.
4. The group is neither the number of the program nor one in which another program of the pot [counts](#groups): `NotAllowed`.

## group_of

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program, or 0 for the caller | 0 | 0 | 0 |
| Answer | Its group | The number of the first program of its pot | 0 | 0 |

Error: there is no such program, or the caller may not send signals to it: `NotFound`.

## Example

`bash` (31) runs `sed` from a file. It has the group 31, and its pot is its own. `terminal/1` has its stream 2.

| Step | Program | Request | Answer |
|---|---|---|---|
| 1 | 31 | `handle({2, 17})`, and `listen` with a Notification | Success |
| 2 | 31 | Stores its registers. `copy(0, 0)` | 32, and an address |
| 3 | 31 | `copy(32, address)` | 32, 0: the copy is complete |
| 4 | 31 | `admit(2, 32)` at `terminal/1`, `admit_to(32, …)` at `files`, `begin(32, …)` | Success |
| 5 | 32 | Loads the registers, and goes on behind `fork` with the result 0 | |
| 6 | 32 | `create_here(20, 0)`, and `fill` for each part of `sed` | 33 |
| 7 | 32 | Fills its buffers with zeros. `become(33, …, {17})` | None. Program 32 is `sed` now, and 33 names nothing |
| 8 | 20, the shell | Hears Ctrl+C. `send_signal(31, 2, 1)` | 2: both programs are in the group 31 |
| 9 | 32 | It does not handle signal 2, so it ends with `how` 515, which is 3 + 256 × 2 | |
| 10 | 31 | Hears a signal. `next_signal({2, 17})` | 2, and 17 still waits |
| 11 | 31 | `next_signal({2, 17})` | 17, and nothing waits |
| 12 | 31 | `wait_now(0, 0)` | 32, 515, 0 and 0 |
