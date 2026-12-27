# The clock

The clock server knows the date and the time, and wakes programs after a while. It is an ordinary program, offers the service `clock`, and speaks protocol 10, version 2.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** setting the clock, time zones that change in summer, and time from the network. The server believes that the clock of the computer shows UTC, as in QEMU. Pauses are exact to about 1 ms, if nothing more urgent runs. Nothing keeps one program from using up all places together with programs that it has started.

## Where the time comes from

`init` hands the server the ports 0x70 to 0x71, which belong to the clock chip of the computer. The server reads the date there once, at its start. From then on it uses the counter of the processor, whose speed it gets [from the root program](process-server.md#clock_rate). If that speed is not steady, it reads the chip for every request instead.

So the time never goes backwards while the server runs, and has a fixed error of up to one second. If the chip shows no valid date, the time begins at 0, which is the start of 1970.

For pauses and alarms, `init` hands it number 176, [the timer](devices.md#the-timer). The kernel has only one time running for it, and [says how much time has passed](devices.md#the-timer), also on a computer whose counter is not steady. So the server keeps the list of all who wait, and asks for a signal at the moment when the next one is due. While nobody waits, it asks for none. It never uses the interrupt 8 of the chip.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0xa_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0xa_0010` | [`now`](#now) | Returns date and time |
| 17 | `0xa_0011` | [`sleep`](#sleep) | Answers after a while. **Waits** |
| 18 | `0xa_0012` | [`listen`](#listen) | Says where the caller hears of its alarm |
| 19 | `0xa_0013` | [`alarm`](#alarm) | Signals after a while |
| 20 | `0xa_0014` | [`zone`](#zone) | Returns the time zone |
| 21 | `0xa_0015` | [`set_zone`](#zone) | Changes it |

There is no `buffer`, and the protocol has no errors of its own. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0.

## now

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | Whole seconds since the start of 1970, in UTC and without leap seconds | Billionths of a second, below 1,000,000,000 | 0 | 0 |

It has no other errors.

## sleep

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | Thousandths of a second | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The answer never comes early. For 0, it comes at once, however many others are sleeping. If the server crashes meanwhile, the runtime asks the new one, and the pause begins again.

Errors, in order: more than 2^32 − 1: `InvalidArgument` with 1. 30 programs are sleeping: `LimitReached`.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 | Capability |
|---|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 | A Notification with the Write right |
| Answer | 0 | 0 | 0 | 0 | |

It follows [the rules for signals](protocol.md#hearing-of-something-later). The server signals when the alarm of this program is due.

Errors, in order: no capability has arrived, or it cannot be signalled: `InvalidArgument` with 5. 256 other programs listen: `LimitReached`.

## alarm

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | Thousandths of a second, or 0 for no alarm | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

A program has one alarm. A new one replaces it, and 0 ends it. It signals once, and never early. The program reads the time to find out whether a signal was the alarm.

Errors, in order: more than 2^32 − 1: `InvalidArgument` with 1. The caller has not called `listen`: `NotAllowed`.

## zone

`zone()` returns the difference between the time of the user and UTC, in minutes. Tools that print a time add it. The server itself never uses it. `set_zone(minutes)` changes it, and only `init` can do that, after it has read [the settings](settings.md).

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request `zone` | 0 | 0 | 0 | 0 |
| Answer | The difference + 1,440 | 0 | 0 | 0 |
| Request `set_zone` | The difference + 1,440 | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The 1,440 minutes of a day keep the number from being negative: `+01:00` is 1,500. At the start of the server, it is 1,440, which is UTC.

Errors of `set_zone`, in order: the number is not from 720 to 2,280: `InvalidArgument` with 1. The caller is not `init`: `NotAllowed`.

## Example

| Step | Program | Request | Answer |
|---|---|---|---|
| 1 | 31 | `now()` | 1,782,604,800 and 250,000,000: a quarter of a second after midnight on 28 June 2026 |
| 2 | 31 | `sleep(1500)` | 0, after at least 1.5 s |
| 3 | 31 | `now()` | 1,782,604,801 and at least 750,000,000 |
