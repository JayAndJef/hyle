# The protocol for servers

A server is a program that answers requests from others. The kernel gives every message a label, four words and at most one capability, but does not say what they mean. This page fixes that for all servers. So a program that can talk to one can talk to all, and servers can talk about the same client.

Each server has a page of its own that lists its requests. The crate `protocol` holds the same numbers, and turns requests and answers into messages and back.

**Not done:** time limits. A client of a server that hangs waits until somebody stops the server.

## Words used here

| Word | Meaning |
|---|---|
| **Program** | One AddressSpace with its Thread, started by the root program |
| **Root program** | The first program. It starts all others and gives them memory |
| **Server** | A program that answers requests. The root program is one too |
| **Client** | The program that has sent a request |
| **Service** | The name under which clients find a server, such as `console` |
| **Protocol** | A set of requests that belong together, with a number |

## A request

A client sends every request with `call`, so it always waits for an answer.

| Part | Holds |
|---|---|
| Label | The number of the protocol × 65,536 + the number of the operation |
| Words | The arguments, as the page of the protocol says. Words that the request does not use are 0 |
| Capability | None, unless the page says so |

Protocols have numbers from 1 to 65,535, and operations from 0 to 65,535. So no label of a request can equal `0xfa17`, the label of a fault. A server can offer several protocols on one Endpoint.

| Number | Protocol |
|---|---|
| 1 | Memory, at the root program |
| 2 | Programs, at the root program |
| 3 | The example in the guide |

### Operations that every protocol has

| Operation | Does | Answer |
|---|---|---|
| 0, `describe` | Asks which version the server speaks | Word 1: the number of the protocol. Word 2: its version, from 1 on |
| 1, `buffer` | Asks for the [buffer](#the-buffer) of this client | Word 1: the number with which the client can map it. Word 2: its size in Pages |

A server without a buffer answers `buffer` with `UnknownOperation`. The operations 2 to 15 are kept for later. A protocol's own operations start at 16.

A new version may add operations and errors. It never changes what an operation does that existed before.

## An answer

| Part | On success | On failure |
|---|---|---|
| Label | 0 | The number of the error |
| Words | The results. Those not used are 0 | All 0, apart from word 1 after `InvalidArgument` |
| Capability | None, unless the page says so | None |

**A server answers every message that is a `call`,** also one that it does not understand.

### Errors

The numbers 1 to 99 mean the same for every server:

| Number | Error | Meaning |
|---|---|---|
| 1 | `UnknownOperation` | The server does not speak this protocol, or the protocol has no such operation |
| 2 | `InvalidArgument` | An argument is one that can never be right. Word 1 says which: its place in the page of the protocol, from 1 on. It is 0 if a word that is not used was not 0 |
| 3 | `NotFound` | What the request names does not exist |
| 4 | `NotAllowed` | The client may not do this |
| 5 | `AlreadyExists` | There is something with this name or at this address already |
| 6 | `LimitReached` | The client has used up what it may have |
| 7 | `OutOfMemory` | The computer has no free RAM left for this |
| 8 | `Gone` | The server has ended, or has ended this connection |

From 100 on, each protocol has errors of its own. If a second protocol needs one of them, the error gets a new number in the common list. The old number stays reserved, so that no program ever misreads it.

A client must expect errors that it does not know, and treat them as a failure.

## Who is asking

The root program gives each program a **number**, from 1 on. It never uses one twice, and `init` has the number 1. A program always has its own number, and never that of the one that asked for it to be started.

The number is the badge of every Endpoint capability that a program gets. So the kernel adds it to each message, the client cannot fake it, and every server knows the same program by the same number.

| Bits of the badge | Hold |
|---|---|
| 0 to 47 | The number of the program |
| 48 to 62 | The number of the Thread, for a fault. 0 as long as a program has only one |
| 63 | 1 for a fault. Only the root program gets those |

**Example:** program 12 calls a server: the badge is 12. If program 12 causes a fault, the root program gets a message with the badge `0x8000_0000_0000_000c`.

A server must not take a program's number from a word of a message when it wants to know who is asking.

## Text

A name has 1 to 24 characters from `!` to `~` in ASCII, so no space. It goes into three words, with the first character in the lowest byte of the first word, and is filled up with zeros. A zero is never followed by another character. Longer text goes through the buffer.

**Example:** `console` is the words `0x0065_6c6f_736e_6f63`, 0 and 0.

## The buffer

Four words are too few for the contents of a file. For such data, a client and a server share memory: the buffer.

1. The client asks for it once, with operation 1.
2. The server takes Pages of its own, allows this client to map them, and answers with the number for that.
3. The client maps them with that number.
4. From then on, every request can use the buffer, in both directions. The page of the protocol says what lies where.

There is one buffer for each client and server. Asking again returns the same number. It counts towards the memory of the server, so the server decides how large it is and how many it gives out. Beyond that, it answers `LimitReached`.

**The Pages always belong to the server.** A client could otherwise take them away at any moment, and the server would crash. A server must never read or write memory that belongs to a client.

**A client can change the buffer at any time,** also while the server reads it. So the server first copies what it wants to check, and then checks and uses only the copy.

**If the server ends,** the Pages are gone, and a client that touches them crashes. So programs do not use the buffer directly. Only the runtime does, and it copies the data out as soon as an answer arrives.

## Rules that keep servers running

- **Calls only go down.** Every server has its place in an order, with the root program at the bottom. A server only calls servers below itself, and never a client. The root program calls nobody. Otherwise two programs could wait for each other for ever.
- **Lower servers have higher priorities.** Otherwise a client that never waits could keep a server from running.
- **One request is a small amount of work.** The page of the protocol gives a limit, such as 256 Pages. The runtime splits larger jobs.
- **A server never waits for one client.** If an answer takes time, the server keeps the client's Reply and receives the next request with another one. A server with a fixed number of Replies answers `LimitReached` when all are in use.
- **A server trusts nothing in a message,** apart from the badge.
- **A capability that nobody asked for is deleted.** The kernel does not say of which kind it is. A server that names a slot for capabilities must empty it again if the request should not have had one.

## Hearing of something later

A server never sends a message to a client. If a client wants to hear of something, such as a key press, it sends a capability for a Notification with a request that is made for that. The capability has the Write right and a badge that the client chooses.

When it happens, the server calls `signal`, which never waits. The client then asks with an ordinary request what has happened. Several events can lead to one signal, so the client asks until there is nothing more.

## When somebody ends

**A server ends:** the kernel ends the `call` of each waiting client with `Cancelled` or `NoReply`, and later calls fail with `EmptySlot`. The runtime turns all three into `Gone`. The request may or may not have been carried out. The client can connect again, and must then expect that the server remembers nothing.

**A client ends:** the root program signals the Notification that the server has given it when it registered. The server then asks the root program which clients are gone, and frees what it has kept for them: buffers, Replies and Notifications. Numbers are never used twice, so a server cannot mix up an old client with a new one.

## Example

Program 12 asks the root program for 16 Pages that it can read and write, at any address. Memory is protocol 1, and `map` its operation 16.

| | Label | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|---|
| Request | `0x1_0010` | 0, for any address | 16 | 3, for Read and Write | 0 |
| Answer | 0 | `0x1000_0000`, the address | 0 | 0 | 0 |

The root program gets the badge 12 with the request. If the program may not have 16 more Pages, the label of the answer is 6, `LimitReached`, and all words are 0.
