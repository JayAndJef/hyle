# The network

The program `net` gives other programs connections to other computers. It is an ordinary program, offers the services `network` and `network-listen`, and speaks protocol 17, version 1. It knows the protocols of the internet: IPv4, ARP, ICMP, UDP, TCP, DHCP and DNS. The bytes themselves go through [the driver of a network card](network-cards.md), which is a program of its own.

A connection is [a stream](streams.md), so `net` speaks protocol 5 at the same Endpoint. A program reads from a connection and writes to it as with a file.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:**

- Encryption, and so HTTPS. **Everybody on the way can read and change what goes over a connection.**
- IPv6, UDP for programs, connections within the same computer, and more than one card at a time.
- Addresses that somebody has typed in: `net` gets its own by DHCP, or has none.
- Putting fragments of packets together. `net` drops them.
- A router outside of the own network, as some providers of servers have it (a mask of 32 bits).
- Noticing that packets are too large for a part of the way ("Path MTU Discovery"). Behind some tunnels, a connection opens and then stands still.
- Lists of the addresses that a program may reach.
- Connecting, accepting and looking up names without waiting. Only [reading and writing](#the-connection-as-a-stream) can do that.
- Handing a connection to a program that may not use the network itself.
- Protection of a listener from strangers who open connections and then do nothing. The program behind it can end those.
- Limits for a program together with all that it has started. Such a group can take all connections.

## Who may do what

There are two permissions. Each one is a name that a program may [connect to](process-server.md#services):

| Name | Allows |
|---|---|
| `network` | `connect`, `look_up` and `ping` |
| `network-listen` | `listen`, and with it `accept` |

**The creator of a program gives them,** with [`allow`](process-server.md#allow) at the root program, and only if it has them itself. `init` allows both to [the shells](init.md), and a shell allows them [only to programs that need them](shell.md#programs-that-may-use-the-network).

Both names lead to the same server, so a program connects to the one that it has. `net` asks the root program which of the two each new client [may use](process-server.md#may_connect), once, because that never changes. **So nobody has to tell `net` anything, and the permissions survive its crash.** All other operations work with either name.

## Limits

| What | At most | Above that |
|---|---|---|
| Programs that are clients at the same time | 32 | `buffer` fails with `LimitReached`, and so does every operation of a program without a buffer, also `describe`. The driver of a card does not count |
| Programs that wait for an answer at the same time | 30 | `LimitReached`. Of these, 8 can wait for a name and 8 for a `ping` |
| Connections of one program | 16 | `connect` fails with `LimitReached`. From outside, more are refused for this program |
| Connections together | 32 | The same |
| Of these, connections from outside | 16 | More are refused, so that strangers cannot use up all |
| Listeners of one program | 2 | `LimitReached` |
| Listeners together | 4 | `LimitReached` |
| Connections that wait for one listener | 4 | More are refused |
| Bytes that wait in one connection, in each direction | 65,535 | `write` waits, and the other computer too |
| Bytes of one program that have arrived, and that it has not read after the end of the connection | 1,048,560 | `connect` fails with `LimitReached`, and connections from outside are refused, until it reads them or closes a stream. What counts is how many there are at this moment |
| The same, together | 2,097,120 | The same, for all programs |

**A connection counts until both sides have ended it,** for the program that has opened or accepted it. That includes those that wait for an `accept`, those that are not open yet, those that have ended before somebody has accepted them, and those that nobody uses any more, but whose [last bytes or end](#time-limits) are still on the way. After that, TCP keeps the memory of it for 10 more seconds, in case of late packets. This does not count, and the oldest such memory goes first if there is no room.

**A half-open connection makes room at once.** If somebody wants to connect and a limit is reached, `net` forgets the oldest connection from outside that is only half open, if there is one that counts towards the same limit. Otherwise it refuses. So a stranger who begins a few connections and leaves them half open keeps nobody out. **One who begins very many still can:** four new ones push out an honest one whose answer is still on its way. With a way of 50 ms there and back, about 80 in each second are enough. One who opens them all and then stays silent can too. Both only harm programs that [listen](#listen).

**All connections take turns:** each one that has something to send may send one packet, before the first one may send again. What a server cannot promise is in [Processor time](processor-time.md): a program that sends without end can use up the share of `net`, and the others then wait longer.

## Addresses

An address is a number of 32 bits, with the first part in the highest byte: 10.0.2.15 is `0x0a00_020f`. A port is a number from 1 to 65,535.

`net` asks for an address with DHCP as soon as there is a card whose cable is plugged in, and asks for it again before it runs out. It takes only an answer with a mask. If the answer does not say how long the address holds, that is 1 hour. **If the address changes or runs out, or the card is gone, all connections end** with `NoNetwork`.

**If the cable is pulled out, `net` waits for 5 seconds.** Requests are taken as before in this time, and wait. The driver gets no packets to send. If it is back by then, nothing has happened. Otherwise the address is gone, as with a missing card: it can be another network when the cable comes back. Then DHCP begins from the start.

`net` uses the first three name servers that DHCP names. It opens connections only to addresses of single computers: not to 0.0.0.0/8, 127.0.0.0/8, or from 224.0.0.0 on, nor to its own address or that of all computers in its own network. For those, the answer is `InvalidArgument` with 1.

## Names

`net` asks one name server after the other, for 2 seconds each, and begins again with the first one. After 10 seconds together, `look_up` fails with `TimedOut`, also if some have refused and only one was silent. Only the one that was asked last can answer: each question has a number and a port of its own.

| Answer of a name server | `net` |
|---|---|
| Addresses | Returns up to 4 |
| There is no such name, or it has no address | `NotFound`, without asking another one |
| It cannot answer, or refuses to | Asks the next one at once. If all have answered like this, the result is `NoAnswer` |
| Anything else, such as another number, another question, or from another computer or port | Drops it, and goes on waiting. Capital and small letters count as equal |

If the answer says that the name stands for another one, the addresses of that one count, if they are in the same answer. `net` keeps no names for later.

## The own address

It comes from DHCP, for a limited time. After half of it, `net` asks the same DHCP server to go on, and after 7/8 of it any other one. **If an answer names another address, `net` drops it,** because all connections would end. If the time is over without a fitting answer, there is no network any more, and `net` begins again from the start.

## Safety

- **`net` believes nothing that comes from outside.** Every packet can have been made by somebody who means harm. A wrong one is dropped. If one makes `net` crash all the same, that is a mistake in Hyle. `init` then starts it again, but after 5 crashes within a minute, the network stays off.
- **An answer to `ping` proves little.** Its number counts up, so somebody who can send packets to this computer can forge one.
- **Nobody can guess the next connection.** The first number of each connection, also of those from outside, the own port, and the number and port of each question for a name come from [`random`](random.md), separately each time. Otherwise somebody who sees one connection could work out the next one, and send forged packets into it. Own ports lie from 49,152 to 65,535, and no two connections have the same one.
- **It listens to DHCP only while it has asked something,** and drops every such packet whose sender is not the address of a single computer. Still, **everybody in the same network can answer DHCP,** and so become the router and the name server. That is so for nearly all systems. Only encryption helps.
- **It answers a stranger only** to ARP, to `ping` at its own address, at a port at which somebody listens, and to say that it does not take a packet: at every other port except that of DHCP (68), and for unknown protocols. It answers nothing that was sent to all computers, apart from ARP.
- `net` has no permission for files or devices. Whoever takes it over can read and forge what goes over the network, and make programs wait that use it. `init` and the shells ask it nothing.

## Time limits

| What | After |
|---|---|
| `connect` | 30 seconds without a connection: `TimedOut` |
| A connection from outside that is only half open | 5 seconds: `net` forgets it |
| Bytes or [the end](#finish) wait for the other computer to confirm them, and nothing at all comes from it | 60 seconds: the connection ends with `TimedOut` |
| A connection that nobody uses any more, but whose last bytes are still on the way | 60 seconds in all: `net` breaks it off |

**A computer that can take only very small packets** still gets up to 48 bytes in each. Otherwise a stranger could make `net` send thousands of packets for one page.

**A connection on which nobody sends anything has no limit.** Neither has one whose other computer answers, but takes no more bytes at the moment: it can be busy.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x11_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x11_0001` | `buffer` | The same. The buffer has 16 Pages |
| 16 | `0x11_0010` | [`connect`](#connect) | Opens a connection. **Waits** |
| 17 | `0x11_0011` | [`finish`](#finish) | Says that nothing more will be sent |
| 18 | `0x11_0012` | [`listen`](#listen) | Lets others connect to a port |
| 19 | `0x11_0013` | [`accept`](#accept) | Takes the next connection from outside. **Waits** |
| 20 | `0x11_0014` | [`stop_listening`](#stop_listening) | Ends a listener |
| 21 | `0x11_0015` | [`ends`](#ends) | Says between which addresses a connection is |
| 22 | `0x11_0016` | [`look_up`](#look_up) | Finds the addresses for a name. **Waits** |
| 23 | `0x11_0017` | [`ping`](#ping) | Measures how long an answer takes. **Waits** |
| 24 | `0x11_0018` | [`state`](#state) | Says whether there is a network, and the own address |
| 25 | `0x11_0019` | [`card`](#card) | Says which card there is, and how much went through it |

While one program waits, `net` serves all others. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The protocol has these errors of its own:

| Number | Name | Means |
|---|---|---|
| 100 | `NoNetwork` | There is no card, no cable, or no address yet. Or the connection has ended because of that |
| 101 | `Refused` | The other computer does not want this connection |
| 102 | `TimedOut` | The other computer has not answered in time |
| 103 | `Reset` | The other computer has broken the connection off |
| 104 | `NoAnswer` | No name server could answer the question |

If `random` does not answer, `connect` and `look_up` fail with `Gone`.

## connect

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address | The port | 0 | 0 |
| Answer | The stream | 0 | 0 | 0 |

Errors, in order: [an address that `net` does not use](#addresses), or one above 32 bits: `InvalidArgument` with 1. No port: 2. The caller may not: `NotAllowed`. There are [too many connections](#limits): `LimitReached`. Then `NoNetwork`, `Refused` and `TimedOut`. The own address is known only with a network, so it counts together with `NoNetwork`.

### The connection as a stream

| Request | At a connection |
|---|---|
| `read` | Waits until there is at least one byte. 0 means that the other computer has said that nothing more comes. If it sends more all the same, `net` drops that and does not confirm it, so 0 stays 0 |
| `write` | Waits until there is room for at least one byte. It has worked when `net` has the bytes, and not when they have arrived |
| `kind` | 4 in word 1, for a connection, and 3 in word 2, for both directions. Word 3 is 0 |
| `read_now`, `write_now` | The same as `read` and `write`, but `NotYet` instead of waiting |
| `ready` | Whether `read` and `write` would not wait. So a connection is ready for writing after `finish` or an error too. The other end is gone if nothing comes and nothing can be sent any more. If the other computer has only said that nothing more comes, it is not |

**After an error,** `read` first returns what had arrived before it. That also goes for `NoNetwork`. Then it fails with this error, each time. If the other computer had said before the error that nothing more comes, it returns 0 instead. `write` fails with the error at once, also one that waits. A `write` after `finish` fails with `NotAllowed`, also after an error, and so does one that waits while another program calls `finish`.

**When the last user is gone,** `net` still sends what it has taken, and ends the connection in the proper way. If there are bytes that nobody has read, or if more arrive later, it breaks the connection off instead, so that the other computer knows that they are lost.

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

From then on, `net` accepts connections to this port, and keeps [up to 4 of them](#limits) until somebody calls `accept`. The listener belongs to the caller alone, and ends with it. It works without a network too, and outlasts a change of the address. Its number is never that of a stream.

Errors, in order: no port: `InvalidArgument` with 1. The caller may not: `NotAllowed`. Somebody listens at this port: `AlreadyExists`. There are 4 listeners: `LimitReached`.

## accept

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The listener | 0 | 0 | 0 |
| Answer | The stream | The address of the other computer | Its port | 0 |

It returns the oldest connection, also one that has ended in between, for whatever reason. `read` then says what has happened. It waits without a limit. Errors, in order: the caller has no such listener: `NotFound`. It is a user of 64 streams, or 30 programs wait: `LimitReached`. A connection that waits counts already, so none can be too many here.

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

Errors, in order: the length is 0 or above 254: `InvalidArgument` with 1. The caller may not, or has no buffer: `NotAllowed`. The text is no such name: `InvalidArgument` with 1. 8 other programs wait for a name: `LimitReached`. Then `NoNetwork`, also if DHCP has named no name server, and [`NotFound`, `NoAnswer` and `TimedOut`](#names).

## ping

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The address | How many bytes, up to 548 | How many milliseconds to wait at most, 1 to 10,000 | 0 |
| Answer | How many microseconds the answer took | 0 | 0 | 0 |

`net` sends one packet, and waits for the answer with the same bytes. The time of the answer runs from when the packet goes to the card, so finding out which computer comes next (ARP) does not count. Errors, in order: as for `connect`, with 2 for too many bytes and 3 for the time. 8 other programs wait for an answer: `LimitReached`. Then `NoNetwork` and `TimedOut`. If a computer on the way says that the packet cannot arrive, `net` goes on waiting, because everybody can forge that.

## state

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 0: no card. 1: no cable. 2: no address yet. 3: ready | The own address, and from bit 32 on how many of its bits name the network | The address of the router, or 0 | That of the first name server, or 0 |

The words 2 to 4 are 0, unless word 1 is 3. During the 5 seconds after the cable is pulled out, word 1 is still 3. If it was 2 before, it is 1 at once. It has no other errors.

## card

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | [The number of the card](network-cards.md#arrived) | How many bytes have arrived | How many were sent | 0 |

Both count whole packets, from the arrival of the card on. Error: there is no card: `NoNetwork`.

## Settings

None. `init` starts `net` with an empty [start page](start-page.md#settings-for-servers).

## If something ends

| Ends | Then |
|---|---|
| `net` | All connections and listeners are gone, and its clients get [`Gone`](protocol.md#errors). `init` starts it again, and they can go on with new ones |
| The driver of the card | [The card is gone](network-cards.md#gone). When it comes back, DHCP begins from the start |
| `clock` | `net` sets its alarms again at the new one, for the full time. A `connect` that waits gets 30 new seconds, however long there was no clock. Without a clock, no time limit works, and nothing is sent again that got lost. `net` looks for a new one with the next message or signal |
| `random` | `net` connects to the new one at the next request that needs it. Until then, `connect` and `look_up` fail, and connections from outside are refused. If there is no good source any more, `init` [ends the network](init.md#network-cards), with all connections |

**At the start, `net` takes no card before `random` is there.** It tries to connect each time a driver offers one, which is once each second. Until then, `state` returns 0. `net` itself never waits for a server to appear, and serves everybody meanwhile. It does call `random` and waits for the answer. If `random` hangs there, `net` hangs too.

## Example

Program 30, `fetch`, reads a page from the computer 10.0.2.2.

| Step | Request | Answer |
|---|---|---|
| 1 | The shell at the root program: `allow(30, "network")` | Success |
| 2 | `connect(0x0a00_0202, 80)` | Stream 7 |
| 3 | `write(7, 38)`, with `GET / HTTP/1.0` and more in the buffer | 38 |
| 4 | `read(7, 65536)` | 1,460. There can be more |
| 5 | `read(7, 65536)` | 212 |
| 6 | `read(7, 65536)` | 0: the end |
| 7 | `close(7)` | Success |
| 8 | `listen(80)` | `NotAllowed`: the shell has not allowed it `network-listen` |
