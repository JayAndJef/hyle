# Design: from a USB keyboard to a key

This page follows a pressed key from a USB keyboard to the call of [`key`](../spec/keyboard.md#key). [From the disk into a program](disk.md) explains registers, shared RAM and interrupts, and is worth reading first. [From an NVMe disk into a program](nvme.md) has a device of a similar kind. [USB](../spec/usb.md) says what the program `usb` promises.

**Not done:** nobody has tried the driver with a real controller. Its tests use controllers on paper, which follow the specifications and not the habits of real ones. The driver saves no power, and reads only the first configuration of a device. **Without an [IOMMU](../spec/device-spaces.md), nothing limits where the controller writes in RAM.**

## Three parties

| | Talks to | How |
|---|---|---|
| The driver | The controller | Registers, and queues in RAM |
| The controller | The devices | USB. It asks each device again and again, and a device speaks only when it is asked |
| A hub | The controller, and the devices behind it | It passes on what the controller sends, and reports which of its ports has changed |

So the driver never sees the cable. It puts a job into a queue, and the controller says later how that has ended.

## The RAM

The driver has 20 Pages, and up to 128 more if the controller wants some for itself:

| Page | Holds |
|---|---|
| 0 | The list with the address of each device, the queue for commands, and two small lists |
| 1 | What a command says about a device |
| 2 | The queue for events, with 256 entries |
| 3 to 19 | One for each device: 16 that are in use, and one that is being made ready |

The Page of a device has four parts:

| From byte | Holds |
|---|---|
| 0 | What the controller knows about the device. The driver only reads it |
| 2,048 | The queue for requests |
| 2,304 | The queue for reports |
| 2,560 | The last answer, with up to 1,024 bytes, and behind it the last report |

**Every queue is a ring** of entries with 16 bytes. The last entry leads back to the first one. The lowest bit of the last 4 bytes, the *cycle bit*, says whether an entry is new: 1 in the first round, 0 in the second one, and so on. [NVMe](nvme.md#a-pair-of-queues) has the same trick, and calls it the phase.

**The driver has at most one job in each queue.** That is slower than possible, but a keyboard has no use for more. So no queue is ever full, and an event can only belong to one job.

## Nothing waits for a device

Only getting the controller itself ready may wait, before there is a device. After that, the program sleeps until something signals, and calls `Usb::handle`. This function does everything that is possible now, sets the alarm, and returns.

- **Each device has a state:** new, waiting for its turn, being made ready, keyboard, hub, or ignored. Being made ready has 19 steps, and each one ends with an event or with a time.
- **Each place has its own state,** because it lives longer than its device. After somebody has pulled out a keyboard, the controller can still write a report into its Page. So the Page gets a new device only when the controller has said that it has forgotten the old one.
- **`advance` looks at all of them,** again and again until nothing changes any more.

A device that never answers is therefore a device whose time ends. All others go on meanwhile.

## Times

The driver has one alarm at `clock`, and many times that run at once. On some computers, the counter of the processor stands still while the processor sleeps. There, only the end of an alarm says how much time has passed. Three rules follow:

1. **While a time is running, the alarm is at most 10 ms long.** Nothing replaces it. Otherwise, whoever types would keep it from ever coming, and no other time would end.
2. **A new time begins when this alarm comes.** Nobody knows how much of the alarm is over already, and a time must not be too short. So a time is up to 10 ms too long, and never more.
3. **If no time is running, a new one begins at once,** with an alarm of its own. That is so for a single key that is held down.

If nothing else needs an alarm, the driver looks every 1.5 seconds whether the controller still works. Looking at [the ports of USB 3](#ports-of-usb-3) works in the same way: nobody waits for it, so it has an alarm of its own only while no other time is running.

## Only one device without an address

After a reset, each device answers at the address 0. Two of them would answer together. So one device at a time gets ready, and a port that is on without being used is switched off before that.

**Right before the reset, the driver looks at the port once more.** The device can have waited for its turn for seconds, and somebody can have exchanged it. The port remembers that something has changed, and then the new device must stay for 100 ms first.

**A port of USB 3 is different.** There, each packet goes only to the port for which it is, so nobody can answer in the place of another device. And a port that is switched off says that nothing is connected. If the driver switched off the port of a device that it does not use, it would never hear that somebody has pulled it out. So such a port stays on.

## Ports of USB 3

A port of USB 3 finds out by itself how to talk to a device, which is called training. `src/links.rs` looks after the ports where that goes wrong:

| What the port says | What the driver does |
|---|---|
| Connected, and on | Nothing. The device needs no reset, because nobody has talked to it yet |
| Connected, and off | Waits for 1 second, and then resets the port |
| Nothing connected, and the link is "inactive" or in "compliance mode" | Looks again 1 second after every event, and does a "warm reset", which also begins the training anew. At most 3 times |
| A hub | Switches the port off. The hub has another half for USB 2 |

**The controller does not say which port of USB 2 belongs to which port of USB 3.** So nobody knows where the other half of a hub is. If a hub at any port of USB 2 is gone, the driver switches on every port that it has switched off. Where a hub is still connected, it finds it again after about 200 ms, and switches the port off once more.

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
| 2 | Device | Ends the halt, and counts from 0 on (`ClearFeature`) | Always |
| 3 | Controller | Counts from 0 on too. It resets the endpoint after an error, and otherwise drops it and adds it again | Always |
| 4 | Controller | Goes on behind the entry that has failed | After a reset. When it adds an endpoint, it learns that at the same time |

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
- lets two devices answer at the address 0.

In the random sequences, devices come, go and lie, commands fail and hang, and the clock and the keyboard server crash. A model reads all reports that have arrived, and compares the calls of `key` with them: none may be missing, and none may come twice.
