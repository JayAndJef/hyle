# A stick for /home

`stick-disk` serves one [partition with Hyle's mark](partitions.md) on a USB stick, as [`nvme`](disk.md#nvme) does on an NVMe disk. So `/home` can be on a stick, and Hyle can be carried around with its files. It is an ordinary program, and has two kinds of clients:

```text
 usb/1 ──┐  fetch orders    ┌────────────┐  read and write blocks
 usb/2 ──┴─────────────────►│ stick-disk │◄──────────────────────── files
           protocol 15      └────────────┘  protocol 13
```

An arrow goes from the client to its server. The left side is in [Devices on USB for other programs](usb-devices.md), with the name `usb-disks`. The right side is [the service `disk`](disk.md), with the differences on this page.

**Why it is not a part of [`stick`](stick.md):** that one reads whatever somebody plugs in, and can crash on a damaged stick. Then only `/usb` is gone. If it served `/home` too, a second stick could take the files of the user away.

**Not done:** a stick that comes back after it was pulled out, sticks with an MBR alone, and making the partition.

## Which stick

[`init`](init.md#a-stick-for-home) starts it only if no other disk holds `/home`, and gives it the same numbers as `nvme`: `partition` or `boot-disk`. [The rules for the partition](partitions.md) are the same, all of them. The stick must have sectors of 512 or 4,096 bytes.

1. `stick-disk` offers `usb-disks`. It does not offer `disk` yet.
2. It takes each stick that arrives, one after another, makes it ready as [`stick`](stick.md#which-stick) does, and reads its table. It writes nothing.
3. A stick that does not fit is [passed on](usb-devices.md#next), so `stick` can use it for `/usb`.
4. When one has fitted, it looks at others for one more second. The second begins again with each stick that arrives. If another one fits too, or cannot be read, it uses none, and passes all of them on: one can be a copy of the other.
5. Otherwise it offers `disk`. From then on, it answers 0 to every `arrived`, so all other sticks belong to `stick`.

**A second copy that arrives later is not noticed,** and nothing is written to it. A stick is also not compared with the NVMe disks: `init` looks at those first, and uses a stick only if none of them fits for certain.

## Reading and writing

The protocol is that of [the disk](disk.md), with the same buffer, places and errors. What differs:

- **It carries out one request after another,** in the order in which they began. A client must not rely on that.
- **It has more time.** One order for the device may take 30 seconds, and one request 90, counted from the moment at which the stick begins with it. After an error or a time limit, it [recovers](stick.md#commands-for-the-stick) and tries the command once more.
- **`flush` sends SYNCHRONIZE CACHE.** If the stick has never carried out this command and says that it does not know it, `flush` succeeds as soon as all writes have ended. Everything else that is said about [this command](stick.md#when-something-is-stored) counts here too.
- **Every write is checked right before it becomes a command:** its first and its last sector must lie in the partition.

It has no settings for a crash of an earlier driver, because it never lets a device write to RAM.

**It does not wait for a device while a client waits for an answer that needs none.** `describe` and the operations for `usb` are answered at any time.

## When the stick is gone

It is gone if somebody pulls it out, if its card is changed, if its driver ends, or if `stick-disk` has given it up.

**Then every request fails with `DiskFailed`, until the computer restarts.** That is so even if the same stick comes back: another computer could have changed it in between, and `files` still remembers the old state. It would destroy the file system. The files in `/bin` and the shells go on.

What `flush` has reported as stored is on the stick. [RedoxFS](files.md#where-files-are-kept) never changes the last complete state, so a stick that was pulled out holds the state of the last change that was stored.

## Settings

It expects a [start page](start-page.md#settings-for-servers) with `partition` or `boot-disk`, in the same form and with the same meaning as [`nvme`](disk.md#settings). Without a valid one, it ends with the code 2.

## How it ends

| Code | Means |
|---|---|
| 2 | It has no number to look for |
| 3 | It cannot start, such as when it cannot offer its service |

It does not end by itself when it has found nothing. `init` stops it then.

## What it writes to the log

| When | Text |
|---|---|
| It has found the partition | `stick-disk: /home is on the stick 0781:5567, 4,096 MiB` |
| It can only be read | The same with `, only for reading` at the end |
| A stick has the mark, but cannot be used | `WARN stick-disk: Hyle does not use the stick 0781:5567 for /home: ` and the reason |
| Two fit | `WARN stick-disk: two sticks fit, so Hyle uses none of them for /home` |
| The stick is gone | `ERROR stick-disk: the stick with /home is gone. Its files come back after a restart` |

It never writes a text that comes from a stick, and at most 20 lines within a minute.

## Example

Hyle has started from a stick. The bootloader says that its disk has the number `5d1c…`. A second stick with photos is plugged in too.

| Step | What happens |
|---|---|
| 1 | `init` finds no virtio and no NVMe disk. It starts `stick-disk` with `boot-disk=5d1c…`, and `usb/1` with `disks=yes` |
| 2 | `usb/1` offers the stick with the photos first. `stick-disk` reads its table. The number is another one, so it passes the stick on |
| 3 | `usb/1` offers the other one. The number fits, and exactly one partition has the mark |
| 4 | One second passes without another stick. `stick-disk` offers `disk` |
| 5 | `init` starts `files`, which finds its file system and shows `/home` |
| 6 | `usb/1` has offered the photos to `stick` meanwhile. `files` shows them as `/usb` |
