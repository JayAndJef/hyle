# Design: from a network cable into a program

This page follows a packet from the network card to the server `net`, and one in the other direction. It is for readers who know Rust, but have never written a driver. [Network cards](../spec/network-cards.md) says what the driver `virtio-net` promises. [From the disk into a program](disk.md) explains registers, RAM for devices and interrupts, and how a driver finds the registers. All that is the same here.

**Not done:** nothing starts this driver yet, and nobody has tried it with the card of QEMU. Its tests use a card on paper. Real computers have other cards. **Without an [IOMMU](../spec/device-spaces.md), nothing limits where the card writes in RAM.**

## Who takes part

Each arrow shows which way a packet goes. The two buffers in the middle are RAM:

```mermaid
flowchart LR
    card["The card"]:::device -->|"64 places"| receive["RAM to receive"]
    receive --> driver["virtio-net"]
    driver --> send["RAM to send"]
    send -->|"64 places"| card
    driver -->|"places 0 to 63"| net["net"]
    net -->|"places 64 to 127"| driver
```

The driver copies every packet between the RAM that it shares with the card and [the buffer](../spec/protocol.md#the-buffer) that it shares with `net`. Without this copy, the card could write into the memory of `net`, and `net` could change a packet while the card reads it.

`virtio-net` consists of these libraries:

| Library | Knows |
|---|---|
| `user/virtio` | What all virtio devices have in common: finding the registers, and getting ready |
| `user/driver-clock` | How to measure time and set an alarm, also while there is no clock |
| `user/virtio-net` | Packets, both queues, and how to deal with `net` |

## The two queues

A card has one queue to receive and one to send. Each has the three parts that [the page about the disk](disk.md#the-queue) describes. Two things are simpler than there:

- **One descriptor is one packet.** Descriptor 5 always leads to place 5. So the driver needs only one bit for each place, which says whether the card has it.
- **The queue to receive is full at the start.** The driver gives the card all 64 places in advance, because nobody knows when a packet comes. A place comes back with a packet in it. The driver copies that, fills the place with zeros, and gives it to the card again.

The queue to send is empty at the start. A place belongs to the card from the moment at which the driver puts a packet there until the card has sent it.

## One round

Something wakes the driver: the card, `net`, an alarm, or the end of another program. Each time, it does the same steps. It does not look at who it was, so it misses nothing if several things come together.

1. It reads the status of the card, and whether the cable is plugged in.
2. It takes back the places whose packets the card has sent.
3. If it has no server, it connects, offers the card, or waits for the next second. If the cable has changed, it tells `net`.
4. It takes all packets that have arrived. If `net` has the card, they go into its buffer. Otherwise they are dropped.
5. It calls [`exchange`](../spec/network-cards.md#exchange) if there is a reason, and gives the card what `net` wants to send.
6. It sets the alarm for the next thing that is due.

**A round never waits, and has at most 64 packets in each direction.** The card gets its places back only after the driver has taken all that have arrived. So a card that is very fast cannot keep the driver in step 4. If `net` has more to send, the driver does another round, but first it takes the signals that have come meanwhile.

## What the driver does not believe

The card can write into the RAM that it shares with the driver at any time. Because of a mistake, or on purpose, it could lead a driver to a wrong place. The driver uses only three numbers from there:

| Number | What is right | Otherwise |
|---|---|---|
| How many places are finished | At most as many as the card has | The card is broken |
| Which place it is | One that the card has now | The card is broken |
| How many bytes it has written | From 12 to 1,526 | The card is broken. From 12 to 25, only this packet is dropped |

For the queue to send, the last number means nothing, because the card writes no packets there. The driver ignores it.

If the card is broken, the driver resets it, waits until that is done, and ends with the code 1. `init` starts a new one.

**`net` gets the same mistrust.** It can change its buffer while the driver reads there. So the driver copies the whole place first, and looks for the length only in the copy. After an answer that breaks the protocol, it forgets the server, and connects again a second later. If it is still the same server, that says that it has the card already. Then the driver takes it back with `gone`, and offers it anew.

**A packet from `net` can be too large for the network,** if the card has named a size. The driver drops it, because a card may rely on that.

**Nobody gets old bytes.** The driver always writes a whole place of 2,048 bytes, with zeros around the packet. So a card that says it has written 1,526 bytes, but has written only 100, leaves zeros in the rest, and not a part of an older packet.

## Times

| What | How long | Then |
|---|---|---|
| A reset | 5 seconds | The card is broken |
| All places for sending are full, the cable is plugged in, and none gets free | 5 seconds | The card is broken |
| There is no `net`, or it does not want the card | 1 second | The driver tries again |

**Before the driver calls the card broken, it looks at it once more.** `net` can take long for an answer, and the card can have sent something meanwhile, or lost its cable. When the cable comes back, the 5 seconds begin anew.

If nothing of this runs, the driver sets no alarm and sleeps, also without a clock.

**Without a clock, nobody would wake the driver when something is due.** So it does not sleep then. It counts with the counter of the processor, and looks every 20 ms whether there is a clock again. That lasts as long as there is neither a clock nor a `net` that wants the card. It costs processor time, but at most [the share of this program](../spec/init.md#what-it-starts), which is a hundredth. Between two looks, it lets others with its priority run.

## Memory

| For | Pages |
|---|---|
| The two queues | 2 |
| 64 places to receive, with 2,048 bytes each | 32 |
| 64 places to send | 32 |
| **RAM for the card** | **66, which is 264 KiB** |

The places come in pieces of 4 Pages, so with the queues there are 18 ranges of [the 63 that a program can have](../spec/memory-server.md#device_pages). A card with smaller queues needs less.

[The limit of the program](../spec/memory-server.md#the-limit) must also have room for what every program costs, which is 80 Pages with its stack, for its file with about 91, for [the device](../spec/process-server.md#give_device) with 12, and for a few PageTables. Together that is about 260. The buffer belongs to `net`, and costs only 2.

## Example: a question and its answer

`net` asks for an address with DHCP. The packet has 300 bytes. The RAM to send begins at `0x0123_4000` for the card.

| Step | Who | Does |
|---|---|---|
| 1 | `net` | Signals. The driver calls `exchange(0, 64)`, and hears that there is 1 packet at place 64 |
| 2 | Driver | Copies byte 131,072 to 133,119 of the buffer, and finds the length 300. Place 0 to send is free |
| 3 | Driver | Writes 12 zeros, the packet and 1,736 zeros to `0x0123_4000`. Descriptor 0 says: this address, 312 bytes, the card may only read |
| 4 | Driver | Puts 0 into the available ring, counts, and writes 1, the number of the queue, to the notify register |
| 5 | Card | Sends the packet, writes "descriptor 0" into the used ring, and interrupts. In the next round, the driver has place 0 again |
| 6 | Card | The answer arrives with 342 bytes. The card writes it into place 0 to receive, behind 12 bytes of its own, and notes "descriptor 0, 354 bytes" |
| 7 | Driver | 354 is from 12 to 1,526. It copies the packet to place 0 of the buffer, gives the card zeros instead, and calls `exchange(1, 64)` |
