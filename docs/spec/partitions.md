# Partitions

A real disk usually belongs to other systems too. A table at its start divides it into **partitions**, and each system keeps to its own. This page says which partition Hyle uses, and when it uses none.

**The rule behind all others: in doubt, Hyle leaves the disk alone.** It then keeps files in RAM, and the log says why.

[`nvme`](disk.md#nvme) and [`stick-disk`](stick-disk.md) follow this page. The program `disk` does not: a virtio disk belongs to a virtual computer that was made for Hyle, so `disk` uses all of it.

**Not done:** making, moving or deleting partitions, repairing a damaged table, and the older kind of table (MBR) alone. Only the newer kind, GPT, is read.

## The mark

Each partition in a GPT has a **type**, a number of 128 bits that says which system it belongs to. Hyle's own type is

```text
76a45115-a19f-447e-b77c-79a0b278db7c
```

In a GPT, the bytes of the first three groups are in reverse order. So the type begins with the bytes `15 51 a4 76 9f a1 7e 44`, and goes on with `b7 7c 79 a0 b2 78 db 7c`. All numbers of this kind are stored like that. As text, capital and small letters mean the same. The number 0 names nothing: no disk and no partition fits it.

No other system uses this number, because it was chosen at random. A partition with this type is **marked**. On Linux, `sfdisk --part-type` sets the type. Hyle never sets it.

Each partition and each disk also has a random number of its own. `lsblk -o NAME,PARTUUID,PTUUID` shows both on Linux.

## Which partition is used

A mark alone is not enough, because somebody could plug in a disk that belongs to another computer with Hyle. So [`init`](init.md#the-disk) gives the driver one of two numbers:

| Setting of the driver | Where the number comes from | Which partition is used |
|---|---|---|
| `partition` | `disk.partition` in [`system.conf`](settings.md#settings-of-the-system) | The one with this number, if it is marked |
| `boot-disk` | [The bootloader](process-server.md#boot_disk), which knows from which disk Hyle has started | The marked one, if the disk has this number and exactly one marked partition |
| Both | | Only `partition` counts |
| Neither | | None |

If the boot disk has several marked partitions, none is used until `disk.partition` names one. If two partitions of one disk have the number that it names, none is used either.

**Two disks can have the same numbers,** if one is a copy of the other, such as a backup. Nobody knows then which one is meant. So [`init`](init.md#the-disk) looks at all NVMe disks first, and uses one only if it fits and all others certainly do not. A disk that cannot be read could be the original, and the other one its backup. The first look writes nothing. [Sticks](stick-disk.md#which-stick) are looked at only if no NVMe disk fits for certain.

## When the table counts

A table can be damaged, or left over from an earlier use of the disk. So all of this must be true, otherwise no partition of the disk is used. A **sector** is the unit of the disk, 512 or 4,096 bytes. An entry whose type is 0 is empty, whatever else it holds. What this page does not name, such as reserved bytes, does not matter.

1. Sector 0 ends its first 512 bytes with `0x55` and `0xaa`. It has at least one entry of the type `0xee`, which says "this disk has a GPT", and no entry of another type apart from empty ones. Otherwise, an older system may have divided the disk anew.
2. Sector 1 begins with `EFI PART`, and names the version `0x0001_0000`.
3. Its header has at least 92 bytes and at most one sector, and its checksum is right.
4. The header names sector 1 as its own place.
5. The list of partitions has 1 to 1,024 entries of 128, 256 or 512 bytes each. It begins at sector 2 or later, ends before the first sector that the header calls usable, and its checksum is right.
6. The last sector that the header calls usable is not before the first usable one.
7. The header names a place for the second header, and it lies on the disk. Between the last usable sector and this place is room for a second list of the same size.

The end of the disk has a second copy of the table. Hyle does not read it, but rule 7 keeps it out of every partition. If only the first copy is damaged, a tool on Linux can restore it.

## When a partition counts

Even in a table with a right checksum, a tool can have made a mistake. A marked partition is used only if

1. its last sector is not before its first one, and both are usable,
2. it shares no sector with any other partition of the table. If the last sector of another one is before its first one, nobody knows what it covers, and no partition of the disk is used,
3. it begins at a multiple of 4,096 bytes, and has room for at least one block of 4,096 bytes.

A marked partition that breaks one of these rules still counts as marked. So if the boot disk has a good one and a bad one, neither is used.

## What the driver promises

- **It writes only to sectors of this partition.** It checks the first and the last sector of each command right before the disk gets it.
- **It never writes to the table,** and never to a disk of which it uses no partition.
- `flush` is a command for the whole disk. It stores what is in the disk's cache, and changes nothing else.

An [IOMMU](device-spaces.md) does not help here: it limits what the disk reaches in RAM, and not what the driver reaches on the disk. So whoever wants to be sure that Hyle cannot damage other systems has to trust `nvme` and `stick-disk`.

## Example

A laptop has one NVMe disk with sectors of 512 bytes, and starts Hyle from it. The bootloader says that the disk has the number `5d1c…`.

| Partition | Type | First sector | Last sector |
|---|---|---|---|
| 1 | The firmware's files (EFI) | 2,048 | 1,050,623 |
| 2 | Linux | 1,050,624 | 900,000,767 |
| 3 | Hyle | 900,000,768 | 908,389,375 |

| Step | What happens |
|---|---|
| 1 | `init` starts `nvme` with `boot-disk=5d1c…` |
| 2 | `nvme` reads the table. The disk has the right number, the table is in order, and only partition 3 is marked |
| 3 | 900,000,768 × 512 is a multiple of 4,096. The partition has 8,388,608 sectors, which are 1,048,576 blocks or 4 GiB |
| 4 | It offers its service. `files` asks for the size, and hears 1,048,576 |
| 5 | `files` writes 1 block, number 10. `nvme` sends "write 8 sectors from 900,000,848 on" |
| 6 | `files` asks for block 1,048,576. It gets `InvalidArgument`, and the disk hears nothing of it |
