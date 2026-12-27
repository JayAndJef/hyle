# The protocol for servers

A server is a program that answers requests from others. The kernel gives every message a label, four words and at most one capability, but does not say what they mean. This page fixes that for all servers. So a program that can talk to one can talk to all, and servers can talk about the same client.

Each server has a page of its own that lists its requests. The crate `protocol` holds the same numbers, and turns requests and answers into messages and back.

**Not done:** time limits. A client of a server that hangs waits until somebody stops the server.

## Words used here

| Word | Meaning |
|---|---|
| **Program** | One AddressSpace with its Thread, started by the root program. It can [replace both](copies.md#what-become-does) and keep its number |
| **Root program** | The first program. It starts all others and gives them memory |
| **`init`** | The first program that the root program starts. It decides which others run |
| **Server** | A program that answers requests. The root program is one too |
| **Client** | The program that has sent a request |
| **Service** | The name under which clients find a server, such as `console` |
| **To connect** | To ask the root program for a capability for a service, by its name |
| **Protocol** | A set of requests that belong together, with a number |

## A request

A client sends every request with `call`, so it always waits for an answer.

| Part | Holds |
|---|---|
| Label | The number of the protocol × 65,536 + the number of the operation |
| Words | The arguments, as the page of the protocol says. Words that the request does not use are 0 |
| Capability | None, unless the page says so |

**The label holds two numbers in one.** 65,536 is `0x1_0000`, so in hexadecimal the last four digits are the operation, and those before them the protocol. For example, `map` is operation 16 of protocol 1, the memory server. Its label is 1 × 65,536 + 16 = 65,552, or `0x1_0010`. The server divides by 65,536 to get both back: the result is the protocol, and the rest is the operation.

Protocols have numbers from 1 to 65,535, and operations from 0 to 65,535. The protocols from 65,000 on are for tests and examples: they have no page here, and two of them can have the same number. So no label of a request can equal `0xfa17`, the label of a fault. Any other label, below 65,536 or from 2^32 on, gets the answer `UnknownOperation`. A server can offer several protocols on one Endpoint.

| Number | Protocol |
|---|---|
| 1 | [Memory](memory-server.md), at the root program |
| 2 | [Programs](process-server.md), at the root program |
| 3 | [The example server](example-server.md) |
| 4 | [The log](log-server.md) |
| 5 | [Streams](streams.md), spoken by several servers |
| 6 | [Files](files.md) |
| 7 | [Terminals](terminal.md) |
| 8 | [The screen](screen.md) |
| 9 | [The keyboard](keyboard.md) |
| 10 | [The clock](clock.md) |
| 11 | [Power](power.md) |
| 12 | [PCI Express](pci.md) |
| 13 | [The disk](disk.md) |
| 14 | [Pipes](pipes.md) |
| 15 | [Devices on USB](usb-devices.md) for other programs |
| 16 | [Sticks](stick.md) |
| 17 | [The network](network.md) |
| 18 | [Network cards](network-cards.md) |
| 19 | [Random numbers](random.md) |

### Operations that every protocol has

| Operation | Does | Answer |
|---|---|---|
| 0, `describe` | Asks which version the server speaks | Word 1: the number of the protocol. Word 2: its version, from 1 on |
| 1, `buffer` | Asks for the [buffer](#the-buffer) of this client | Word 1: the number with which the client can map it. Word 2: its size in Pages |

If a protocol does not use a buffer, the answer to `buffer` is `UnknownOperation`. The operations 2 to 15 are kept for later. A protocol's own operations start at 16.

A new version may add operations and errors. It never changes what an operation does that existed before. It can leave one out, and then its number is never used for anything else.

## An answer

| Part | On success | On failure |
|---|---|---|
| Label | 0 | The number of the error |
| Words | The results. Those not used are 0 | All 0, apart from word 1 after `InvalidArgument` |
| Capability | None, unless the page says so | None |

**A client refuses an answer that breaks these rules,** such as one with an unused word that is not 0. It treats that as a failure, and the request may have been carried out.

**A server answers every message,** also one that it does not understand. It cannot see whether a message came from `call` or from `send`. If nobody waits for the answer, because it was a `send` or because the client has ended, `reply` fails with `NoCaller`, and the server ignores that.

If the capability for an answer has disappeared, `reply` sends nothing. The server then answers `Gone` instead. Otherwise the client would wait for ever.

### Errors

The numbers 1 to 99 mean the same for every server:

| Number | Error | Meaning |
|---|---|---|
| 1 | `UnknownOperation` | The server does not speak this protocol, or the protocol has no such operation |
| 2 | `InvalidArgument` | An argument can never be right, or is above the limit for one request. Word 1 says which: the number of the word in which the argument starts, from 1 to 4, or 5 for the capability. It is 0 if a word that is not used was not 0 |
| 3 | `NotFound` | What the request names does not exist |
| 4 | `NotAllowed` | The client may not do this, or not yet |
| 5 | `AlreadyExists` | There is something with this name or at this address already |
| 6 | `LimitReached` | The client has used up what it may have, or the server what it can keep for all clients. The same request can work later |
| 7 | `OutOfMemory` | The computer has no free RAM left for this |
| 8 | `Gone` | The server has ended, or has given up this request |
| 9 | `NotYet` | The server would have to let the client wait, and the request is one that never waits. The server signals when it makes sense to ask again, if its page says so |

If several errors apply, the first one in this order counts: `UnknownOperation`, a word that is not used and not 0, wrong arguments from word 1 to the capability, and then the others in the order in which the page of the protocol lists them. If that list itself names a wrong argument in another place, the list counts. A badge that [the root program gives nobody](#who-is-asking) counts before all of them.

Two kinds of `InvalidArgument` count later, because the server cannot see them in the message alone. A mistake in a place or a length for [the buffer](#the-buffer) counts after all other wrong arguments. One that depends on what the server knows counts where the page of the protocol lists it.

From 100 on, each protocol has errors of its own. If a second protocol needs one of them, the error also gets a number in the common list. The first protocol goes on using its old number, and all others use the new one.

A client must expect errors that it does not know, and treat them as a failure.

## Who is asking

The root program gives each program a **number**, from 1 on. It never uses one twice, and `init` has the number 1. A program always has its own number, and never that of the one that asked for it to be started.

The number is the badge of every Endpoint capability that a program gets for a service. So the kernel adds it to each message, the client cannot fake it, and every server knows the same program by the same number.

This capability has the rights Write and Extra, and never Read. With Extra, a client can also send it to another program, which can then ask in its name. A program is responsible for whoever it lends its number to.

| Bits of the badge | Hold |
|---|---|
| 0 to 47 | The number of the program |
| 48 to 62 | The number of the Thread, for a fault. 0 as long as a program has only one |
| 63 | 1 for a fault. Only the root program gets those |

**Example:** program 12 calls a server: the badge is 12. If program 12 causes a fault, the root program gets a message with the badge `0x8000_0000_0000_000c`.

A server must not take a program's number from a word of a message when it wants to know who is asking. The root program gives nobody any other kind of badge. If a server sees one all the same, it answers `NotAllowed`.

## Text

A name has 1 to 24 characters from `!` to `~` in ASCII, so no space. It goes into three words, with the first character in the lowest byte of the first word, and is filled up with zeros. A zero is never followed by another character. Any other name is an `InvalidArgument`. Two names are equal if all 24 bytes are.

Longer text goes through the buffer, as UTF-8 and without a zero at its end. The request says how many bytes it has.

**Example:** `console` is the words `0x0065_6c6f_736e_6f63`, 0 and 0.

## The buffer

Four words are too few for the contents of a file. For such data, a client and a server share memory: the buffer.

1. The client asks for it once, with operation 1.
2. The server takes Pages of its own, allows this client to map them, and answers with the number for that.
3. The client maps them with that number.
4. From then on, every request can use the buffer, in both directions. The page of the protocol says what lies where.

There is one buffer for each client and server, also if the server offers several protocols. It counts towards the memory of the server, so the server decides how large it is and how many it gives out. The page of a protocol gives the smallest size. If the server can give out no more, it answers `LimitReached`.

- **It is full of zeros at first,** also if another client had these Pages before. Only a program that has [replaced itself](copies.md#what-become-does) finds what it has left there. Otherwise it would show what that client has written.
- **It lasts until the client or the server ends.** Asking again returns the same number. The client can unmap the buffer and map it again, but not give it back.
- A request that needs the buffer gets `NotAllowed` if the client has not asked for one yet. That counts before any mistake in a place or a length. A place or a length outside the buffer is an `InvalidArgument`. If each of the two would fit alone, but not together, the later of their words is the wrong one.

**The Pages always belong to the server.** A client could otherwise take them away at any moment, and the server would crash. A server must never read or write memory that belongs to a client.

**A client can change the buffer at any time,** also while the server reads it. So the server first copies what it wants to check, and then checks and uses only the copy.

**If the server ends,** the Pages are gone. What happens then depends on what the client does there next:

| The client | What happens |
|---|---|
| Writes, for its next request | The root program gives it an empty Page instead, which counts for the client. So the client lives on, and its request returns `Gone`. Only if the client has reached its limit, or no RAM is free, is it ended |
| Reads, after an answer | The client is ended, like after any forbidden access. With an empty Page, it would take zeros for the answer |

So programs do not use the buffer directly. Only the runtime does, and it copies the data out as soon as an answer arrives. Then the second case can happen only if the server ends in that short moment. A hostile server can cause it on purpose: **a client with a buffer trusts the server not to end it.**

## Rules that keep servers running

- **Calls only go down.** Every server has its place in an order, with the root program at the bottom. A server only calls servers below itself, and never a client. The root program calls nobody. Otherwise two programs could wait for each other for ever.
- **A server never uses a request that can take long.** Some requests are answered only when something happens, such as a key press. The page of a protocol marks them with "waits". Only programs that serve nobody may use them. A server [asks for a signal](#hearing-of-something-later) instead. Otherwise it could wait for something that only its own client can do.
- **A server has a higher priority than every program that can call it.** Otherwise a client that never waits could keep the server from running. Whoever starts the programs chooses the priorities. `init` has the highest one that a program can have, so a server that `init` calls can only have the same. The two then take turns.
- **One request is a small amount of work.** The page of the protocol gives a limit, such as 256 Pages. The runtime splits larger jobs.
- **A server never waits for one client.** If an answer takes time, the server keeps the client's Reply and receives the next request with another one.
- **One Reply always stays free.** Without a free one, a server could not even refuse a request. So a server with 8 Replies keeps at most 7 requests, and answers `LimitReached` if it would have to keep another one. It still answers requests that need no waiting.
- **A server keeps at most one request for each program.** A program has one Thread, so if another message with its number comes, nobody waits for the first one any more. Before the server looks at the new message, it answers the first one with `Gone`, which frees its Reply. This also goes for a message that then fails, but not for a fault. So a program that uses `send` cannot use up all Replies.
- **A server trusts nothing in a message,** apart from the badge.
- **A client trusts nothing in an answer either.** It learns the size of the buffer from the root program when it maps it, and not from the server. It checks each length against what it has asked for and against the buffer. It copies data out first, and then checks the copy.
- **A capability that nobody asked for is deleted,** and the request is carried out as if it had not come. The kernel does not say of which kind it is. A client names a slot for one only if the page says that the answer brings one.

## Hearing of something later

A server never sends a message to a client. If a client wants to hear of something, such as a key press, it sends a capability for a Notification with a request that is made for that. The capability has the Write right and a badge that the client chooses.

When it happens, the server calls `signal`, which never waits. The client then asks with an ordinary request what has happened. Several events can lead to one signal, so the client asks until there is nothing more. A signal can also come without an event.

- **The server signals once at the start,** when it takes the capability. So the client asks once in any case, and misses nothing that happened before. It also shows the server whether this is a Notification that it can signal. If not, it deletes the capability and answers `InvalidArgument` with 5 in word 1. An older Notification then stays.
- **It goes on until the client ends.** Every event gives a signal, not only the first one. If the client sends another capability with the same request, that one replaces the first.
- **The client can take the Notification back at any time.** `signal` then fails. The server deletes what it has kept for this, and goes on.

## When somebody ends

Only the root program knows when a program ends, whether by itself, by a fault, or because somebody has stopped it. Other programs hear of it in two ways: a `call` returns, or they have asked to be told.

**[To be told](process-server.md#hearing-that-a-program-has-ended),** a program gives the root program a Notification once. Then it names the programs of which it wants to hear. If one of them ends, the root program signals, and the program asks which one it was. If the named program has ended already, the root program says so at once.

**A server ends:**

1. The root program takes back the memory from which it has made the server's Endpoint and Replies. That also takes away every client's capability for the server. The memory must not hold anything else, and the kernel wakes nobody before this happens.
2. Each waiting `call` returns `Cancelled` or `NoReply`, and later ones fail with `EmptySlot`. The runtime turns all three into `Gone`. Only if the request carried a capability can `EmptySlot` also mean that this one is missing, so the runtime looks there first. If it is missing or cannot be copied, the runtime returns `InvalidArgument` with 5, and the server hears nothing. A slot number that does not exist and a missing right are mistakes of another kind: they give `NotAllowed`.
3. The request may or may not have been carried out.

A client that waits for a *signal* from the server is not in a `call`, so nothing wakes it. That is why it asks to be told when the server ends. To connect gives it the number of the server.

After `Gone`, the client unmaps the buffer and connects again. It can meet a new server, which remembers nothing, or the same one, which remembers everything. Both must work, so asking for a buffer or for signals again is never an error.

**A client ends:**

1. The root program destroys its Thread, and revokes all its capabilities for servers, also those that it has lent to others.
2. It then signals the servers that have asked to be told.
3. The server asks which program it was, and frees what it has kept for it: buffer, Reply and Notification.

A request with the number of an ended program can still arrive, from a Thread that was waiting at the Endpoint already. So **before a server keeps anything for a number that is new to it, it asks to be told about that program.** If the program has ended, the server keeps nothing and answers `Gone`. Numbers are never used twice, so a server cannot mix up an old client with a new one.

## Example

Program 12 asks the root program for 16 Pages that it can read and write, at any address. Memory is protocol 1, and `map` its operation 16.

| | Label | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|---|
| Request | `0x1_0010` | 0, for any address | 16 | 3, for Read and Write | 0 |
| Answer | 0 | `0x2000_0000_0000`, the address | 0 | 0 | 0 |

The root program gets the badge 12 with the request. If the program may not have 16 more Pages, the label of the answer is 6, `LimitReached`, and all words are 0.
