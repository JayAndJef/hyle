# The process server

The process server starts programs, ends them, and connects them with each other. It is a part of the root program and speaks protocol 2, version 1.

What holds for all servers is in [The protocol for servers](protocol.md). The other part of the root program is [the memory server](memory-server.md).

**Not done:** several Threads in one program, copying a running program (`fork`), arguments and environment as text, and handing devices to a program.

## The life of a program

| State | Meaning | How it is left |
|---|---|---|
| New | [`create`](#create) has made it. It has memory, but does not run | `begin`, `stop`, or its creator ends |
| Running | `begin` has started it | It [ends](#how-a-program-ends) |
| Ended | Its memory is free again. Its number and its result are kept | Its creator has asked for the result with `wait` |

**The creator** of a program is the one that has called `create`. If the creator ends, its new programs end too. Its running and ended ones get `init` as their creator.

There can be 128 programs at once, in all three states together. `init` always waits for programs, so results do not pile up.

### What a program starts with

| Place | Holds |
|---|---|
| `rdi` | The argument of `begin` |
| `rsp` | The end of [the stack](memory-server.md#addresses), a multiple of 16 |
| All other registers | What `set_registers` of [the kernel](abi.md#the-first-program) puts there |
| Slot 1 | The Endpoint of the root program, for both of its protocols |
| Slots 2 to 255 | Nothing |

A program has no capability for its own Thread, CapTable, AddressSpace or Pages. So it can use its slots with `copy`, `move` and `delete`, but cannot make kernel objects or Threads.

### How a program ends

| `how` | What has happened | Word 3 of [`wait`](#wait) | Word 4 |
|---|---|---|---|
| 0 | It has called `exit` | Its code | 0 |
| 1 | Somebody has stopped it, or it never ran | 0 | 0 |
| 2 + 256 × fault | It has [crashed](threads.md#faults): `fault` is the processor's number. 14 is a [forbidden access](memory-server.md#the-memory-of-a-program) | For fault 14, the address that it wanted. Otherwise 0 | The address of the instruction |

In all three cases, the root program does the same, in this order:

1. It destroys the Thread, and takes back all capabilities that it has given to the program, with every copy.
2. It takes back the program's services and Endpoint. Whoever waits for an answer gets `Gone`.
3. It ends its shares, and frees its memory.
4. It tells everybody who has asked to [hear of it](#hearing-that-a-program-has-ended), and answers the creator if that one waits.

## Services

A service is a name under which clients find a server. There can be 64 at once. A program can offer several, and gets the requests for all of them at one Endpoint.

**Permissions:** a program can only connect to a name, or offer it, if its creator has [allowed](#allow) that. If not, the answer is `NotAllowed`, whether or not there is such a service.

- `init` may connect to everything and offer everything.
- Every program may offer names that start with its own number and `/`, such as `4/shell` for program 4.
- `programs` is no real service. Whoever may connect to it can use `create`. So a program that must not start others is not allowed this name. Nobody can offer it.

## Hearing that a program has ended

1. A program calls [`listen`](#listen) once, with a capability for a Notification.
2. It calls [`watch`](#watch) for each program of which it wants to hear.
3. After each signal, it calls [`next_gone`](#next_gone) until the answer is 0.

A server does this for its clients, and a client that waits for signals for its server. The creator can also use `wait`.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x2_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0x2_0010` | [`create`](#create) | Makes a new program |
| 17 | `0x2_0011` | [`fill`](#fill) | Copies memory into it |
| 18 | `0x2_0012` | [`allow`](#allow) | Lets it use or offer a service |
| 19 | `0x2_0013` | [`begin`](#begin) | Starts it |
| 20 | `0x2_0014` | [`exit`](#exit) | Ends the caller |
| 21 | `0x2_0015` | [`stop`](#stop) | Ends a program that the caller has created |
| 22 | `0x2_0016` | [`wait`](#wait) | Returns how a program has ended. **Waits** |
| 23 | `0x2_0017` | [`make`](#make) | Gives the caller a new kernel object |
| 24 | `0x2_0018` | [`offer`](#offer) | Registers a service |
| 25 | `0x2_0019` | [`connect`](#connect) | Finds a service |
| 26 | `0x2_001a` | [`connect_later`](#connect_later) | The same, but **waits** until the service exists |
| 27 | `0x2_001b` | [`listen`](#listen) | Says where the caller hears of ended programs |
| 28 | `0x2_001c` | [`watch`](#watch) | Asks to hear of one program |
| 29 | `0x2_001d` | [`next_gone`](#next_gone) | Returns one that has ended |
| 30 | `0x2_001e` | [`print`](#print) | Writes text to the serial port |

There is no `buffer`, and the protocol has no errors of its own. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The sections below list the other errors in the order in which they count. "0" for an answer means that all words are 0.

**Whose program:** `fill`, `allow`, `begin`, `stop` and `wait` name a program of the caller. If the caller is not its creator, the answer is `NotFound`, whether or not there is such a program.

## create

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The [limit](memory-server.md#the-limit) in Pages | The priority | 0, or 1 for [AVX-512](threads.md#floating-point-and-vector-registers) | 0 |
| Answer | The number of the program | 0 | 0 | 0 |

Errors, in order:

1. The limit is too small for an empty program, the priority is above 62, or word 3 is above 1: `InvalidArgument` with 1, 2 or 3.
2. The caller may not use `programs`: `NotAllowed`.
3. The limit or the priority is above the caller's own: `NotAllowed`.
4. The computer has no AVX-512: `NotFound`.
5. There are 128 programs: `LimitReached`.
6. There is not enough free RAM for an empty program: `OutOfMemory`.

The limit is no promise that so much RAM is free. The root program itself has the priority 63.

## fill

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | The address there | The address in the caller | `pages` + `access` × 2^32 |
| Answer | 0 | 0 | 0 | 0 |

Makes a [range](memory-server.md#the-memory-of-a-program) in a new program and copies `pages` Pages of the caller's memory into it. `access` is for the new program, and has the same meaning as for [`map`](memory-server.md#map).

Errors, in order:

1. An address or word 4 is not valid, by the rules of the memory server, but with 1 to 64 Pages: `InvalidArgument` with 2, 3 or 4.
2. The program is not one of the caller: `NotFound`. It has begun already: `NotAllowed`.
3. A Page of the caller lies in none of its ranges, or in one that another program shares with it: `NotFound`.
4. Something in the target range is in use: `AlreadyExists`.
5. The limit of the new program: `LimitReached`. Free RAM: `OutOfMemory`.

## allow

| | Word 1 | Words 2 to 4 |
|---|---|---|
| Request | The program + `what` × 2^48 | The name |
| Answer | 0 | 0 |

`what` is 1 to let the program connect, 2 to let it offer the name, or 3 for both. A second `allow` for the same name adds to the first.

Errors, in order:

1. `what` is not 1, 2 or 3: `InvalidArgument` with 1. The name is not valid: 2.
2. The program is not one of the caller: `NotFound`. It has begun already: `NotAllowed`.
3. The caller may not do this itself: `NotAllowed`. It may pass on connecting to a service that it may *offer*, too.
4. The program has 16 names already: `LimitReached`.

## begin

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | The address of the first instruction | The argument | 0 |
| Answer | 0 | 0 | 0 | 0 |

Errors, in order: the address is not below `0x7000_0000_0000`: `InvalidArgument` with 2. The program is not one of the caller: `NotFound`. It has begun already: `NotAllowed`.

If nothing can be executed at the address, the program begins and crashes at once.

## exit

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | A code that the caller chooses. 0 means success | 0 | 0 | 0 |

There is no answer, because the caller has ended.

## stop

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

If the program has ended already, nothing changes. Its result stays until `wait` has returned it.

Error: the program is not one of the caller: `NotFound`.

## wait

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program, or 0 for whichever ends first | 0 | 0 | 0 |
| Answer | The program | [`how`](#how-a-program-ends) | See there | See there |

If the program has ended already, or for 0 any program of the caller, the answer comes at once. For 0, the one that has ended first comes first. Afterwards, the number names nothing any more.

Error: the program is not one of the caller, or for 0 the caller has none: `NotFound`.

## make

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 2 for a Notification, 3 for a Reply | 0 | 0 | 0 |
| Answer, with a capability | 0 | 0 | 0 | 0 |

The capability has all rights and no badge, so the program can make copies with badges. The object lives until the program ends, also if the program deletes its capability.

Errors, in order: another number: `InvalidArgument` with 1. The program has 32 objects from `make` already: `LimitReached`.

## offer

| | Words 1 to 3 | Word 4 |
|---|---|---|
| Request | The name | 0 |
| Answer, with a capability | 0 | 0 |

The capability is for the Endpoint where the caller receives the requests. It has only the Read right, so a server cannot give away access to itself. Every later `offer` returns the same Endpoint.

Errors, in order: the name is not valid: `InvalidArgument` with 1. The caller may not offer it: `NotAllowed`. Somebody offers it already, also the caller itself: `AlreadyExists`. There are 64 services: `LimitReached`.

A service ends with its server.

## connect

| | Words 1 to 3 | Word 4 |
|---|---|---|
| Request | The name | 0 |
| Answer, with a capability | The number of the server in word 1 | 0 |

The capability has the rights Write and Extra, and the number of the caller as its badge. If the caller has connected to the same server before, the older capability disappears.

Errors, in order: the name is not valid: `InvalidArgument` with 1. The caller may not connect to it, or offers it itself: `NotAllowed`. There is no such service: `NotFound`. The caller is connected with 32 servers: `LimitReached`.

`programs` cannot be connected to. The answer is `NotFound`, if the caller may use it.

## connect_later

This is `connect`, but if there is no such service, the answer comes as soon as somebody offers it. So programs can be started in any order. The other errors are the same.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 | Capability |
|---|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 | A Notification with the Write right |
| Answer | 0 | 0 | 0 | 0 | |

It follows [the rules for signals](protocol.md#hearing-of-something-later): the root program signals once at the start, and a second `listen` replaces the first.

Error: no capability has arrived, or it cannot be signalled: `InvalidArgument` with 5.

## watch

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Asking twice changes nothing.

Errors, in order:

1. The program does not run: `NotFound`. So whoever asks too late knows it at once.
2. It is neither a client nor a server of the caller, nor created by it: `NotAllowed`.
3. The caller watches 128 programs, together with those that have ended and that it has not asked for yet: `LimitReached`.

## next_gone

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | A program that the caller has watched and that has ended, or 0 if there is no other | 0 | 0 | 0 |

Each one is returned once, in the order in which they have ended. It has no errors.

## print

| | Words 1 to 4 |
|---|---|
| Request | 1 to 32 characters, with the first one in the lowest byte of word 1. The rest is 0 |
| Answer | 0 |

Allowed are the characters from space to `~`, and the end of a line, which is 10. Everything else is an `InvalidArgument` with 1. Lines of several programs can mix. This operation is meant for the time before there is a console server.

## Example

`init` (1) starts a server and a client, in the wrong order. The numbers of the new programs are 2 and 3.

| Step | Program | Request | Answer |
|---|---|---|---|
| 1 | 1 | `create(1000, 10, 0)` | 2, for the client |
| 2 | 1 | `fill(2, …)` for each part of its file, `allow(2, 1, "echo")`, `begin(2, …)` | Success |
| 3 | 2 | `connect_later("echo")` | None yet |
| 4 | 1 | `create(1000, 20, 0)`, `fill(3, …)`, `allow(3, 2, "echo")`, `begin(3, …)` | 3, for the server. Then success |
| 5 | 3 | `offer("echo")` | The Endpoint to receive from |
| 6 | | | Program 2 gets its answer from step 3: 3, and a capability with badge 2 |
| 7 | 2 | Sends a request to program 3 | Program 3 sees the badge 2 |
| 8 | 3 | `watch(2)`, because it wants to keep something for program 2 | Success |
| 9 | 2 | `exit(0)` | |
| 10 | 3 | Hears a signal, and calls `next_gone()` | 2, and then 0 |
| 11 | 1 | `wait(0)` | 2, `how` 0, code 0 |
