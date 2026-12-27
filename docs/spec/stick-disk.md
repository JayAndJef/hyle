# A stick for /home

`stick-disk` serves one [partition with Hyle's mark](partitions.md) on a USB stick, as [`nvme`](disk.md#nvme) does on an NVMe disk. So `/home` can be on a stick, and Hyle can be carried around with its files. It is an ordinary program, and has two kinds of clients:

```text
 usb/1 ──┐  fetch orders    ┌────────────┐  read and write blocks
 usb/2 ──┴─────────────────►│ stick-disk │◄──────────────────────── files
           protocol 15      └────────────┘  protocol 13
```

An arrow goes from the client to its server. The left side is in [Devices on USB for other programs](usb-devices.md), with the name `usb-disks`. The right side is [the service `disk`](disk.md), with the differences on this page.

**Why it is not a part of [`stick`](stick.md):** that one reads whatever somebody plugs in, and can crash on a damaged stick. Then only `/usb` is gone. If it served `/home` too, a second stick could take the files of the user away.

**Not done:** a stick that comes back after it was pulled out, sticks with an MBR alone, making the partition, card readers with several slots, of which only the first one is looked at, noticing that somebody has changed the card for an exact copy if the message about it is lost on the line, noticing that the USB 2 half of [a hub of USB 3](usb.md#ports-of-usb-3) is missing if another hub is at exactly this port, and noticing that Hyle has started from a disk of a kind that it cannot read, such as SATA, or from a stick at [a USB controller of an older kind](init.md#usb-controllers), of which another stick is a complete copy. It then uses the copy.

## Which stick

[`init`](init.md#a-stick-for-home) starts it only if no other disk holds `/home`, and gives it the same numbers as `nvme`: `partition` or `boot-disk`. [The rules for the partition](partitions.md) are the same, all of them. The stick must have sectors of 512 or 4,096 bytes.

1. `stick-disk` offers `usb-disks`. It does not offer `disk` yet.
2. It looks at each stick that arrives, one after another: it makes it ready as [`stick`](stick.md#which-stick) does, and reads its table. It writes nothing. For each stick it has 5 seconds.
3. It notes one of three results, and keeps the stick for now:

| Result | When |
|---|---|
| Fits | [All rules](partitions.md) are true, and the number is the right one |
| Does not fit | Everything that was needed could be read, and a rule is broken or the number is another one. Also a device that is no disk, sectors of another size, and a reader that still says after 2 seconds that it has no card (sense key 2 with `0x3a`) |
| Unknown | An error, an answer without what was asked for, or the 5 seconds are over |

A stick with more than 2 TiB says only that it is larger than READ CAPACITY (10) can tell. Its table is read all the same. It does not fit, whatever the number is, because Hyle cannot use all of it.

4. It decides as soon as every driver has [said that it has looked](usb-devices.md#looked), and every stick has its result. The setting `drivers` says how many drivers there are.

| Results | Decision |
|---|---|
| One fits, and all others do not fit | It passes the others on, and offers `disk` |
| None fits | It ends with the code 2 |
| Two fit, or one is unknown | The same. One can be a copy of the other, and nobody knows what is on an unknown one |
| 20 seconds after its start, a driver has not said that it has looked, or a stick has no result | The same |
| A driver ends without having said that it has looked, also because it [cannot use its controller](usb-devices.md#looked) | The same, at once |

A stick that is pulled out before the decision, or whose driver ends after it has looked, keeps its result if that is "does not fit". Otherwise it counts as unknown.

**Before it offers `disk`,** it finds out whether the chosen stick knows SYNCHRONIZE CACHE, the command that stores everything. Nothing has been written yet, so nothing can be lost here:

| The stick | Then |
|---|---|
| Carries it out | It knows the command |
| Says that it is protected against writing | It knows the command, and can only be read |
| Says that it does not know it | It does not know it, and never gets it again |
| Refuses it in a way that needs a reset, without saying why | `stick-disk` recovers, reads the table again, and tries once more. If the second attempt ends in the same way, the stick does not know the command |
| Does not answer within 3 seconds | The same. A stick that is only busy does not answer to reading either, and then counts as unknown |
| Says with [the sense key 6](#reading-and-writing) that it has started again, or that something else has changed. Or the answer is about an earlier command, or was damaged on the way | It tries once more. Each of these reasons has a second attempt of its own. If the same comes again, the stick counts as unknown |
| Reports a failure, and then does not say what it was | The same: this shows nothing about the command |
| Says something else | It counts as unknown, and no stick is used |

This has 10 seconds in addition to the 20, and is never left out. If they are over, no stick is used. If the stick does not know the command, the log says so.

**After the decision, it never looks at another stick.** It answers 0 to every `arrived`, so all others belong to `stick`. When it ends, `usb` offers all sticks to `stick`.

**A copy that is plugged in after the start is not noticed,** and `stick-disk` never writes to it. A stick is also not compared with the NVMe disks: `init` looks at those first, and uses a stick only if none of them fits for certain.

## Reading and writing

The protocol is that of [the disk](disk.md), with the same buffer, places and errors. What differs:

- **It carries out one request after another,** in the order in which they began. A client must not rely on that.
- **Nobody waits for longer than 20 seconds.** That is the time from the moment at which a request of the client begins to wait until its answer, for everything that has to happen before. When it is over, `stick-disk` gives the stick up. One order for the device has 10 seconds, or what is left of the 20 if that is less.
- **After an error on the line or a time limit, it [recovers](stick.md#commands-for-the-stick),** looks at the table again as below, and tries the command once more. If the second attempt fails in the same way, or the recovery itself, it gives the stick up. An error that only concerns a sector, such as one that cannot be read, fails only this request.
- **`flush` sends SYNCHRONIZE CACHE,** if the stick [knows it](#which-stick). Otherwise it succeeds as soon as all writes have ended. Nobody can say then whether they survive a power cut. Whether the stick knows the command never changes later: if it fails, that is an error like any other.
- **Every write is checked right before it becomes a command:** its first and its last sector must lie in the partition.

**After each recovery, after each sense key 6, and after each error that is about an earlier command** ("deferred", with the code `0x71` or `0x73`), two things hold before the next command that reads, writes or stores blocks, also if that is a repeated one:

1. `stick-disk` reads the table again. The number of the disk must be the same, and also the number, the type, the first and the last sector of the partition. If they differ, or cannot be read, the stick is gone. Otherwise a write could land on a card that somebody has changed.
2. The stick may have lost its cache. So if a write has succeeded that no SYNCHRONIZE CACHE has covered yet, the `flush` in progress fails, or otherwise the next one, even if everything works again. With a stick that does not know this command, that holds for every write since the last such failure. **After an error about an earlier command, the `flush` fails in any case,** because the stick itself says that it has lost something. A SYNCHRONIZE CACHE that is repeated after such an event proves nothing: the cache can be empty by then. This is [the same rule as for other disks](disk.md#flush).

**What the stick says with the sense key 6, or that it has no card,** decides how the command goes on:

| It says | Then |
|---|---|
| Its card may have been changed (6 with `0x28`), or there is none (2 with `0x3a`) | [The stick is gone](#when-the-stick-is-gone), also with the same table: another computer could have changed what is on it |
| It has started again (6 with `0x29`) | The command is repeated, after the two steps above |
| Anything else with 6 | This request fails. The two steps above come before the next one |
| Any error about an earlier command, unless it says that the stick or card is gone | The command was not carried out, and is repeated after the two steps above. A write that had succeeded is lost, so step 2 is what matters here |

**It takes messages while it waits for a device.** `describe`, `buffer` and the operations for `usb` never wait for the stick, apart from what [an earlier client](disk.md#who-may-use-it) has begun. For its times, it uses `clock` as [every disk server](disk.md#operations) does, and counts with the counter of the processor if there is none. **Without a clock, nothing wakes it.** It then notices that a time is over only at its next message or signal, so an answer can take longer than 20 seconds. `init` starts the clock again at once, so this lasts only if it crashes again and again.

## When the stick is gone

It is gone if somebody pulls it out, if its card is changed, if its driver ends, or if `stick-disk` gives it up. In the last case, the order for `usb` is "forget".

**Then every request that needs the stick fails with `DiskFailed`, until the computer restarts.** That goes for those that wait already, too. Only `describe`, `buffer` and `finish` for a request that has ended before still work. It stays so even if the same stick comes back: another computer could have changed it in between, and `files` still remembers the old state. It would destroy the file system. The files in `/bin` and the shells go on. If the stick is plugged in again, `stick` gets it, and can show another partition of it with FAT as `/usb`.

What `flush` has reported as stored is on the stick. [RedoxFS](files.md#where-files-are-kept) never changes the last complete state, so a stick that was pulled out holds the state of the last change that was stored.

## Settings

It expects a [start page](start-page.md#settings-for-servers) with these settings:

| Name | Means | Built in |
|---|---|---|
| `partition`, `boot-disk` | The same as for [`nvme`](disk.md#settings) | None. Without either, it ends with the code 2 |
| `drivers` | How many drivers for USB there are, from 1 to 8 | None. Without it, it ends with the code 3 |

## How it ends

| Code | Means |
|---|---|
| 2 | It uses no stick. The log says why |
| 3 | It cannot start, such as when it cannot offer its service |

It ends with 2 only before it has offered `disk`. After that, it does not end by itself, also not if the stick is gone.

## What it writes to the log

| When | Text |
|---|---|
| It has found the partition | `stick-disk: /home is on the stick 0781:5567, 4,096 MiB` |
| It can only be read | The same with `, only for reading` at the end. `size` says so too, whenever `stick-disk` learns it |
| It does not know the command for its cache | `WARN stick-disk: the stick does not say when files are stored, so a power cut can damage them` |
| A stick has the right number, but breaks a rule | `WARN stick-disk: Hyle does not use the stick 0781:5567 for /home: ` and the reason |
| No stick fits | `stick-disk: no stick has a partition for /home` |
| Two fit | `WARN stick-disk: two sticks fit, so Hyle uses none of them for /home` |
| One is unknown | `WARN stick-disk: the stick 0781:5567 cannot be read, so Hyle uses none for /home` |
| A driver is missing or has ended | `WARN stick-disk: a driver for USB does not answer, so Hyle uses no stick for /home` |
| It cannot use its settings | `ERROR stick-disk: ` or `WARN stick-disk: ` and what is wrong |
| The stick is gone | `ERROR stick-disk: the stick with /home is gone. Its files come back after a restart` |

It never writes a text that comes from a stick, and at most 20 lines within a minute.

## Example

Hyle has started from a stick. The bootloader says that its disk has the number `5d1c…`. A second stick with photos is plugged in too.

| Step | What happens |
|---|---|
| 1 | `init` finds no virtio and no NVMe disk. It starts `stick-disk` with `boot-disk=5d1c…` and `drivers=1`, and `usb/1` with `disks=yes` |
| 2 | `usb/1` offers the stick with the photos first. `stick-disk` reads its table. The number is another one, so it does not fit |
| 3 | `usb/1` offers the other one. The number fits, and exactly one partition has the mark |
| 4 | `usb/1` calls `looked`. `stick-disk` passes the first stick on, and offers `disk` |
| 5 | `init` starts `files`, which finds its file system and shows `/home` |
| 6 | `usb/1` has offered the photos to `stick` meanwhile. `files` shows them as `/usb` |
