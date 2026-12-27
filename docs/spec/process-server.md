# The process server

The process server starts programs, ends them, and connects them with each other. It is a part of the root program and speaks protocol 2, version 10.

What holds for all servers is in [The protocol for servers](protocol.md). The other part of the root program is [the memory server](memory-server.md).

**Not done:** several Threads in one program, an environment as text, handing over a running program to another creator, and a setting for the largest number of programs. Arguments as text are not a matter of the root program: [the start page](start-page.md) holds them. Only `init` can give [processor time](#processor-time) to a program. A program cannot divide its own among those that it starts.

## The life of a program

| State | Meaning | How it is left |
|---|---|---|
| New | [`create`](#create) has made it. It has memory, but does not run | `begin`, `stop`, or its creator ends |
| Running | `begin` has started it | It [ends](#how-a-program-ends), or a program above it has ended and its turn comes |
| Ending | Its Thread is destroyed. The root program is cleaning up | Everything that belongs to it is gone |
| Ended | Its memory is free again. Its number and its result are kept | Its creator has asked for the result with `wait` |

**The creator** of a program is the one that has called `create`, or [`create_here` or `copy`](copies.md). A program, those that it has created, those that they have created, and so on are a **family**. If a program ends, [its whole family ends](#how-a-program-ends). So the creator of a program is always there.

**How many programs there can be** follows from the RAM: one for every 80 Pages that the kernel has given to the root program, but at most 4,096. This counts all states, and `init`. A program further down in a family that ends counts until it is cleaned up. 80 Pages are the least that a program can have, so with less than 1.25 GiB, the memory runs out first.

No program ever gets the highest number, 2^48 − 1. The root program uses it for itself.

### What a program gives to others

A program can only give away what it has. The [limit](memory-server.md#the-limit) of a new program is taken out of the limit of its creator:

- **Copies are different:** they [share the limit](copies.md#the-pot) of their original. What follows is about programs from `create`.
- **From `create` on,** the whole limit of the new program counts for the creator, also what the new program does not use.
- **When the program ends,** nothing changes until its whole family is gone. Then it counts as 80 Pages, until its creator has asked for the result with `wait`. After that it counts as nothing.
- **What counts for a program that ends** needs no rule of its own. All of it is a part of that program's limit, and comes back with it.

So a family never has more than the limit of its first program.

**Example:** program 5 creates program 6 with a limit of 1,000 Pages, and 6 creates 7 with 600.

| Step | Counts for 5 | Counts for 6 |
|---|---|---|
| Before | 0 | |
| 5 creates 6 | 1,000 for program 6 | 0 |
| 6 creates 7 | 1,000 for program 6 | 600 for program 7 |
| 6 ends, and 7 with it | 1,000, until both are gone | |
| Both are gone | 80 for the result of 6 | |
| 5 asks for the result | 0 | |

### Processor time

Each program uses one [share](processor-time.md) of the processor's time. The amounts are in thousandths:

| Who | Amount |
|---|---|
| The root program | 50 |
| `init` | 20 |
| Programs that get one from `init` with [`give_share`](#give_share) | At most 920 together |
| Nobody. The kernel itself needs some time | 10 |

**A program that has got no share uses that of its creator.** So a shell and all that is started from it have one share together, however many programs that are. A program can go on when the share is used up, but only with time that nobody else with some share left wants.

The share of a program ends with it, when its family is stopped and it is cleaned up itself. Then `init` can give the amount to another one.

**When the root program works for somebody,** [the client pays](processor-time.md#requests). What it does after its answer, such as cleaning up after a family, counts for the root program itself.

**Only `init` hands out shares,** because each new amount for a share also starts it afresh. If every program could take a part of its own share for others and get it back, it could have more than its amount by doing that all the time.

### What a program starts with

| Place | Holds |
|---|---|
| `rdi` | The argument of `begin` |
| `rsp` | The end of [the stack](memory-server.md#addresses), a multiple of 16 |
| All other registers | What `set_registers` of [the kernel](abi.md#the-first-program) puts there |
| Slot 1 | The Endpoint of the root program, for both of its protocols, with the rights Write and Extra and the program's number as the badge |
| Slot 2 | The ports from [`give_ports`](#give_ports), or nothing. The runtime uses this slot for nothing else |
| Slots 3 to 6 | The interrupts from [`give_interrupt`](#give_interrupt), in the order in which `init` has given them, or nothing. The runtime uses these slots for nothing else |
| Slots 7 to 9 | The ports from [`give_more_ports`](#give_more_ports), in the order in which `init` has given them, or nothing. The runtime uses these slots for nothing else |
| Slots 10 to 255 | Nothing |

A program has no capability for its own Thread, CapTable, AddressSpace or Pages. So it can use its slots with `copy`, `move` and `delete`, but cannot make kernel objects or Threads.

### The first program, `init`

The root program starts one program by itself: the ELF file with the name `init` in [the archive](archive.md). All others are started by `init`, or by programs that it has started.

- It has the number 1, the priority 62, and a Thread without AVX-512.
- Its limit is the size of all RAM that the kernel has given to the root program, in Pages. The root program needs some of that for itself, so `init` can never use that much itself. But the limits that it gives to others count at once, so its requests can fail with `LimitReached` while RAM is free.
- `rdi` holds the size of the archive in bytes. The archive [lies in its memory](memory-server.md#addresses) and counts towards its limit. The rest of the last Page is 0.
- If there is no archive, it is damaged, it has no `init`, or `init` cannot be started, the root program writes that to the serial port and does nothing more.
- If `init` ends, all other programs end too. None of them runs again. Then the root program writes to the serial port how `init` has ended, and does nothing more.

### How a program ends

| `how` | What has happened | Word 3 of [`wait`](#wait) | Word 4 |
|---|---|---|---|
| 0 | It has called `exit` | Its code | 0 |
| 1 | Somebody has stopped it, or it never ran | 0 | 0 |
| 2 + 256 × fault | It has [crashed](threads.md#faults): `fault` is the processor's number. 14 is a [forbidden access](memory-server.md#the-memory-of-a-program) | For fault 14, the address that it wanted. Otherwise 0 | Word 4 of [the kernel's message](messages.md#faults): in most cases the address of the instruction |
| 3 + 256 × signal | A [signal](copies.md#signals) has ended it that it did not handle | 0 | 0 |

In all four cases, the whole family ends, in two rounds. From the start on, the program is Ending.

**First, everything stops.** The root program destroys the Thread of the program at once, then those of the programs that it has created, and so on downwards. A creator always comes before its own programs. Otherwise, the order is open. A program further down goes on until its turn comes, and until then it is Running for itself and for all others. It can even create another one, but only within its own limit, so this comes to an end.

**Then everything is taken back.** Which program comes first is open. For each one, the root program does this, in this order:

1. It takes back all capabilities that it has given to the program, with every copy.
2. It takes back the program's services and Endpoint. Whoever waits for an answer gets `Gone`. Until then, others can still connect to the services, and nobody else can offer their names.
3. It ends its shares of memory and its [share of the processor's time](#processor-time), and frees its memory.
4. It tells everybody who has asked to [hear of it](#hearing-that-a-program-has-ended).

When the last one is gone, the first program of the family is Ended, and its creator gets its answer if it waits. Nobody gets a result for the others.

**This happens in small steps.** One step stops one program, or does a part of the work for one program: at most 256 Pages, in which the PageTables are counted, or telling 64 others. Between two steps, the root program answers every request that has come before. So nobody has to wait for a whole family to get an answer.

**The cleaning needs processor time,** at the priority of the creator of the family. If several creators wait, all of it is done at the highest of their priorities. Programs with a lower one get their answers meanwhile, but do not run until everything is clean. So the end of a large family still holds them up.

If the root program still keeps a request with the number of the ended program, it answers `Gone` as soon as the Thread is destroyed. Normally nobody waits for that any more, but another program can, if it has [borrowed](protocol.md#who-is-asking) the capability. A request with the number of a program whose Thread has been destroyed also gets `Gone`.

## Looking at other programs

Normally, a program cannot find out which others run. **The permission `inspect`** lets it do that: [`next_program`](#next_program), [`name_of`](#name_of), [`time_of`](#time_of) and [`memory`](#memory) work only with it. `init` has it. A program that has it can pass it on with [`allow_inspect`](#allow_inspect), and nobody else can. It lets a program look, and change nothing.

## Services

A service is a name under which clients find a server. A program can offer up to 4, and gets the requests for all of them at one Endpoint. There is room for 4 of every program, so nobody can use up the services of others.

**Permissions:** a program can only connect to a name, or offer it, if its creator has [allowed](#allow) that. If not, the answer is `NotAllowed`, whether or not there is such a service.

- `init` may connect to everything and offer everything.
- Every program may offer names that start with its own number and `/`, such as `4/shell` for program 4.
- **A server can use names as permissions.** It offers several, and asks with [`may_connect`](#may_connect) which of them a client may use. [The network](network.md#who-may-do-what) does that.
- No name has a special meaning for the root program. Every program can use `create`, because it can only give away what it has.

## Hearing that a program has ended

1. A program calls [`listen`](#listen) once, with a capability for a Notification. It also [hears of signals](copies.md#signals) there, and of the end of programs that it has created.
2. It calls [`watch`](#watch) for each program of which it wants to hear.
3. After each signal, it calls [`next_gone`](#next_gone) until the answer is 0.

A server does this for its clients, and a client that waits for signals for its server. The creator can also use `wait`.

`watch` and `next_gone` work without `listen` too. The caller then gets no signal, and has to ask.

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
| 31 | `0x2_001f` | [`give_ports`](#give_ports) | Hands I/O ports to a new program |
| 32 | `0x2_0020` | [`unwatch`](#unwatch) | Ends a `watch` |
| 33 | `0x2_0021` | [`give_interrupt`](#give_interrupt) | Hands an interrupt to a new program |
| 34 | `0x2_0022` | [`screen`](#screen) | Says where the memory of the screen is |
| 35 | `0x2_0023` | [`give_memory`](#give_memory) | Permits a new program to use device memory |
| 36 | `0x2_0024` | [`set_name`](#set_name) | Gives a new program a name for people |
| 37 | `0x2_0025` | [`allow_inspect`](#allow_inspect) | Lets a new program look at others |
| 38 | `0x2_0026` | [`next_program`](#next_program) | Goes through all programs |
| 39 | `0x2_0027` | [`name_of`](#name_of) | Returns the name of a program |
| 40 | `0x2_0028` | [`memory`](#memory) | Says how much RAM is free |
| 41 | `0x2_0029` | [`clock_rate`](#clock_rate) | Says how fast the processor's counter runs |
| 42 | `0x2_002a` | [`creator`](#creator) | Says who has created a client |
| 43 | `0x2_002b` | [`pci_area`](#pci_area) | Says where the settings of the PCI devices are |
| 45 | `0x2_002d` | [`device_is_off`](#device_is_off) | Frees the RAM that a device has used |
| 46 | `0x2_002e` | [`give_share`](#give_share) | Gives a new program a share of the processor's time |
| 47 | `0x2_002f` | [`time_of`](#time_of) | Says how much time a program has used |
| 48 | `0x2_0030` | [`give_device`](#give_device) | Makes a new program the driver of a PCI device |
| 49 | `0x2_0031` | [`interrupt_message`](#interrupt_message) | Says how a device sends an interrupt as a message |
| 50 | `0x2_0032` | [`mark_untrusted`](#mark_untrusted) | Marks a new program as untrusted |
| 51 | `0x2_0033` | [`is_untrusted`](#is_untrusted) | Says whether a program is untrusted |
| 52 | `0x2_0034` | [`power_off`](#power_off) | Says how to switch the computer off |
| 53 | `0x2_0035` | [`kernel_text`](#kernel_text) | Returns a part of what the kernel has written at the start |
| 54 | `0x2_0036` | [`give_more_ports`](#give_more_ports) | Hands another range of I/O ports to a new program |
| 55 | `0x2_0037` | [`boot_disk`](#boot_disk) | Says from which disk Hyle has started |
| 56 | `0x2_0038` | [`may_connect`](#may_connect) | Says whether a program may use a service of the caller |

**The operations 57 to 66 are in [Copies of programs](copies.md#operations):** they copy and replace programs, and send signals.

There are no operations 30 and 44 and no `buffer`, and the protocol has no errors of its own. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The sections below list the other errors in the order in which they count. "0" for an answer means that all words are 0.

**Whose program:** `fill`, `allow`, `give_ports`, `give_interrupt`, `give_memory`, `set_name`, `allow_inspect`, `give_device`, `give_share`, `mark_untrusted`, `allow_copies`, `begin`, `stop` and `wait` name a program of the caller. If the caller is not its creator, the answer is `NotFound`, whether or not there is such a program.

## create

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The [limit](memory-server.md#the-limit) in Pages | The priority | 0, or 1 for [AVX-512](threads.md#floating-point-and-vector-registers) | 0 |
| Answer | The number of the program | 0 | 0 | 0 |

Errors, in order:

1. The limit is too small for an empty program, the priority is above 62, or word 3 is above 1: `InvalidArgument` with 1, 2 or 3.
2. The priority is above the caller's own: `NotAllowed`.
3. The computer has no AVX-512: `NotFound`.
4. There is no room for another program: `LimitReached`.
5. The caller has less left of its own limit: `LimitReached`.
6. There is not enough free RAM for an empty program: `OutOfMemory`. The root program hands out RAM in pieces of 4 Pages, and some parts of a program need 2 or 4 Pages next to each other. 21 pieces that are free as a whole are always enough. With fewer, this can happen although 80 or more Pages are free.

The limit is no promise that so much RAM is free. The root program itself has the priority 63.

## fill

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | The address there | The address in the caller | `pages` + `access` × 2^32 |
| Answer | 0 | 0 | 0 | 0 |

Makes a [range](memory-server.md#the-memory-of-a-program) in a new program and copies `pages` Pages of the caller's memory into it. The Pages of the caller can lie in its ranges, in its stack and, for `init`, in the archive. `access` is for the new program, and has the same meaning as for [`map`](memory-server.md#map).

Errors, in order:

1. The address there is not valid by the rules of `map`: `InvalidArgument` with 2. 0 is not valid either.
2. The address in the caller is no multiple of 4,096: `InvalidArgument` with 3.
3. `pages` is not from 1 to 64, or `access` is not 1, 3 or 5: `InvalidArgument` with 4.
4. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.
5. A Page of the caller is not its memory, lies in a range that another program shares with it, or belongs to a device: `NotFound`.
6. Something in the target range is in use: `AlreadyExists`.
7. The new program would have more than its limit, or more than 128 ranges: `LimitReached`.
8. There is not enough free RAM: `OutOfMemory`.

If it fails, nothing has changed.

## allow

| | Word 1 | Words 2 to 4 |
|---|---|---|
| Request | The program + `what` × 2^48 | The name |
| Answer | 0 | 0 |

`what` is 1 to let the program connect, 2 to let it offer the name, or 3 for both. A second `allow` for the same name adds to the first.

Errors, in order:

1. `what` is not 1, 2 or 3: `InvalidArgument` with 1. The name is not valid: 2.
2. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.
3. The caller may not do this itself: `NotAllowed`. It may pass on connecting to a service that it may *offer*, too.
4. The program has 16 names already: `LimitReached`.

## begin

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | The address of the first instruction | The argument | 0 |
| Answer | 0 | 0 | 0 | 0 |

Errors, in order: the address is not below `0x7000_0000_0000`: `InvalidArgument` with 2. The program is not one of the caller: `NotFound`. It is not new any more, or is [a copy that is not complete](copies.md#copy): `NotAllowed`.

If nothing can be executed at the address, the program begins and crashes at once.

## exit

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | A code that the caller chooses. 0 means success | 0 | 0 | 0 |

The caller never sees an answer, because it has ended. If another program has called with a borrowed capability, it gets `Gone`.

## stop

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The answer comes at once. The program is then Ending, and its family [follows step by step](#how-a-program-ends). `wait` says when all of them are gone.

If the program is Ending or has ended already, nothing changes. Its result stays until `wait` has returned it. If a program that is still new is stopped, it also leaves a result.

Error: the program is not one of the caller: `NotFound`.

## wait

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program, or 0 for whichever ends first | 0 | 0 | 0 |
| Answer | The program | [`how`](#how-a-program-ends) | See there | See there |

The answer comes when the whole family of the program is gone. All that it had is free then.

If the program has ended already, or for 0 any program of the caller, the answer comes at once. For 0, the one that has ended first comes first. A program has ended when its whole family is gone, so what counts is the end of the cleaning, and not when it was stopped. Afterwards, the number names nothing any more. That is so even if nobody receives the answer.

Errors, in order:

1. The program is not one of the caller, or for 0 the caller has none that is Running, Ending or Ended: `NotFound`.
2. The program is still new, so it would never end: `NotAllowed`.

## make

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 2 for a Notification, 3 for a Reply | 0 | 0 | 0 |
| Answer, with a capability | 0 | 0 | 0 | 0 |

The capability has all rights and no badge, so the program can make copies with badges. The object lives until the program ends, also if the program deletes its capability or has named no empty slot for it. Its memory is a part of the 80 Pages that every program has, so this never fails for lack of RAM.

Errors, in order: another number: `InvalidArgument` with 1. The program has 32 objects from `make` already: `LimitReached`.

## offer

| | Words 1 to 3 | Word 4 |
|---|---|---|
| Request | The name | 0 |
| Answer, with a capability | 0 | 0 |

The capability is for the Endpoint where the caller receives the requests. It has only the Read right, so a server cannot give away access to itself. Every later `offer` returns the same Endpoint.

Errors, in order: the name is not valid: `InvalidArgument` with 1. The caller may not offer it: `NotAllowed`. Somebody offers it already, also the caller itself: `AlreadyExists`. The caller offers 4 services: `LimitReached`.

A service ends with its server.

## connect

| | Words 1 to 3 | Word 4 |
|---|---|---|
| Request | The name | 0 |
| Answer, with a capability | The number of the server in word 1 | 0 |

The capability has the rights Write and Extra, and the number of the caller as its badge. If the caller has connected to the same server before, the older capability disappears.

Errors, in order: the name is not valid: `InvalidArgument` with 1. The caller may not connect to it, or offers it itself: `NotAllowed`. There is no such service: `NotFound`. The caller is connected with 32 other servers whose services have not been [taken back](#how-a-program-ends): `LimitReached`.

## connect_later

This is `connect`, but if there is no such service, the answer comes as soon as somebody offers it. If many wait, the root program answers 64 of them at a time, and other requests in between. So programs can be started in any order. The other errors are the same.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 | Capability |
|---|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 | A Notification with the Write right |
| Answer | 0 | 0 | 0 | 0 | |

It follows [the rules for signals](protocol.md#hearing-of-something-later): the root program signals once at the start, and a second `listen` replaces the first. If the second one fails, the first one stays. If the caller takes the Notification back, it hears nothing more until it calls `listen` again, but the programs that it watches stay.

Error: no capability has arrived, or it cannot be signalled: `InvalidArgument` with 5.

## watch

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Asking twice changes nothing.

Errors, in order:

1. The program does not run, or it is neither a client nor a server of the caller, nor created by it or by one of its clients: `NotFound`. A program of a client counts here from its `create` on, also when it is New, so that a server can hear of the end of a program that somebody [has admitted](streams.md#admitting-a-program). So a server that asks too late knows it at once, and nobody can find out in this way which other programs run.
2. The caller watches 256 programs, together with those that have ended and that it has not asked for yet: `LimitReached`.

## unwatch

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The caller does not want to hear of this program any more. If it has ended already, `next_gone` does not return it any more. A signal for it can still come. If the caller does not watch the program, nothing changes. It has no errors, so the answer does not say whether there is such a program.

## next_gone

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | A program that the caller has watched and that has ended, or 0 if there is no other | 0 | 0 | 0 |

Each one is returned once, in the order in which the root program has cleaned them up. It has no errors.

## give_ports

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | The first port | How many ports | 0 |
| Answer | 0 | 0 | 0 | 0 |

The new program gets a capability for these [I/O ports](devices.md#ports) in slot 2. It is taken back when the program ends, with every copy.

**Only `init` can do this.** Some ports control the whole computer, so whoever gets one of those must be trusted like the root program. `init` cannot pass on this permission. The root program does not check whether two programs get the same port.

Errors, in order:

1. The first port is above 65,535: `InvalidArgument` with 2. There are no ports in the range, or it goes beyond 65,535: 3.
2. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.
3. The caller is not `init`: `NotAllowed`.
4. The program has ports already: `AlreadyExists`.

## give_more_ports

The words are those of [`give_ports`](#give_ports), and so is who may call it. The new program gets a capability for another range, in the first of its slots 7 to 9 that is empty. So a driver whose ports lie apart, such as [`power`](power.md), gets none that belong to other devices.

Errors, in order: 1 to 3 as for `give_ports`. Then: the program has no ports in slot 2 yet: `NotFound`. It has three more ranges already: `LimitReached`.

## give_interrupt

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | The number of the interrupt | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The new program gets a capability for this one [interrupt](devices.md#interrupts), in the first of its slots 3 to 6 that is empty. It can have up to 4, because one driver can need several: the old controller for keyboard and mouse uses 1 and 12. Each capability is taken back when the program ends, with every copy.

The program connects the interrupt itself, with `bind` and a Notification from [`make`](#make). The root program takes no part in that, and does not see the interrupts. The connection ends with the program if the Notification is its own. If it belongs to another program, the [connection stays](devices.md#interrupts) until that Notification is gone, or somebody connects the interrupt again. This happens if the driver has borrowed a Notification, or has lent its interrupt to a program that has connected it.

**Only `init` can do this,** as for the ports. The root program does not check whether two programs get the same interrupt. Only the last one that calls `bind` hears it, so `init` should give each to one program only.

Errors, in order:

1. The number is above 176: `InvalidArgument` with 2.
2. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.
3. The caller is not `init`: `NotAllowed`.
4. The program has this interrupt already: `AlreadyExists`.
5. It has 4 others: `LimitReached`.

Some numbers do not exist on a computer. The root program does not check that. The driver learns it from `bind`, which then fails with `InvalidInterrupt`.

## screen

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | Its physical address | Width + height × 2^32, in pixels | Bytes from one row to the next + bits for one pixel × 2^32 | The colours |

The colours are six bytes, from the lowest on: the first bit of red and how many bits it has, then the same for green and for blue. The numbers come from [the boot information](abi.md#boot-information). If there is no screen, or one of the numbers does not fit into its place, all four words are 0.

**Example:** a screen at `0x8000_0000` with 1,280 × 800 pixels of 32 bits, blue in the lowest byte: `0x8000_0000`, `0x0000_0320_0000_0500`, `0x0000_0020_0000_1400`, `0x0000_0800_0808_0810`.

Error: the caller is not `init`: `NotAllowed`.

## give_memory

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | The physical address | How many Pages | 0 |
| Answer | 0 | 0 | 0 | 0 |

The new program may use this [device memory](devices.md#device-memory) from now on. Nothing is mapped yet: the program does that itself, with [`map_device`](memory-server.md#map_device). So a large range costs nothing. The permission ends when the program is [cleaned up](#how-a-program-ends), after its Pages have been taken back.

**Only `init` can do this,** as for the ports, and it cannot pass on this permission. The registers of a device can control what that device writes to RAM. So whoever gets them must be trusted like the root program, unless an IOMMU [limits this device](#give_device).

Errors, in order:

1. The address is not a multiple of 4,096, or is 2^47 or more: `InvalidArgument` with 2. There are no Pages in the range, or it goes beyond 2^47: 3.
2. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.
3. The caller is not `init`: `NotAllowed`.
4. A part of the range is not device memory that the kernel has given to the root program: `NotFound`.
5. A part of it is in a range that a program has already, also this one: `AlreadyExists`.
6. The program has 8 ranges: `LimitReached`.

## set_name

| | Word 1 | Words 2 to 4 |
|---|---|---|
| Request | The program | The name |
| Answer | 0 | 0 |

The name is for people, such as in a list of all programs. It proves nothing, several programs can have the same one, and it has nothing to do with services. A second name replaces the first. `init` has the name `init`, and a program without a name has none.

Errors, in order: the name is not [valid](protocol.md#text): `InvalidArgument` with 2. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.

## allow_inspect

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The new program gets the permission [`inspect`](#looking-at-other-programs). Doing it twice changes nothing.

Errors, in order: the program is not one of the caller: `NotFound`. It is not new any more, or the caller does not have the permission: `NotAllowed`.

## next_program

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | A number, or 0 to begin | 0 | 0 | 0 |
| Answer | The program with the next higher number, or 0 if there is none | Its state: 1 for New, 2 for Running, 3 for Ending, 4 for Ended | How many Pages count for it, as [`usage`](memory-server.md#usage) says | Its creator, or 0 for `init` |

The number in the request need not name a program. While a program is Ending, word 3 becomes smaller step by step, down to 0. Once it is Ended, it is 80. A program further down in a family that ends is not listed any more when it has been cleaned up. If there is no next program, all words are 0. Between two requests, programs can begin and end. So a list made with many requests shows no single moment.

Error: the caller does not have `inspect`: `NotAllowed`.

## name_of

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | The name, in words 1 to 3. All 0 if it has none | | | 0 |

Errors, in order: the caller does not have `inspect`: `NotAllowed`. There is no such program: `NotFound`.

## memory

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | How many Pages the kernel has given to the root program | How many of them are free | How many programs there are, in all states | How many there can be |

Error: the caller does not have `inspect`: `NotAllowed`.

## clock_rate

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | How often the processor's counter counts in one second | 1 if it always runs at this speed, otherwise 0 | 0 | 0 |

Every program can read the counter with `rdtsc`, and may ask this. The numbers come from [the boot information](abi.md#boot-information). It has no errors.

## creator

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | The number of its creator | 0 | 0 | 0 |

A server needs this if a program tells it something about another one. The numbers of programs that do not exist yet can be guessed. So the server believes only [the creator](#the-life-of-a-program).

Error: the program does not run, or is not a client of the caller: `NotFound`. A client is a program that has [connected](#connect) to it. `init` has no creator, so for `init` the answer is 0.

## pci_area

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The physical address of [the settings](abi.md#the-settings-of-pci-devices) of the first bus | The number of this bus | How many buses there are | 0 |

If the firmware does not say it, all words are 0. `init` permits [`pci`](pci.md) to use this area with [`give_memory`](#give_memory), which fails if the firmware has named a place that is no device memory.

Error: the caller is not `init`: `NotAllowed`.

## power_off

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The first port, plus 65,536 times its number for "off" | The same for the second port, or 0 | The command port, plus 65,536 times the number for it, or 0 | 0 |

These are the numbers from [the boot information](abi.md#switching-off). If the kernel does not know them, all words are 0.

Error: the caller is not `init`: `NotAllowed`.

## boot_disk

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The first 8 bytes of the disk's number | The other 8 bytes | 0 | 0 |

The first byte of each half is the lowest one of its word. The number `5d1c0a2e-…` has [the bytes](partitions.md#the-mark) `2e 0a 1c 5d …`, so word 1 ends with `5d1c_0a2e`. These are the numbers from [the boot information](abi.md#boot-information). If the bootloader does not know the disk, both words are 0. [Partitions](partitions.md#which-partition-is-used) says what they are for.

Error: the caller is not `init`: `NotAllowed`.

## kernel_text

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The place of the first byte | 0 | 0 | 0 |
| Answer | How many bytes follow, 0 to 24 | Bytes 1 to 8 | Bytes 9 to 16 | Bytes 17 to 24 |

Returns [the last lines of the kernel](kernel-text.md#the-text) from before the first program ran, with the first byte in the lowest byte of word 2. What is not used is 0. At the end of the text and after it, the answer is 0 bytes.

Errors, in order: the place is above 2,048: `InvalidArgument` with 1. The caller is not `init`: `NotAllowed`.

## device_is_off

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | How many Pages are free again | 0 | 0 | 0 |

`init` promises that the device of this program writes to no RAM any more. Then the root program can use the Pages from [`device_pages`](memory-server.md#device_pages) for others. The program has ended, and `wait` can have returned its result already.

If the device [was limited](#give_device), these Pages have been free since the end of the program, so the answer is 0. `init` should call this all the same, because the root program remembers the program until then.

Errors, in order: the caller is not `init`: `NotAllowed`. The program had no device, or somebody has called this for it before: `NotFound`. It has not ended yet, with all that belongs to it: `NotAllowed`.

## give_share

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | How many thousandths | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The new program gets a [share](#processor-time) of its own with this amount. All that it starts use it too.

**Only `init` can do this.** It cannot pass on this permission.

Errors, in order:

1. The amount is not from 1 to 1,000: `InvalidArgument` with 2.
2. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.
3. The caller is not `init`: `NotAllowed`.
4. The program has a share already: `AlreadyExists`.
5. All programs with a share would have more than 920 together, or 62 have one: `LimitReached`.

## time_of

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | The program whose share it uses, which can be itself | The amount of that share | How long all programs with this share have run since it was given, in nanoseconds | 0 |

The time includes what servers have done for these programs, and spare time. A new program that has not begun yet already names the share that it will use. For a program that has Ended, or that is Ending and has given back all of its memory, all words are 0, because it uses no share any more.

Errors, in order: the caller does not have `inspect`: `NotAllowed`. There is no such program: `NotFound`.

## give_device

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | [The place](pci.md#places) of the device | 0 | 0 |
| Answer | 1 if the device is limited, otherwise 0 | 0 | 0 | 0 |

The new program is the driver of this PCI device from now on. It can use [`device_pages`](memory-server.md#device_pages) and [`interrupt_message`](#interrupt_message).

**If the computer has an [IOMMU](device-spaces.md) that the kernel uses, the device is limited.** It reaches only the Pages from `device_pages` of this program, and sends only the interrupts of this program. The root program makes a DeviceSpace for it. When the program ends, the root program first ends the connection, and then takes the Pages back. So the device reaches nothing any more, and the Pages can be used again at once.

**Otherwise it can write to all RAM,** and its driver must be trusted like the kernel. `init` writes that to the log.

The device costs 12 Pages of the program's limit: 8 for the DeviceSpace and its PageTables, and 4 for slots of the root program. That is so without an IOMMU too, so that a limit that is enough on one computer is enough on all.

**Only `init` can do this,** and it cannot pass on this permission. This says nothing to [`pci`](pci.md), which also has to know the driver.

Errors, in order:

1. The place is above 65,535: `InvalidArgument` with 2.
2. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.
3. The caller is not `init`: `NotAllowed`.
4. The program has a device already, or a program that has not ended completely has this one: `AlreadyExists`.
5. 32 other programs have or had a device, and nobody has called `device_is_off` for them, or the program would have more than its limit: `LimitReached`.
6. The kernel [cannot limit this device](device-spaces.md#what-a-device-can-reach), although it limits others, or needs it itself: `NotAllowed`.
7. There is not enough free RAM: `OutOfMemory`.

## interrupt_message

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The number of the interrupt | 0 | 0 | 0 |
| Answer | The address | The value | 0 | 0 |

Returns what the device of the caller must write, and where, to send this interrupt [as a message](devices.md#interrupts). The driver writes both into its device. The kernel gives them only to somebody with the permission [Devices](device-spaces.md#connecting-a-device), which a driver does not have. So the root program asks for it.

Errors, in order: the number is not from 128 to 175: `InvalidArgument` with 1. The caller has no device, or has not got this interrupt from [`give_interrupt`](#give_interrupt): `NotAllowed`.

## mark_untrusted

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The new program is [untrusted](untrusted-programs.md) from now on. The processor then forgets what it has learned whenever this program enters the kernel, and before it runs after others. So it runs more slowly, above all if it asks others often. Nothing takes the mark away, and doing it twice changes nothing.

**Each program that an untrusted one creates is untrusted from the start.** If a program gets the mark [while it runs](copies.md#the-mark-of-new-programs), those that it has created and not begun yet get it when they begin.

Errors, in order:

1. The program is not one of the caller: `NotFound`. It is not new any more: `NotAllowed`.
2. The kernel cannot protect others from untrusted programs [on this processor](untrusted-programs.md#if-the-processor-cannot-do-this): `NotFound`, as for AVX-512 that the computer does not have. The first check has ruled out that the program is missing, because a new program does not disappear by itself.

After the second error, the program has no mark. Its creator should `stop` it.

## is_untrusted

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | 0 | 0 | 0 |
| Answer | 1 if it is [untrusted](untrusted-programs.md), otherwise 0 | 0 | 0 | 0 |

Errors, in order: the caller does not have `inspect`: `NotAllowed`. There is no such program: `NotFound`.

## may_connect

| | Word 1 | Words 2 to 4 |
|---|---|---|
| Request | The program | The name |
| Answer | 1 if the program may connect to this name, otherwise 0 | 0 |

It does not matter whether somebody offers the name. The answer for a program never changes after its [`begin`](#begin).

Errors, in order: the name is not valid: `InvalidArgument` with 2. The caller may not offer this name: `NotAllowed`. The program does not run, or is no client of the caller: `NotFound`. So nobody can find out here which others there are, as with [`creator`](#creator).

## Example

`init` (1) starts a server and a client, in the wrong order. The numbers of the new programs are 2 and 3.

| Step | Program | Request | Answer |
|---|---|---|---|
| 1 | 1 | `create(1000, 10, 0)` | 2, for the client. 1,000 Pages now count for program 1 |
| 2 | 1 | `fill(2, …)` for each part of its file, `allow(2, 1, "echo")`, `begin(2, …)` | Success |
| 3 | 2 | `connect_later("echo")` | None yet |
| 4 | 1 | `create(1000, 20, 0)`, `fill(3, …)`, `allow(3, 2, "echo")`, `begin(3, …)` | 3, for the server. Then success |
| 5 | 3 | `offer("echo")` | The Endpoint to receive from |
| 6 | | | Program 2 gets its answer from step 3: 3, and a capability with badge 2 |
| 7 | 2 | Sends a request to program 3 | Program 3 sees the badge 2 |
| 8 | 3 | `make(2)`, and `listen` with the new Notification | Success, and the signal at the start |
| 9 | 3 | `watch(2)`, because it wants to keep something for program 2 | Success |
| 10 | 2 | `exit(0)` | |
| 11 | 3 | Hears a signal, and calls `next_gone()` | 2, and then 0 |
| 12 | 1 | `wait(0)` | 2, `how` 0, code 0 |
