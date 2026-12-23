# Objects and capabilities

Everything a program can ask the kernel for is a kernel object, and every request names an object through a capability. This page says which objects exist, how large they are, and what a capability records about them.

**Not specified yet:** how threads run (M3), how page tables are linked together (M3), messages (M4), and interrupts and I/O ports (M5).

## Object types

| Object | Size in bytes | Made by retype | Holds slots |
|---|---|---|---|
| Untyped | 2^n, for n from 6 to 47 | Yes | No |
| CapTable | 64 × 2^n, for n from 1 to 41 | Yes | 2^n − 1 |
| Thread | 2,048 | Yes | 3 |
| Endpoint | 64 | Yes | No |
| Notification | 64 | Yes | No |
| Reply | 64 | Yes | No |
| PageTable | 4,096 | Yes | No |
| Page | 4,096 | Yes | No |

Every object starts at a multiple of its own size.

IrqHandler and IoPortRange are capabilities without an object in RAM. M5 adds them.

### Objects that hold slots

A CapTable and a Thread both contain slots, so both are called **containers**. The first 64 bytes of a container are its header. Its slots follow, numbered from 1. Index 0 is the header and is never a valid slot.

A Thread's three slots hold the capabilities it needs to run:

| Slot | Holds |
|---|---|
| 1 | Its CapTable |
| 2 | Its address space |
| 3 | The Endpoint that receives its faults |

The thread's registers and other state come after its slots.

## What a capability records

| Field | Meaning |
|---|---|
| Kind | The type of the object, or Empty |
| Object | The object's address |
| Size | For Untyped and CapTable: the power of two that is its size in bytes |
| Rights | For Endpoint, Notification and Page |
| Badge | For Endpoint and Notification. 0 means no badge |
| Used | For Untyped: how many bytes from its start are not free |
| Device | For Untyped and Page: whether this is device memory instead of ordinary RAM |

A slot also has four links that connect it to related capabilities. [The derivation tree](../design/capabilities.md) describes them.

## Rights

There are three rights. What each allows depends on the kind of object:

| Right | Endpoint | Notification | Page |
|---|---|---|---|
| Read | Receive messages | Wait for signals | Map it readable |
| Write | Send messages | Send signals | Map it writable |
| Extra | Send a capability along with a message | Nothing | Map it executable |

Capabilities of other kinds have no rights field. Holding one allows everything that can be done with the object.

A new object's first capability has every right. A copy can have fewer rights, never more.

## Untyped

An Untyped covers 2^n bytes. Its `used` field divides them:

```text
start            start + used                 start + size
  |  not free          |  free, and all zero       |
```

- New objects are placed at the first suitable address at or after `start + used`. The `used` mark then moves to the end of the last one.
- `used` goes back to 0 only by a **reset**. This happens during a retype, when the Untyped has no children and no object is dying.
- A reset clears the RAM up to `used`, in steps of at most 4,096 bytes, starting from the end. After each step it lowers `used`, so it can stop halfway and continue later.
- An Untyped may cover device memory instead of RAM. It can only become Pages and smaller Untypeds, which are device memory too. The kernel never reads, writes or clears device memory.

At boot every Untyped has `used` equal to its size, because the kernel does not know what the RAM contains. The first retype resets it.

### Example

A program holds an 8 KiB Untyped in slot 90. It retypes it into two Pages, in slots 50 and 51.

```text
before:  slot 90   Untyped at 0x4a2000, size 8 KiB, used 0
         slot 50   empty
         slot 51   empty

after:   slot 90   Untyped at 0x4a2000, size 8 KiB, used 8 KiB
           slot 50   Page at 0x4a2000
           slot 51   Page at 0x4a3000
```

Another retype of slot 90 now fails, because nothing is free. If the program revokes slot 90, slots 50 and 51 become empty. The next retype of slot 90 clears the 8 KiB, lowers `used` to 0, and can use the RAM again.

## When an object dies

An object is live as long as at least one capability names it. When the last one is deleted, the kernel destroys the object:

- An Endpoint, Notification, Reply, Page or PageTable is finished at once.
- A container becomes **dying**. The kernel deletes the capabilities in its slots one at a time, which can make further objects die. The container is finished when all its slots are empty.
- An Untyped is never destroyed. Deleting its capability removes only that record. Everything made from it stays live, and its children become children of its parent.

RAM of a dying object is not free. A reset therefore first finishes all destruction that is still pending, anywhere in the system.

**A cycle keeps itself alive.** If a CapTable holds the only capability to itself, it is live although no program can reach it. The same goes for two tables that name each other. Revoking the Untyped they came from destroys them.
