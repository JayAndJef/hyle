# A file on a USB stick

You plug in a stick that has files from Linux or Windows on it, and type `cp notes /usb/notes`. When the prompt comes back, you can pull out the stick. This page shows who does what until then.

**A USB stick is a stranger.** Nobody knows who has written to it last, and it may lie about everything, even about being a stick. So Hyle reads it in a program of its own, `stick`, which has no way to your files in `/home` or to any hardware.

The picture shows what happens with one piece of the file:

```mermaid
sequenceDiagram
    autonumber
    participant C as cp
    participant F as files
    participant S as stick
    participant U as usb/1
    participant H as Stick
    C->>F: write the next bytes to /usb/notes
    F->>S: begin this job
    Note over F: serves others meanwhile
    S-)U: signal: there is an order
    U->>S: next order?
    S-->>U: send these bytes to device 1
    U->>H: the bytes, in packets
    H-->>U: arrived
    U->>S: done
    S-)F: signal: the job is finished
    F->>S: result?
    S-->>F: 65,536 bytes
    F-->>C: 65,536 bytes
```

`files` takes at most 64 KiB of each request here, and `cp` sends the rest again. Steps 4 to 9 happen many times for each piece, because one command for the stick needs three orders: the command itself, the data, and the answer of the stick.

## The stations

| Station | What it does |
|---|---|
| `files` | Knows that everything below `/usb` belongs to `stick`. It passes the job on, and lets `cp` wait |
| `stick` | Knows the file system FAT. It decides which sectors change, and in which order |
| `usb/1` | Knows the USB controller, but nothing about files. It carries bytes to a device and back |

## Why the driver asks, and not `stick`

The order goes from `stick` to the driver, so you would expect that `stick` calls the driver. It is the other way round: the driver calls `stick`, and asks for orders.

**Whoever calls has to wait for the answer,** and a stick can need 30 seconds for one. The same driver also hears your USB keyboard. So nobody waits in a call here: `stick` sends a signal, which never waits, and the driver fetches the order when it has time. `files` does the same with its jobs. So a slow stick holds up `cp`, but no key and no other file.

## When you may pull it out

**On Linux, the kernel collects writes in RAM,** and stores them later. So you have to say "eject" first. Hyle stores everything before it answers. That is slower with many small files, but there is no command to forget.

| If you pull it out | Then |
|---|---|
| When the prompt is back | Everything is there. In the first second, the stick still has the mark "not clean", so another computer may offer to check it |
| During the copy | `cp` says that the device does not work. This file is incomplete, and others usually stay as they are. FAT has no protection against that |

Files in `/home` are safer, because [their file system](edit-to-disk.md) never writes over a block that is in use. FAT does, and every system that wants to read the stick has to live with that.

## Example

`notes` has 5 bytes, and nothing has changed on the stick before. Then `stick` sends eight commands for the write of these bytes. Two set the mark "not clean" and store it. Four write the data, two copies of the table, and the folder. One reads a part of the table before that, and the last one tells the stick to store all of it.

## A stick with /home

If Hyle has [started from a stick](../guide/real-computer.md#hyle-on-a-usb-stick), your files in `/home` are on it too. That is another program, [`stick-disk`](../design/stick-disk.md). It gives `files` the blocks of one partition, as the driver of a disk does, and knows nothing about files. So a damaged second stick can make `stick` crash, but never takes your own files away.

## What is missing

Hyle uses one stick at a time, and only with FAT. Large sticks often have exFAT, which does not work. **So far, all this has been tried only in QEMU.**

## Exact pages

- [From `write` to a USB stick](../design/stick.md) follows five bytes with the numbers of all sectors.
- [From a USB device to its server](../design/usb.md) shows how the driver talks to the controller.
- [USB sticks](../spec/stick.md) and [Devices on USB for other programs](../spec/usb-devices.md) say what is promised.
