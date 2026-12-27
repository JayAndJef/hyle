# Design: from a program to another computer

`net` gives programs connections to other computers. This page follows a connection from `connect` to the card, and explains the parts of the server on the way. [The network](../spec/network.md) says what it promises, and [Network cards](../spec/network-cards.md) how it works together with the driver.

**Not tested:** no real card and no real computer has been used yet. Many tests connect it to a second copy of the same library on paper, so both could misunderstand TCP in the same way. Others make each packet by hand, and know only the pages. **Known limits:**

- If the router is outside of the own network, as in some clouds with a mask of 32 bits, `net` finds no way out. The library ignores what such a router says about its card.
- The first answer to a `ping` or a wrong port can get lost, because `net` does not know the card of the stranger yet.
- Without the server `clock`, nothing is sent again that got lost, and no time limit ends. [With a new one](#time-limits-and-a-new-clock), all of them begin again.
- A connection on which many bytes get lost is slow: the library sends all of them again, and not only the missing ones.

## The parts

Look at the middle row: only `stack` calls the library. An arrow means that packets go this way:

```mermaid
flowchart LR
    driver["The driver"]:::device --> sort["sort"]
    sort --> parts["connections, names, pings, dhcp"]
    parts --> stack["stack, with smoltcp"]
    sort --> stack
    stack --> queue["queue"]
    queue --> driver
    programs["Programs"] --> server["server"]
    server --> parts
```

| Module | Does |
|---|---|
| `server` | Answers programs and the driver. It alone knows who waits for what |
| `sort` | Looks at each packet from outside first. Drops everything that is damaged, that is not for this computer alone, or whose sender cannot be real |
| `connections` | Connections and listeners: limits, time limits, and why each one has ended |
| `names`, `pings` | Questions for names and `ping`. The library only sends them. The answers never reach it |
| `dhcp` | The own address |
| `stack` | Lets the library `smoltcp` work, and is the only part that does |
| `neighbors` | Asks with ARP which card belongs to an address |
| `refusals` | Corrects what the library answers when it refuses a packet |
| `queue` | 128 places for packets that wait for the driver |
| `clock` | The time |

Everything apart from the small program in `src/bin/server.rs` makes no system call. So all of it is tested on Linux.

**After each message, one function looks at everything:** time limits, answers for those who wait, packets to send, [signals for those who do not wait](#programs-that-do-not-wait), and the next alarm. A part never calls another one to say that something has changed. So nobody can be forgotten. What that costs is not measured yet.

## Example: `connect`

Program 30 calls `connect(10.0.2.2, 80)`. `net` has the address 10.0.2.15, and has never talked to 10.0.2.2.

| Step | What happens | Packets to the driver |
|---|---|---|
| 1 | `server` checks the permission, the limits and the address. `connections` gets 32 random bytes from `random`, chooses a free port, and makes a socket with two buffers of 65,535 bytes. The request waits | |
| 2 | `neighbors` asks who has 10.0.2.2. The library asks the same. `net` signals the driver | ARP twice, with 42 bytes each |
| 3 | The driver calls `exchange`, and later hands over the answer. The library sends the first packet of the connection | SYN, 66 bytes |
| 4 | The other computer answers. `sort` finds nothing wrong, and `connections` finds the connection by its ports and addresses | ACK, 54 bytes |
| 5 | The connection is open. Program 30 gets the number of its stream | |

The answer to the driver in steps 3 and 4 already has the next packet. So each step costs one request, and no signal. A test compares this table with the real packets: `the_example_of_the_design_page_is_true`.

## Programs that do not wait

A program can ask with [`read_now`, `write_now` and `ready`](../spec/streams.md#requests-that-do-not-wait) instead. If a connection is not ready, `net` remembers the question, and signals the program later. For program 30 with stream 7:

| Step | What happens | Remembered |
|---|---|---|
| 1 | Program 30 calls `listen` of the protocol for streams, with its Notification. `net` signals it at once, as a test | Nothing |
| 2 | `read_now(7, 65536)`: nothing has arrived, so the answer is `NotYet` | Stream 7, reading |
| 3 | The driver hands over a packet with 1,460 bytes for this connection. At the end of this request, `net` signals program 30 | Nothing |
| 4 | `read_now(7, 65536)`: 1,460 | Nothing |

- **`server` looks at all remembered questions last,** after each request and each signal. By then, those who wait in `read` have got their bytes, and packets to send have made room.
- **It asks the same two functions as for `read` and `write`,** `Connections::can_read` and `Connections::room`. So "ready" always means that `read` or `write` would not wait.
- **There are at most 2,048 questions:** 32 programs, 32 connections, and 2 directions. A connection that has ended is always ready, so no question about it stays.
- **The other end is gone** only when the connection has ended in both directions, or with an error. If the other computer has only said that nothing more comes, it can still take bytes.

`connect`, `accept`, `look_up` and `ping` always wait. A program that calls one of them hears nothing else meanwhile.

**Slots:** a program can hold at most 255 capabilities, and `net` keeps one Notification for each program that listens.

| Slots | For |
|---|---|
| 5 | The drivers. There can be 4, and one more slot is there to look at the Notification of a fifth one before refusing it |
| About 40 | The Endpoint, 31 Replies, the own Notification, and the way to `clock` |
| All others, more than 180 | The programs with connections. There can be 32 |

So the slots cannot run out, and neither side can take those of the other. If they did, `listen` would fail with `LimitReached`, and all other requests would go on working.

## The way of a packet from outside

1. `server` copies it out of the buffer of the driver. From then on, the driver cannot change it any more.
2. `sort` checks all lengths and checksums, and both addresses. It drops fragments and everything that was sent to a group or to all computers, apart from ARP and the answers of DHCP.
3. What is left goes to the part that waits for it:

| Packet | Goes to |
|---|---|
| From port 67 to port 68 of UDP | `dhcp`, and never to the library, which would answer that nobody is there |
| To the port of a question for a name | `names` |
| An answer to `ping` | `pings` |
| TCP | `connections`, which passes it to the library and then looks at what has changed |
| All other UDP, unknown protocols, a `ping` from outside | The library, which refuses or answers it |

## A connection from outside

The library would need a socket that waits for each connection, with 128 KiB of memory even if nobody comes. So `net` has none. If the first packet of a connection comes to a port with a listener:

1. `connections` checks all four limits. If one is reached, the oldest half-open connection that counts towards it has to go. If there is none, the library refuses the packet.
2. It makes a socket and lets it listen.
3. **The packet goes through a second interface of the library that lives only for this packet,** with new random numbers. The library takes the first number of a connection from there. With the usual interface, somebody could work out the next one after a few connections.

`connect` uses such an interface too.

## What the library does not do for us

[Decision 109](../decisions/index.md#109-the-network-is-one-server-with-tcpip-from-smoltcp-0140) names what we knew before. The tests have shown more:

| The library | So `net` |
|---|---|
| Asks for a card with ARP only once each second for all connections together, and always for the first one that needs it. A program that connects to an address at which nobody is would keep all others waiting | Asks by itself, once each second for each address |
| Goes back to the first byte without confirmation after a loss, and gives its confirmations a number from there. The other computer drops these. If both do that at once, the connection stands still for ever | Corrects the number of packets without bytes, right before the driver gets them (`Connections::correct`) |
| Takes bytes that come after the end of the other computer, confirms them, and hands them out | Remembers the number of the end, and cuts off what lies behind it (`Connection::check_end`). An end before bytes that are there already is a lie, so that packet is dropped |
| Drops a packet whose bytes are all there already, and the end in it too | Passes on only the end |
| Changes the header of a packet that it refuses with ICMP: options and the number of the packet are missing | Puts the first 548 bytes of the packet there, as they arrived (`refusals::correct`) |
| Refuses a packet without a confirmation by one that confirms nothing. The other computer cannot know what is meant | Adds the right confirmation, as RFC 9293 wants it (section 3.10.7.1) |
| Sends the end when all bytes are sent, whether there is room or not. But the end takes a number like a byte (RFC 9293, 3.4) | Tells the library of the end only when there is room for it (`Connection::close`). [More about that](#the-end-needs-room) |
| Sends a full packet again after three equal confirmations, also if the other computer takes less | Counts these itself if there is room for less than 1,460 bytes, and sends a copy of the first bytes on their way. The library hears of a confirmation only if it does not know it yet, for example because it has dropped the packet that said so first |
| Drops bytes if their packet confirms less than an earlier one. But packets can overtake each other | Changes the confirmation of such a packet to the newest one (`Connections::raise`) |
| Takes a RST with any number inside the window, so somebody who knows the ports can guess one | Passes on only a RST with exactly the next number. For another one inside the window, the library asks the other computer once more, at most once each second (RFC 5961, 3.2) |
| Waits twice as long each time before it asks a computer that takes no more bytes, up to 60 seconds. That is as long as the limit for silence, so a busy computer would seem gone | Passes a copy of a late answer to the library first, in which there is room for one byte. Then the library begins again with short times |

Four traps lead to a panic in the library, or to a lost connection. The code avoids each at one place: a sender that is no single computer (`sort`), a socket that does not exist (`stack`), a packet to all computers at a port with a listener (`sort`), and a change of the own address, which clears the buffers of all connections (`connections` takes the bytes out first).

**Its client for DHCP is not in use.** It does not say why it drops an answer, and ignores the router if a server names two. `dhcp` uses only the functions for the format.

| Feature of the library | For |
|---|---|
| `alloc`, `medium-ethernet`, `proto-ipv4` | The base |
| `proto-dhcpv4`, `proto-dns` | The formats of DHCP and of questions for names |
| `socket-tcp`, `socket-tcp-reno` | TCP, and sending less when packets get lost |
| `socket-udp`, `socket-icmp` | Sending questions and `ping` |
| `auto-icmp-echo-reply` | Answering a `ping` from outside |
| `assembler-max-segment-count-32` | Up to 32 gaps in what has arrived. The usual 4 are too few for a bad line |
| `iface-neighbor-cache-count-64` | Remembering 64 cards. `net` has at most 49 sockets at once |

## The end needs room

A program calls `finish`, but the other computer has room for the last bytes and for nothing else. Then `net` waits, and the library believes that more bytes could follow. **Nothing that was held back can be forgotten,** because the library never believes that it is on its way:

| What comes next | What `net` does |
|---|---|
| A confirmation with more room | It tells the library of the end, which sends it at once, and again if it gets lost |
| Bytes are still on their way, and nothing comes | The library sends them again |
| All bytes are confirmed, but there is no room at all, and nothing comes for 15 seconds | The message about new room can have got lost. So `net` sends the end as a question, and again every 15 seconds. The library does not know of it |
| The other computer takes the end from such a question | It tells the library of the end first, and then passes on the confirmation |
| Nothing comes for 60 seconds, not even an answer to a question | The connection ends with `TimedOut` |

## Time limits and a new clock

Without the server `clock`, nobody wakes `net`. So the time for all limits stands still from the moment at which the clock is gone. When there is a new clock, **every limit begins again with its full time:** `connect`, names, `ping`, half-open connections, silence, the cable and DHCP. Otherwise a `connect` could fail at once, although the other computer never had a chance to answer.

- `clock` notices that there is a new one. `server` then calls `begin_again` for each part.
- **The own address** gets its full time again too. But nobody knows how much of it has really passed, so `dhcp` asks its server at once.
- `ping` measures with the counter of the processor, which goes on without a clock.

## Nobody takes more than their part

- **Turns.** The library lets each socket send one packet in each round. `net` begins a round only if the queue has room for one packet of each socket.
- **Answers to strangers** can fill only 32 of the 128 places in the queue. Above that, they are dropped.
- **Bytes that nobody has read** stay after a connection has ended, but the connection does not count any more. So a program could collect them. `net` gives it no new connection if it has 1,048,560 of them, which is 16 full connections, and nobody one above twice that.
- **Memory.** Before `net` adds anything to a list for somebody, it makes sure that 16 KiB are free. If not, the request fails with `LimitReached`, or the packet is dropped.

## Memory

Measured on Linux with the heap of the runtime, and with the program built for release. One Page has 4,096 bytes:

| What | Pages |
|---|---|
| The program and its stack | 141 |
| Its heap, without a card | 96 |
| Its heap with 32 connections, 8 questions for names and 8 `ping`s, whether bytes wait or not | 1,120 |
| The same, if 32 more connections have ended and nobody has read their bytes | 1,632 |
| The most in this measurement: these 32 end too | 1,648 |
| The buffers of 32 programs | 512 |
| The buffer of each driver, of which there can be 4 | 64 |

PageTables add about 20 more, which is an estimate. **So `net` needs about 260 Pages at the start, 1,860 with everything in use and one driver, and 2,580 in the worst case,** with four drivers. So `net.memory = 2700` is enough for everything that was measured.

**Not in this measurement:** the questions of [programs that do not wait](#programs-that-do-not-wait), and the larger limits of 64 streams and 256 admissions for each program. They need the same heap. If it is full, a request fails with `LimitReached`.

With less, it keeps working. In 48 random sequences with a heap of at most 96, 200, 500 or 16,000 Pages, the server never ended and no bytes went to the wrong program. With 96 Pages no connection could be opened, but names and `ping` still worked. With 500, slightly fewer were opened than with 16,000. What lacked memory failed with `LimitReached`.

The heap never gets smaller, but uses its memory again. These measurements are not part of the tests in the repository, because a heap that counts needs `unsafe`.
