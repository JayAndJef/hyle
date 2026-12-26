# Network cards

A network card sends and receives packets. Its driver is a program of its own, and knows nothing about addresses and connections: that is the task of [`net`](network.md). This page specifies how the two work together, protocol 18, version 1, and the first driver, [`virtio-net`](#virtio-net).

**`net` is the server, and the driver is its client,** for [the same reason as with keyboards](../decisions/index.md#105-the-driver-for-usb-is-a-client-of-the-keyboard-server): a driver that hangs then holds up nobody. `net` offers the service `network-cards`, and only drivers may connect to it.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** several cards at the same time, letting the card compute checksums, packets with more than 1,514 bytes, and Wi-Fi.

## Packets

A packet is an Ethernet frame without the checksum at its end. It has 14 to 1,514 bytes.

The buffer has 64 Pages. They are 128 **places** with 2,048 bytes each. A place begins with the length of its packet, in 2 bytes with the lower one first. The packet itself begins at byte 16 of the place. The bytes between them mean nothing.

| Places | Hold | Written by |
|---|---|---|
| 0 to 63 | Packets that have arrived | The driver |
| 64 to 127 | Packets to send | `net` |

**Packets can be lost.** If `net` or the driver has no room, it drops some. The protocols above notice that, as with every network.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x12_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0x12_0001` | `buffer` | The same. The buffer has 64 Pages |
| 16 | `0x12_0010` | [`listen`](#listen) | Asks for a signal when there are packets to send |
| 17 | `0x12_0011` | [`arrived`](#arrived) | Offers a card |
| 18 | `0x12_0012` | [`gone`](#gone) | Says that the card is not there any more |
| 19 | `0x12_0013` | [`cable`](#cable) | Says whether the cable is plugged in |
| 20 | `0x12_0014` | [`exchange`](#exchange) | Hands over packets in both directions |

No operation waits. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 | Capability |
|---|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 | A Notification with the Write right |
| Answer | 0 | 0 | 0 | 0 | |

It follows [the rules for signals](protocol.md#hearing-of-something-later). Errors, in order: no capability has arrived, or it cannot be signalled: `InvalidArgument` with 5. 4 other programs are clients: `LimitReached`.

## arrived

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The number of the card | 1 if the cable is plugged in, otherwise 0 | The size of the largest packet that this network takes, from 590 to 1,514 | 0 |
| Answer | 1 if `net` wants it, otherwise 0 | 0 | 0 | 0 |

The number of the card is the one that its maker has given it, with 6 bytes: the first one is the highest. `net` takes the first card, and no other one as long as that is there. If the answer is 0, the driver can offer it again, but not more than once each second. `net` also answers 0 as long as there is no `random`.

Errors, in order: the number is 0, 2^48 or more, or one for groups, with bit 40 set: `InvalidArgument` with 1. Word 2 is above 1: 2. Word 3 is no such size: 3. The caller has not called `listen` or has no buffer: `NotAllowed`. `net` has a card of this caller: `AlreadyExists`.

## gone

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The same happens if the driver ends. `net` forgets its address, and [all connections end](network.md#addresses). Error: `net` has no card of this caller: `NotFound`.

## cable

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 1 if the cable is plugged in, otherwise 0 | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

[`net` keeps its address for 5 seconds](network.md#addresses) without a cable. Errors, in order: word 1 is above 1: `InvalidArgument` with 1. `net` has no card of this caller: `NotFound`.

## exchange

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | How many packets have arrived, 0 to 64. They are at the places from 0 on | How many packets the driver can send now, 0 to 64 | 0 | 0 |
| Answer | How many packets there are to send. They are at the places from 64 on | 1 if there are more, otherwise 0 | 0 | 0 |

`net` copies the packets that have arrived before it answers, and answers what they lead to in the same request, if it can. The packets to send stay in the buffer until the next `exchange` of this driver.

**When the driver calls it:** when packets have arrived, after a signal, and when it can send again after the last answer had a 1 in word 2. If a card has fewer places than there are packets to send, the rest stays at `net`. The signal comes when there is something to send, and the last answer has not said so.

A length below 14 or above 1,514 costs only this packet, on both sides.

Errors, in order: word 1 is above 64: `InvalidArgument` with 1. Word 2: 2. `net` has no card of this caller: `NotFound`.

## If one of them ends

**If `net` ends,** the driver stays, and drops what arrives. It asks to be told when the server ends, tries to connect again every second, and then offers its card again. Without a clock, it counts with the counter of the processor and never stops trying, because nobody would wake it.

**If the driver ends,** the card can still write into its RAM. So `init` resets it first, [as after the end of `disk`](init.md#when-a-program-ends).

## virtio-net

The program `virtio-net` drives the network card of virtual computers, as "Virtual I/O Device (VIRTIO) Version 1.2" describes it in section 5.1. [`init`](init.md#network-cards) starts it, and gives it the registers of the card, an interrupt, and the card itself, as for [`disk`](disk.md#who-may-use-it). It offers no service.

- It uses queue 0 to receive and queue 1 to send, with 64 places each, or as many as the card has if that is less. A place has 2,048 bytes in RAM that the program has got [for the device](memory-server.md#device_pages). To receive, it offers the card exactly 1,526 bytes of each.
- **Before each packet stand 12 bytes** (`virtio_net_hdr`), in both directions. The driver sends them as zeros, and passes them on to nobody. The length that the card reports includes them.
- Both queues and changes of the settings of the card, such as the cable, lead to the same interrupt. After each one, the driver looks at all three.
- It asks for the features `VIRTIO_F_VERSION_1`, `VIRTIO_NET_F_MAC`, `VIRTIO_NET_F_STATUS` and `VIRTIO_F_ACCESS_PLATFORM`. Without the first two, it cannot use the card. Without the third, the cable counts as plugged in, and changes never come. Without the fourth, the card goes around the IOMMU, so the driver cannot use it with `limited=yes`. If the card offers the fourth, the driver always takes it, because section 6.1 allows the card to refuse it otherwise. Apart from the next point, it takes no other feature, so each packet stands alone and has complete checksums.
- **The largest packet** has 1,514 bytes. If the card offers `VIRTIO_NET_F_MTU` and names a size from 576 to 1,500, the driver takes this feature too, and the largest packet has 14 bytes more than this size. A larger one from `net` is dropped, because the card forbids it. One that arrives is passed on up to 1,514 bytes. Below 576, it cannot use the card. Above 1,500, it leaves the feature out, because whoever takes it must also have room for packets of that size.
- **It believes nothing that the card writes into RAM.** A place that does not belong to the card at this moment, or a length below 12 or above 1,526 bytes, means that the card is broken. Then the driver resets it, and ends with the code 1. From 12 to 25, only this packet is dropped: another computer can have sent it. What the card reports as the length of a packet that it has sent means nothing.
- If the card asks for a reset, or all places for sending are full and none gets free within 5 seconds while the cable is plugged in, it does the same. The 5 seconds begin anew when the cable comes back, and only what the card has done until the last look at it counts.

| Setting | Means | Built in |
|---|---|---|
| `interrupt` | The number of its interrupt, from 128 to 175 | 137 |
| `reset` | `yes`: only reset the card, and end. `no`: work | `no` |
| `limited` | As for [`disk`](disk.md#settings) | `no` |

| Code | Means | Can the card still write to RAM? |
|---|---|---|
| 0 | `reset=yes` has succeeded | No |
| 1 | The card is broken, or has not answered within 5 seconds | Perhaps |
| 2 | The driver cannot use this card, also because its number is impossible: 0, all bits set, or that of a group | No, unless an earlier driver has crashed |
| 3 | The program cannot start, such as when it does not get its interrupt | Perhaps, if an earlier driver has crashed |

## Example

| Step | The driver | `net` |
|---|---|---|
| 1 | `listen`, `buffer`, `arrived(0x5254_0012_3456, 1, 1514)` | 1: it wants the card. It has a question for DHCP, and signals |
| 2 | `exchange(0, 64)` | 1 packet at place 64, and 0 |
| 3 | Copies it to the card. The answer arrives, and an interrupt with it | |
| 4 | `exchange(1, 64)`, with the answer at place 0 | 1 packet, the next question to DHCP |
