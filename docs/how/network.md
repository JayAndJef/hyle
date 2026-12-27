# A page from the network

You type `fetch example.org/notes`, and the text appears. This page shows which programs take part, and what each one may do.

**Everybody can send you packets,** and make them look like anything. On Linux, the kernel reads them all, and a mistake there can give away the whole computer. In Hyle, the server `net` reads them. It is a program with no way to your files or to any hardware.

The picture shows how the first bytes come back. The connection is open already, and `fetch` has sent its question:

```mermaid
sequenceDiagram
    autonumber
    participant F as fetch
    participant N as net
    participant V as virtio-net
    participant C as Network card
    F->>N: read
    Note over N: has nothing yet, and serves others
    C-)V: interrupt: a packet is there
    V->>N: exchange: 1 packet has arrived
    Note over N: finds the connection by the ports
    N-->>V: 1 packet to send: "I have got it"
    N-->>F: 1,460 bytes
    V->>C: the packet
```

Steps 2 to 6 happen again for each group of packets that come together, with up to 64 in one step.

## The stations

| Station | What it does |
|---|---|
| `fetch` | Knows HTTP, the language of web servers. It asks for a page, and prints the answer or stores it in a file |
| `net` | Knows addresses, names and connections (TCP/IP). It sorts packets, asks again for lost ones, and gives each program only its own bytes |
| `virtio-net` | Knows the network card, but not what is in a packet. It carries packets between the card and `net` |
| `random` | Gives `net` numbers that nobody can guess. Otherwise a stranger could smuggle packets into a connection |

As with [a USB stick](usb-stick.md#why-the-driver-asks-and-not-stick), the driver asks and the server answers. So a driver that hangs never holds up `net`.

## Before the first byte

1. **After the start,** `net` asks everybody in its own network for an address (DHCP). No program has to wait for that, and neither does the shell.
2. **`fetch` asks `net` for the name** `example.org`. `net` asks a name server, and gets the address of the computer (DNS).
3. **`fetch` opens a connection** to this address. The port 80 there belongs to the web server.
4. **`net` answers with the number of a stream.** From then on, `fetch` reads and writes as with [a file or a pipe](pipes.md).

## Who may use the network

On Linux, every program may. Here, a program needs [a permission](permissions.md), and there are two:

| Permission | Allows | Who has it |
|---|---|---|
| `network` | To open connections | The tools `net`, `ping`, `host` and `fetch` |
| `listen` | To wait for connections from outside | Nobody |

You give them to a program of your own in the command line, for this one command: `allow network ./chat`. Without that, `chat` gets the answer "not allowed", and not one packet leaves the computer.

## If something breaks

| What | Then |
|---|---|
| A packet gets lost | The other side sends it again. The page only comes later |
| `net` crashes | `init` starts it again. Open connections are gone, and `fetch` says so |
| `virtio-net` crashes | `init` resets the card and starts the driver again. For `net`, the card was gone, so all open connections end |
| The processor has no good source of random numbers | The network stays off, and `log` says why |

`fetch -o notes` writes to `notes.new` first. Only when the page is complete does it take the place of `notes`.

## Example

`fetch 10.0.2.2/hello` gets a page of 24 bytes. `net` sends "I want to connect" to port 80 of 10.0.2.2, and gets "yes". `fetch` writes its question into stream 7, and reads the answer: some lines about the page, an empty line, and the page itself. The next `read` returns 0, because the web server has said that nothing more comes. `fetch` prints the 24 bytes, and closes the stream.

## What is missing

There is no encryption yet, so `fetch` refuses addresses with `https`. **Everybody on the way can read and change what you fetch.** The only driver is for the card of virtual computers. **So far, all this has been tried only in QEMU.**

## Exact pages

- [From a program to another computer](../design/net.md) shows how `net` works inside.
- [From a network cable into a program](../design/virtio-net.md) follows a packet through the driver.
- [The network](../spec/network.md) and [Network cards](../spec/network-cards.md) say what is promised.
