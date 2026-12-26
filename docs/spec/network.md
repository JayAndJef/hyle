# The network

The program `net` gives other programs connections to other computers. It is an ordinary program, offers the service `network`, and speaks protocol 17, version 1. It knows the protocols of the internet: IPv4, ARP, ICMP, UDP, TCP, DHCP and DNS. The bytes themselves go through [the driver of a network card](network-cards.md), which is a program of its own.

A connection is [a stream](streams.md), so `net` speaks protocol 5 at the same Endpoint. A program reads from a connection and writes to it as with a file.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:**

- Encryption, and so HTTPS. **Everybody on the way can read and change what goes over a connection.**
- IPv6, UDP for programs, connections within the same computer, and more than one card at a time.
- Addresses that somebody has typed in: `net` gets its own by DHCP, or has none.
- Lists of the addresses that a program may reach.
- Waiting for several connections at once.

## Who may do what

Whoever may connect to the name `network` can ask `net` something, but that alone opens no connection. There are two permissions for that, and a program can have none, one or both:

| Bit | Permission | Allows |
|---|---|---|
| 0 | `network` | `connect`, `look_up`, `ping`, `state` and `card` |
| 1 | `listen` | `listen`, and with it `accept` |

**They are passed on from creator to program,** with [`permit`](#permit), and never more than the creator has. `init` has both from the start: its number is 1. It gives both to [the shells](init.md), and a shell gives them [only to programs that need them](shell.md#programs-that-may-use-the-network). Without any, every operation of this protocol fails with `NotAllowed`, apart from `describe` and `buffer`.

**A stream needs no permission.** Whoever is [admitted](streams.md#admitting-a-program) to a connection can use it, as with every other stream.

## Limits

| What | At most |
|---|---|
| Programs that are clients at the same time | 32 |
| Connections of one program, also those that wait for an `accept` | 16 |
| Connections together | 32 |
| Listeners of one program | 4 |
| Listeners together | 8 |
| Bytes that wait in one connection, in each direction | 65,535 |

What goes above a limit fails with `LimitReached`.

**A program that sends without end takes no time from others.** `net` has its own [share of the processor's time](init.md#what-it-starts), and all connections take turns: each one sends one packet, and then the next one.

## Addresses

An address is a number of 32 bits, with the first part in the highest byte: 10.0.2.15 is `0x0a00_020f`. A port is a number from 1 to 65,535.

`net` asks for an address with DHCP as soon as there is a card whose cable is plugged in, and asks for it again before it runs out. **If the address changes or runs out, or the card is gone, all connections end** with `NoNetwork`. If only the cable is pulled out, they stay for as long as [their time limits](#time-limits) allow.

`net` uses the first name server that DHCP names, and up to two more. It opens connections only to addresses of single computers: not to 0.0.0.0/8, 127.0.0.0/8, or from 224.0.0.0 on, nor to its own address or that of all computers in its own network. For those, the answer is `InvalidArgument` with 1.

## Safety

- **`net` believes nothing that comes from outside.** Every packet can have been made by somebody who means harm. A wrong one is dropped. None can make `net` end.
- **Nobody can guess the next connection.** The first number and the own port of each connection that a program opens, and the number and port of each question for a name, come from [`random`](random.md), separately each time. Otherwise somebody who sees one connection could work out the next one, and send forged packets into it.
- **The first number of a connection from outside is weaker:** whoever may connect to a listener could work out those of others. Only encryption protects from somebody on the way in any case.
- **`net` answers nobody who has not been asked for,** with two exceptions: `ping`, and a packet for a port at which nobody listens, which is refused.
- `net` has no permission for files or devices. Whoever takes it over can read and forge what goes over the network, and nothing else.

## Time limits

| What | After |
|---|---|
| `connect` | 30 seconds without a connection: `TimedOut` |
| `look_up` | 10 seconds without an answer: `TimedOut` |
| Bytes that the other computer does not confirm | 60 seconds: the connection ends with `TimedOut` |
| A connection that nobody uses any more, but whose last bytes are still on the way | 60 seconds: `net` forgets it |

A connection on which nobody sends anything has no limit.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x11_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x11_0001` | `buffer` | The same. The buffer has 16 Pages |
| 16 | `0x11_0010` | [`permit`](#permit) | Gives permissions to a program |
| 17 | `0x11_0011` | [`connect`](#connect) | Opens a connection. **Waits** |
| 18 | `0x11_0012` | [`finish`](#finish) | Says that nothing more will be sent |
| 19 | `0x11_0013` | [`listen`](#listen) | Lets others connect to a port |
| 20 | `0x11_0014` | [`accept`](#accept) | Takes the next connection from outside. **Waits** |
| 21 | `0x11_0015` | [`stop_listening`](#stop_listening) | Ends a listener |
| 22 | `0x11_0016` | [`ends`](#ends) | Says between which addresses a connection is |
| 23 | `0x11_0017` | [`look_up`](#look_up) | Finds the addresses for a name. **Waits** |
| 24 | `0x11_0018` | [`ping`](#ping) | Measures how long an answer takes. **Waits** |
| 25 | `0x11_0019` | [`state`](#state) | Says whether there is a network, and the own address |
| 26 | `0x11_001a` | [`card`](#card) | Says which card there is, and how much went through it |

While one program waits, `net` serves all others. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The protocol has these errors of its own:

| Number | Name | Means |
|---|---|---|
| 100 | `NoNetwork` | There is no card, no cable, or no address yet. Or the connection has ended because of that |
| 101 | `Refused` | The other computer does not want this connection |
| 102 | `TimedOut` | The other computer has not answered in time |
| 103 | `Reset` | The other computer has broken the connection off |

If `random` does not answer, `connect` and `look_up` fail with `Gone`.

## permit

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The program | [The permissions](#who-may-do-what), 0 to 3 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

It works like [`admit`](streams.md#admitting-a-program): it counts from the next request of the program on, only what its creator has said counts, and the caller can take it back with [`take_back`](streams.md#take_back) as long as the program has not used it. A second `permit` for the same program replaces the first, also if that has been used already. Connections and listeners that it has by then stay.

The words 3 and 4 are kept for a list of addresses.

Errors, in order: the program is 0 or above 2^48 − 1, or is the caller: `InvalidArgument` with 1. Word 2 is above 3: 2. The caller does not have one of these permissions: `NotAllowed`. The caller has 64 admissions waiting: `LimitReached`.

## connect

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address | The port | 0 | 0 |
| Answer | The stream | 0 | 0 | 0 |

Errors, in order: [an address that `net` does not use](#addresses), or one above 32 bits: `InvalidArgument` with 1. No port: 2. The caller may not: `NotAllowed`. There are too many connections: `LimitReached`. Then `NoNetwork`, `Refused` and `TimedOut`. The own address is known only with a network, so it counts together with `NoNetwork`.

### The connection as a stream

| Request | At a connection |
|---|---|
| `read` | Waits until there is at least one byte. 0 means that the other computer has said that nothing more comes |
| `write` | Waits until there is room for at least one byte. It has worked when `net` has the bytes, and not when they have arrived |
| `kind` | 4 in word 1, for a connection, and 3 in word 2, for both directions. Word 3 is 0 |

After an error, `read` first returns what had arrived before it, and then fails with this error, each time. `write` fails with it at once. A `write` after `finish` fails with `NotAllowed`.

**When the last user is gone,** `net` still sends what it has taken, and ends the connection in the proper way. If there are bytes that nobody has read, it breaks the connection off instead, so that the other computer knows that they were lost.

## finish

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The other computer reads the end after the last byte. Reading goes on. Calling it twice changes nothing. Error: the caller is no user of this stream: `NotFound`.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The port | 0 | 0 | 0 |
| Answer | The number of the listener | 0 | 0 | 0 |

From then on, `net` accepts connections to this port, and keeps up to 4 of them until somebody calls `accept`. More are refused. The listener belongs to the caller alone, and ends with it. It works without a network too, and outlasts a change of the address. Its number is never that of a stream.

Errors, in order: no port: `InvalidArgument` with 1. The caller may not: `NotAllowed`. Somebody listens at this port: `AlreadyExists`. There are too many listeners: `LimitReached`.

## accept

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The listener | 0 | 0 | 0 |
| Answer | The stream | The address of the other computer | Its port | 0 |

It returns the oldest connection, also one that the other computer has ended in between. It waits without a limit. Errors, in order: the caller has no such listener: `NotFound`. There are too many connections: `LimitReached`.

## stop_listening

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The listener | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

`net` breaks off connections that nobody has taken. Error: the caller has no such listener: `NotFound`.

## ends

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The stream | 0 | 0 | 0 |
| Answer | The own address | The own port | The address of the other computer | Its port |

Error: the caller is no user of this stream: `NotFound`.

## look_up

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The length of the name | 0 | 0 | 0 |
| Answer | How many addresses there are, 1 to 4 | 0 | 0 | 0 |

The name is at the start of the buffer, such as `example.org`. The answer puts the addresses there, with 4 bytes each and the lowest byte first, in the order of the name server.

A name consists of parts with 1 to 63 characters each from `a` to `z`, `A` to `Z`, `0` to `9`, `-` and `_`, with dots between them, and has at most 253 characters. A dot at the end is allowed. If it is an address, such as `10.0.2.2`, `net` returns this one and asks nobody. That works without a network too.

Errors, in order: the length is 0 or above 254: `InvalidArgument` with 1. The caller may not, or has no buffer: `NotAllowed`. The text is no such name: `InvalidArgument` with 1. 8 other programs wait for a name: `LimitReached`. Then `NoNetwork`, also if DHCP has named no name server. There is no such name, or it has no address: `NotFound`. `TimedOut`.

## ping

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address | How many bytes, up to 1,024 | How many milliseconds to wait at most, 1 to 10,000 | 0 |
| Answer | How many microseconds the answer took | 0 | 0 | 0 |

`net` sends one packet, and waits for the answer with the same bytes. Errors, in order: as for `connect`, with 2 for too many bytes and 3 for the time. 8 other programs wait for an answer: `LimitReached`. Then `NoNetwork` and `TimedOut`. If a computer on the way says that the packet cannot arrive, `net` goes on waiting, because everybody can forge that.

## state

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 0: no card. 1: no cable. 2: no address yet. 3: ready | The own address, and from bit 32 on how many of its bits name the network | The address of the router, or 0 | That of the first name server, or 0 |

The words 2 to 4 are 0, unless word 1 is 3. Error: the caller may not: `NotAllowed`.

## card

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | [The number of the card](network-cards.md#arrived) | How many bytes have arrived | How many were sent | How many packets `net` has dropped, because they were wrong or there was no room |

All count from the arrival of the card. Errors, in order: the caller may not: `NotAllowed`. There is no card: `NoNetwork`.

## Settings

None. `init` starts `net` with an empty [start page](start-page.md#settings-for-servers).

## If something ends

| Ends | Then |
|---|---|
| `net` | All connections and listeners are gone, and its clients get [`Gone`](protocol.md#errors). `init` starts it again |
| The driver of the card | [The card is gone](network-cards.md#gone). When it comes back, DHCP begins again |
| `clock` | `net` sets its alarms again at the new one. Without a clock, everything stands still until there is one |
| `random` | `net` connects to the new one at the next request that needs it |

## Example

Program 30, `fetch`, reads a page from the computer 10.0.2.2.

| Step | Request | Answer |
|---|---|---|
| 1 | The shell: `permit(30, 1)` | Success |
| 2 | `connect(0x0a00_0202, 80)` | Stream 7 |
| 3 | `write(7, 38)`, with `GET / HTTP/1.0` and more in the buffer | 38 |
| 4 | `read(7, 65536)` | 1,460. There can be more |
| 5 | `read(7, 65536)` | 212 |
| 6 | `read(7, 65536)` | 0: the end |
| 7 | `close(7)` | Success |
| 8 | `listen(80)` | `NotAllowed`: it has only the permission `network` |
