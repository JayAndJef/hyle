# Design: from a USB keyboard to a key

This page follows a pressed key from a USB keyboard to the call of [`key`](../spec/keyboard.md#key), and after that [an order for a stick](#orders-for-a-stick). [From the disk into a program](disk.md) explains registers, shared RAM and interrupts, and is worth reading first. [From an NVMe disk into a program](nvme.md) has a device of a similar kind. [USB](../spec/usb.md) says what the program `usb` promises.

**Not done:** nobody has tried the driver with a real controller. Its tests use controllers on paper, which follow the specifications and not the habits of real ones. The driver saves no power, and uses only the first configuration of a device. **Without an [IOMMU](../spec/device-spaces.md), nothing limits where the controller writes in RAM.**

## Three parties

| | Talks to | How |
|---|---|---|
| The driver | The controller | Registers, and queues in RAM |
| The controller | The devices | USB. It asks each device again and again, and a device speaks only when it is asked |
| A hub | The controller, and the devices behind it | It passes on what the controller sends, and reports which of its ports has changed |

So the driver never sees the cable. It puts a job into a queue, and the controller says later how that has ended.

## The RAM

The driver has 40 Pages, 16 more with the setting [`disks=yes`](../spec/usb.md#settings), and up to 128 more if the controller wants some for itself:

| Page | Holds |
|---|---|
| 0 | The list with the address of each device, the queue for commands, and two small lists |
| 1 | What a command says about a device |
| 2 | The queue for events, with 256 entries |
| 3 to 19 | One for each device: 16 that are in use, and one that is being made ready |
| 20 to 23 | [One configuration](#long-descriptions) of the device that is being made ready |
| 24 to 39 | The data of one order from `usb-devices` |
| 40 to 55 | The data of one order from `usb-disks`. Only with `disks=yes`. Without it, the Pages of the controller begin here |

The Page of a device has these parts:

| From byte | Holds |
|---|---|
| 0 | What the controller knows about the device. The driver only reads it |
| 2,048 | The queue for requests |
| 2,304 | The queue for reports |
| 2,560 | The last answer, apart from a configuration |
| 3,584 | The last report |
| 3,648 | The queue for what a stick sends |
| 3,872 | The queue for what a stick gets |

**Every queue is a ring** of entries with 16 bytes. The last entry leads back to the first one. The lowest bit of the last 4 bytes, the *cycle bit*, says whether an entry is new: 1 in the first round, 0 in the second one, and so on. [NVMe](nvme.md#a-pair-of-queues) has the same trick, and calls it the phase.

**The driver has at most one job in each queue.** That is slower than possible, but a keyboard has no use for more, and a stick loses little. So no queue is ever full, and an event can only belong to one job.

## Nothing waits for a device

Only getting the controller itself ready may wait, before there is a device. After that, the program sleeps until something signals, and calls `Usb::handle`. This function does everything that is possible now, sets the alarm, and returns.

- **Each device has a state:** new, waiting for its turn, being made ready, keyboard, hub, stick, or ignored. Being made ready has 19 steps, and each one ends with an event or with a time.
- **Each place has its own state,** because it lives longer than its device. After somebody has pulled out a keyboard, the controller can still write a report into its Page. So the Page gets a new device only when the controller has said that it has forgotten the old one.
- **`advance` looks at all of them,** again and again until nothing changes any more.

A device that never answers is therefore a device whose time ends. All others go on meanwhile.

## Long descriptions

A device can have several configurations, and each can have up to 65,535 bytes. The driver uses the first one, but reads up to 8 with up to 16,384 bytes each: [storage in any of them](#has-the-driver-looked-at-everything) matters for `looked`.

**All devices share the Pages 20 to 23 for that,** because only one at a time is made ready. The four lie in one piece, so one entry of a queue names all of them. The driver then copies the bytes to its heap, and looks only at this copy. So the device cannot change them while the driver reads.

**A device that is too slow can still write there** after the driver has given it up. So the next one begins only when the controller has stopped the request, or has forgotten the slow device. Keyboards and sticks in use never need these Pages, so they go on.

**An error at a further configuration is no failed attempt.** The driver asks for no more of them, and goes on with the first one. Some devices need a reset after such an error, or use up the 5 seconds of the attempt. Then the attempt fails without being counted, and the next one asks only for the first configuration. That happens at most once for each device, so its attempts still end.

## Times

The driver has one alarm at `clock`, and many times that run at once. On some computers, the counter of the processor stands still while the processor sleeps. There, only the end of an alarm says how much time has passed. Three rules follow:

1. **While a time is running, the alarm is at most 10 ms long.** Nothing replaces it. Otherwise, whoever types would keep it from ever coming, and no other time would end.
2. **A new time begins when this alarm comes.** Nobody knows how much of the alarm is over already, and a time must not be too short. So a time is up to 10 ms too long, and never more.
3. **If no time is running, a new one begins at once,** with an alarm of its own. That is so for a single key that is held down.

If nothing else needs an alarm, the driver looks every 1.5 seconds whether the controller still works. Looking at [the ports of USB 3](#ports-of-usb-3) works in the same way: nobody waits for it, so it has an alarm of its own only while no other time is running.

## Only one device without an address

After a reset, each device answers at the address 0. Two of them would answer together. So one device at a time gets ready, and a port that is on without being used is switched off before that.

**Right before the reset, the driver looks at the port once more.** The device can have waited for its turn for seconds, and somebody can have exchanged it. The port remembers that something has changed, and then the new device must stay for 100 ms first.

**An address is free only when nobody answers there any more.** When the driver stops using a device, that one keeps its address as long as it hears everything. If the controller forgot it at once, the next device could get the same address, and both would answer. So the order is:

| Step | Who | Does |
|---|---|---|
| 1 | Driver | Takes the place from the device, and stops its endpoints |
| 2 | Hub, or the controller at a port of its own | Switches the port off. A hub may be busy, and do that later |
| 3 | Controller | Forgets the device. Now the address is free, and so is the place |

Step 3 waits only for step 2, and that always ends:

| What happens | The place then waits for |
|---|---|
| The device, or a hub before it, is pulled out | Nothing |
| The hub before it does not do its work, so the driver drops the hub too | The port of this hub. A port of the controller comes at the end of each such chain |
| A port of the controller is still on after the driver has written that it should be off | That port, for 1 second at most. The driver looks every 10 ms, because there is no event for it |

If the command that gives an address has failed, the device can have the address all the same. So the driver treats it like one that has it. Only a device for which this command was never given waits for nothing.

**A port of USB 3 is different.** There, each packet goes only to the port for which it is, so nobody can answer in the place of another device. And a port that is switched off says that nothing is connected. If the driver switched off the port of a device that it does not use, it would never hear that somebody has pulled it out. So such a port stays on.

## Ports of USB 3

A port of USB 3 finds out by itself how to talk to a device, which is called training. `src/links.rs` looks after the ports where that goes wrong:

| What the port says | What the driver does |
|---|---|
| Connected, and on | Nothing. The device needs no reset, because nobody has talked to it yet |
| Connected, and off | Waits for 1 second, and then resets the port |
| Nothing connected, and the link is "inactive" or in "compliance mode" | Looks again 1 second after every event, and does a "warm reset", which also begins the training anew. After 3 of them, only every 10 seconds, until something is connected |
| A hub | Switches off the power of the port. The hub has another half for USB 2 |

**A port without power says nothing,** also not that its hub is gone. So the driver listens to the other half, which is a port of USB 2. The first port of each kind belong together, then the second ones, and so on:

| The other half | What the driver does |
|---|---|
| Is there | Leaves the port off, until the other half is gone |
| Was there, and is gone already | Switches the port on again at once |
| Has not come | Switches the port on again after 1 second. If the hub is still there, everything begins anew |
| Is not known | Switches the port on again when any hub of USB 2 is gone |

The last row is for controllers with a hub inside, because there the numbers of the ports do not say which ones belong together.

**The hub keeps its electricity.** A controller must join the power of both ports at a hole in the case, so it is on as long as one of them wants it.

## Example: the key `a`

A keyboard is connected to port 3 and is the only device. It has the first place and got the number 1 from the controller. The RAM of the driver begins at `0x0140_0000`, so the Page of the keyboard is `0x0140_3000`, and its queue for reports is at `0x0140_3900`. Reports go to `0x0140_3e00`.

Somebody holds down Shift, which was the first report. Now the driver waits for the second one. Its order is in entry 1 of the queue, at `0x0140_3910`:

| Bytes | Hold | Value |
|---|---|---|
| 0 to 7 | Where the report goes | `0x0140_3e00` |
| 8 to 11 | How many bytes may come | 8 |
| 12 to 15 | "A normal job", "tell me when it is done", "also if less comes", and the cycle bit | `0x0000_0425` |

The keyboard has said that it wants to be asked every 10 ms. The controller can only do that every 1, 2, 4 or 8 ms and so on, so it asks every 8 ms. As long as nothing changes, the keyboard answers "nothing new", and nobody else notices.

| Step | Who | Does |
|---|---|---|
| 1 | Keyboard | Somebody presses `a`. The next time that it is asked, it sends `02 00 04 00 00 00 00 00`. 02 is the left Shift, and 04 the key with the `a` |
| 2 | Controller | Writes these 8 bytes to `0x0140_3e00` |
| 3 | Controller | Writes an event into the next entry of the queue for events, which is number 13, at `0x0140_20d0` |
| 4 | Controller | Writes its message, which arrives as an interrupt and wakes the program |
| 5 | Driver | Sees the cycle bit of the event, and reads it |
| 6 | Driver | Writes `0x0140_20e8` to a register: "I have read everything before entry 14". The 8 at the end allows the next interrupt |
| 7 | Driver | Compares the report with the last one, `02 00 00 00 00 00 00 00`. The 04 is new |
| 8 | Driver | Calls `key(0x04, 1)` at `keyboard`. The time of 500 ms for the repetition begins |
| 9 | Driver | Writes the next order into entry 2, at `0x0140_3920`, and the number 3 into the doorbell of device 1. A doorbell is a register that tells the controller to look into a queue |

This is the event of step 3:

| Bytes | Hold | Value | The driver checks |
|---|---|---|---|
| 0 to 7 | The entry to which it belongs | `0x0140_3910` | It is the one that this queue waits for |
| 8 to 11 | How it has ended, and how many bytes are missing | `0x0100_0000`: 1 is success, and none is missing | Not more are missing than were asked for |
| 12 to 15 | "About a job", endpoint 3, device 1, and the cycle bit | `0x0103_8001` | There is such a device, and this endpoint is in use |

The keyboard calls its endpoint 1. For the controller, number 1 is the endpoint for requests, 2 is endpoint 1 away from the computer, and 3 is endpoint 1 towards it.

**`usb` knows nothing about letters.** `keyboard` knows the layout, and makes an `A` out of the 04 and the Shift.

## Orders for a stick

`usb` moves the bytes of a stick, and [`stick`](stick.md) knows what they mean. The two work together as [Devices on USB for other programs](../spec/usb-devices.md) says. `src/sticks.rs` remembers the order in progress, and each event brings it one step further. So a transfer of 65,536 bytes is not one long function, and a key can arrive between any two steps.

**The data is copied once more than necessary.** The buffer of `stick` is memory that two programs share. But a limited controller [reaches only RAM](../spec/process-server.md#give_device) that the driver has got for it, and nobody can share this RAM. So the controller uses the Pages 24 to 39, and the driver copies between them and the buffer. `stick` has only one order at a time, so 8 sticks need no more RAM than one.

**An order moves in parts, one after the other.** The driver gets its RAM in pieces of 4 Pages, and one part has 16,384 bytes at most. The controller could take several of them at once, as a chain. But if a stick sends less than expected, a chain can end in its middle, and controllers do not agree on how they report that. With one part at a time, a packet that is not full always ends the whole job.

### Example: 40 sectors

A stick for USB 2 is the only device. It has the first place, the number 1 from the controller, and the number 1 for `stick`. The RAM of the driver begins at `0x1000_0000`. The stick sends over its endpoint 1, which is number 3 for the controller. It has got the command to read 40 sectors already, with order 1.

| Step | Who | Does |
|---|---|---|
| 1 | `stick` | Signals that there is an order |
| 2 | Driver | Calls `next`, and gets order 2 for device 1: `0x50_0002`. That is the kind 2, receive, and 20,480 bytes. The time of the order begins |
| 3 | Driver | Writes the first part into entry 0 of the queue, at `0x1000_3e40`: 16,384 bytes to `0x1001_8000`. Then it writes the number 3 into the doorbell of device 1 |
| 4 | Controller | Fetches 32 packets with 512 bytes each. Keys, hubs and other devices go on meanwhile |
| 5 | Controller | Writes an event for the entry `0x1000_3e40`: success, and nothing is missing |
| 6 | Driver | Writes the second part into entry 1, at `0x1000_3e50`: 4,096 bytes to `0x1001_c000` |
| 7 | Controller | Fetches 8 packets, and writes an event for the entry `0x1000_3e50` |
| 8 | Driver | Copies the 20,480 bytes into the buffer of `stick` |
| 9 | Driver | Calls `done(2, 0, 20480)`, and asks for the next order |

If the time ends during step 4, the driver does not call `done` yet, because the controller can still write. It first tells the controller to stop the endpoint. The event for that also says how many bytes have come.

A request to the stick, such as the one that clears an endpoint, has 1 second like every other one, but never more than the order.

### Two servers at once

With `disks=yes`, there are two servers: `usb-disks`, which [`stick-disk`](../spec/stick-disk.md) offers, and `usb-devices` of `stick`. For each of them, the driver has a connection, an order in progress with its own time, a buffer, and 16 Pages for the data. `Usb::tend_server` looks after one server and never at the order of the other one. So a transfer that hangs costs the other server nothing.

**Two things are shared:** the controller carries out one command at a time, and a hub one request. Each of them ends after a while, but an order can wait for that.

Each stick remembers whose it is, and whether it may still go to `usb-disks`:

| What happens | Port is reset | The stick goes |
|---|---|---|
| `usb-disks` does not want it | No, because no byte was sent to it for an order | To `usb-devices` at once |
| `usb-disks` passes it on | Yes | To `usb-devices` |
| `usb-disks` ends | Yes | To `usb-devices`, with all others |
| Too many errors, before a server had it | Yes | To the same server as before |
| It has been at `usb-devices` | | Never back |

The numbers of the devices come from one counter for both servers. So no number is ever used twice.

### When a server ends

A stick can be in the middle of a command then, and wait for data. The next command would become a part of this data, and the stick would store it. So the driver resets the port of the stick, and makes it ready like a new one. For `usb-devices`, it counts that for each stick, and after the second time it leaves this one alone. An end of `usb-disks` does not count: the stick gets another server after that.

**An end counts only for the sticks that the server had.** Several can wait for a new server, and the first one makes it crash. The second one must not pay for that. `Gone` as the answer to `arrived` does not say which of the two was the reason, so the driver does two things before each offer:

- It offers only one stick each time it is woken. So it hears the signals of the server between two offers.
- It asks the root program whether the server still runs. The signal for the end comes only after the memory of the server is free, but this question fails as soon as it is stopped.

**A small gap remains:** the server can end between this question and `arrived`. It then looks as if it had ended while it answered, so the end counts for the new stick. Nobody can tell the difference.

### Has the driver looked at everything?

`stick-disk` waits until each driver calls [`looked`](../spec/usb-devices.md#looked). A call that comes too early could make it choose the wrong stick, and one that never comes only means that it uses none. So the driver calls it rather never than wrongly. `src/looked.rs` has three steps:

| Step | Waits until | Then |
|---|---|---|
| 1 | 1 second has passed since a port got its power, or since a device could move to another port | It looks at all ports, and asks every hub about all of its ports |
| 2 | Every hub has answered | It looks at the ports of the controller once more, and calls `looked` if nothing is open. Otherwise step 3 |
| 3 | Nothing is open any more | It looks at all ports again, as at the end of step 1, and goes to step 2 |

**The second of step 1 begins anew,** whatever step the driver is at, when

- a port gets power, of the controller or of a hub. So each hub that the driver finds begins it anew,
- the driver switches off the USB 3 half of a hub, or switches it on again. A stick behind that hub stays at this half until it is off, even if the driver has known the other half for long,
- a port of USB 3 has failed after three quick resets, or its connection is not broken any more. The device then tries the half for USB 2,
- a device disappears that is still open, or a hub does. It can come back at once, also at the other half.

**A device is open until it was offered, or has said that it is neither a hub nor a device with storage.** For that, the driver looks at every interface in [all configurations](#long-descriptions), also behind the one that it uses. After that, the device may fail as often as it likes. A port of USB 3 is open while its connection is trained, and if that fails, until 1 second after its third reset.

**What counts is how a port was at the last look, and not how it is now.** A connection can be ready while the driver has not read the event for it yet. Then the port is not in training any more, and the driver does not know the device either.

**A driver that cannot use its controller never calls `looked`.** It connects to `usb-disks` and ends. `stick-disk` hears of the end, and decides at once to use no stick.

**Some devices stay open until somebody pulls them out:**

- one that has failed three times before it has said what it is, or although it is a stick or a hub. The log names its port,
- a stick or a hub for which there is no room,
- a sixth hub in a row, or a hub whose configuration is of no use,
- a hub of USB 3 whose half for USB 2 does not come. The driver switches its port on again every second, and finds it again. The log says so once for each hub. Only a hub counts as the other half: a keyboard at the port of USB 2 of the same hole does not. If the controller has a hub inside, nobody knows which halves belong together. Then there must be as many hubs of USB 2 as ports that are off,
- a hub with more than 15 ports. The driver cannot see the others, and a stick can be there,
- one with storage that the driver does not use, such as a keyboard with a reader for cards, or a disk that speaks only UAS. The keyboard still works,
- one whose description the driver has not read to its end. A configuration is longer than 16,384 bytes or makes no sense from some place on, there are more than 8, or a further one could not be read. The rest can be storage, and a keyboard still works,
- one that the controller could not let go of before it was offered.

Nobody knows what is on them or behind them, and a copy could be at another port. So the driver does not call `looked` before they are gone.

**The log says why.** A hub of USB 3 without its other half has a line as soon as the driver knows it:

```text
WARN usb/1: port 2: a hub of USB 3, but its half for USB 2 does not come
```

15 seconds after the start, each other device that is still open gets one line with its port and the reason. `stick-disk` gives up a little later.

```text
WARN usb/1: port 3: keeps Hyle from choosing a stick, because it has storage that Hyle cannot use
```

| Reason | When |
|---|---|
| `it has not said what it is` | It has failed three times, or is not ready yet |
| `it is a stick that does not work yet` | It has said that it is a stick, and was not offered |
| `it is a hub, and something behind it can be missing` | The hub fails, or its configuration is of no use |
| `it is a hub with more than 15 ports, and Hyle does not see the others` | The controller cannot tell further ports apart |
| `it has storage that Hyle cannot use` | A part in any configuration is for storage |
| `its description is too long or wrong, and the rest can be storage` | A configuration has more than 16,384 bytes, or makes no sense from some place on |
| `it has more than 8 configurations, and the others can have storage` | The driver reads only 8 |
| `a further configuration was not readable, and can have storage` | There was an error at one behind the first |
| `there is no room for it` | 16 keyboards, hubs and sticks are in use |
| `its connection is not ready` | A port of USB 3 is still training its connection |

## After an error

An endpoint stands still after an error. Before the driver can use it again, others must do something, one after the other. For the endpoint with the requests:

| Step | Who | Does | When |
|---|---|---|---|
| 1 | Controller | Resets the endpoint, or stops it if a request takes too long | Always |
| 2 | Hub | Forgets the request (`CLEAR_TT_BUFFER`) | If a slow device is behind a fast hub |
| 3 | Controller | Goes on behind the entry that has failed | If the device is still there |

At every other endpoint, both sides count the packets with one bit, and must begin at 0 again. That is [clearing](../spec/usb-devices.md#clearing-an-endpoint):

| Step | Who | Does | When |
|---|---|---|---|
| 1 | Controller | Stops the endpoint | If it does not stand still because of an error |
| | Hub | Forgets the job (`CLEAR_TT_BUFFER`) | If a slow stick is behind a fast hub |
| 2 | Device | Ends the halt, and counts from 0 on (`ClearFeature`) | Always |
| 3 | Controller | Counts from 0 on too. It resets the endpoint after an error, and otherwise drops it and adds it again | Always |
| 4 | Controller | Goes on behind the entry that has failed | After a reset. When it adds an endpoint, it learns that at the same time |

The driver begins with that at once for the reports of a keyboard or a hub. An endpoint of a stick waits after step 1 until `stick` gives the order for it.

**If the controller does not stop an endpoint, nobody knows which RAM it still uses.** Then the driver lets it forget the whole device, and ignores this one until somebody pulls it out.

`Place::next_flow` in `src/place.rs` chooses the next step. A device can be pulled out at each of them. Then only the job that the controller still has and the hub matter, and after that the controller forgets the device.

## The driver believes nothing

| What it reads | What it does |
|---|---|
| The address in an event | Compares it with the one job that it waits for, and ignores all others |
| The number that a new device gets | Ends if another device has it, or if it is too high |
| A length in a description | Stops reading at 0, 1, and at everything that goes beyond the end |
| The number of ports of a hub | Uses 15 at most |
| How long an answer is | Reads only the bytes that have come |
| Any register | Ends if all bits are ones. A controller that is gone reads like that |

**A late event of an old device** cannot look like one of the new device. The next device gets another Page, so the entries of its queues have other addresses.

**What nobody can notice:** a device that says it is a keyboard, and types what its maker wants.

## How it is tested

The library makes no system calls, and `Hardware` is all that it needs from outside. There are two independent sets of tests, each with a controller on paper:

| Folder | Written | Has |
|---|---|---|
| `tests/spec` | From the specifications alone, before their author had read the driver | Each promise of [the page](../spec/usb.md) |
| `tests/driver` | Together with the driver | Each step that can fail, random contents, and long random sequences |

Both controllers are stricter than a real one. At least one of them fails the test if the driver

- reads or writes a register that is reserved, or during a reset,
- changes RAM that belongs to the controller,
- gives a command with a wrong field, or one that the device cannot take in its state,
- resets a port with a device that has not been there for 100 ms,
- lets two devices answer at the address 0,
- lets the controller forget a device that still answers at its address,
- calls `done` while the controller can still use the RAM of this server,
- calls `looked` although a stick is there that it has not offered, or a hub that it does not use, or less than 1 second after a port got its power or a port of USB 3 was switched off,
- goes on after an error although the two sides count differently.

The sticks on paper move single packets, and drop one with the wrong bit. So a wrong step while an endpoint is cleared shows up as missing data.

In the random sequences, devices come, go and lie, commands fail and hang, and the clock, the keyboard server and the servers for sticks crash. Half of them run with two servers for sticks. A model reads all reports that have arrived, and compares the calls of `key` with them: none may be missing, and none may come twice.
