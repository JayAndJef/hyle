# From `edit` to the disk

You change the file `notes` in the editor and press Ctrl+S. If the power fails a moment later, you find either the old text or the new one, and never a mixture. This page shows why.

**A disk is not honest.** It says "written" when a block is only in its own small memory, the cache. After a power cut, some of these blocks are there and others are not. Only after the command `flush` is everything before it really stored.

The picture shows the last step of saving. The new text is stored already, in a file with the name `notes.new`. Now it takes the place of `notes`. Look at the two `flush`, one before and one after the header.

```mermaid
sequenceDiagram
    autonumber
    participant E as edit
    participant F as files
    participant D as disk
    participant H as Hardware
    E->>F: rename notes.new → notes
    F->>D: write new blocks
    D->>H: read them from my RAM
    H-->>D: interrupt
    F->>D: flush
    F->>D: write the header
    F->>D: flush
    F-->>E: success
```

## The stations

| Station | What it does |
|---|---|
| `edit` | First writes the whole text into `notes.new`, with up to 64 KiB in one request. Then it calls `rename` |
| `files` | Knows files. A library in it, RedoxFS, decides which blocks change |
| `disk` | Knows only blocks of 4,096 bytes. It copies them into RAM that the hardware may read, and sleeps |
| `nvme` | Takes the place of `disk` if the disk is of the kind NVMe, as in most computers of today. `files` sees no difference |
| Hardware | Fetches the blocks from there by itself, and interrupts when it has them. Steps 3 and 4 show it once. Each `write` and `flush` after them also ends with an interrupt |

## Why nothing breaks

**`files` never writes over a block that is in use.** It writes new blocks beside the old ones. At the start of its file system are the **headers**. The newest one says which blocks count.

| If the power fails | On the disk |
|---|---|
| Before step 6 | The old header counts. `notes` has the old text, and `notes.new` is still there |
| During steps 6 and 7 | One of the two headers counts. A half-written one has a wrong checksum, so the old one does |
| After step 7 | The new header counts. `notes` has the new text |

Without the first `flush`, the disk could store the header before the blocks to which it points. Journals of file systems on Linux need the same order.

## What a power cut can still destroy

- **Text that is not saved.** It is only in the memory of `edit`.
- **Half of a long file,** if a program writes over it without the detour through a second file. Each `write` is safe by itself, but not all of them together. `cp` and `>` work like this, as on Linux.
- **Everything, on a disk that lies** about `flush` too. No software can prevent that.

`edit` finds a `notes.new` that was left behind at the next save, and asks what to do with it.

## Exact pages

- [How a file gets to the disk](../design/disk-files.md) follows such a `rename` with the numbers of all blocks.
- [From the disk into a program](../design/disk.md) shows how the driver talks to the hardware.
- [`edit`](../spec/tools.md#edit) and [where files are kept](../spec/files.md#where-files-are-kept) say what is promised.
