# Objects and capabilities

Everything a program can ask the kernel for is a kernel object, and every request names an object through a capability. This page says which objects exist, how large they are, and what a capability records about them.

## Object types

| Object | Size in bytes | Made by retype | Holds slots |
|---|---|---|---|
| Untyped | 2^n, for n from 6 to 47 | Yes | No |
| CapTable | 64 × 2^n, for n from 1 to 41 | Yes | 2^n − 1 |
| Thread | 2,048 or 4,096 | Yes | 3 |
| Endpoint | 64 | Yes | No |
| Notification | 64 | Yes | No |
| Reply | 64 | Yes | No |
| PageTable | 8,192 | Yes | No |
| AddressSpace | 8,192 | Yes | No |
| Page | 4,096 | Yes | No |
| DeviceSpace | 8,192 | Yes | No |

Every object starts at a multiple of its own size.

The first 4,096 bytes of a PageTable, AddressSpace or DeviceSpace are the entries that the processor or the [IOMMU](device-spaces.md) reads. The rest says, for each entry, which slot holds the capability that is mapped there.

Interrupts, Ports, Shares and Devices are [capabilities without an object](devices.md#permissions-without-an-object).

### Objects that hold slots

A CapTable and a Thread both contain slots, so both are called **containers**. The first 64 bytes of a container are its header. Its slots follow, numbered from 1. Index 0 is the header and is never a valid slot.

A Thread's three slots hold the capabilities it needs to run:

| Slot | Holds |
|---|---|
| 1 | Its CapTable |
| 2 | Its address space |
| 3 | The Endpoint that receives its faults |

The thread's registers and other state come after its slots. A Thread of 4,096 bytes also has room for the registers of AVX-512, as [Threads](threads.md#floating-point-and-vector-registers) explains.

## What a capability records

| Field | Meaning |
|---|---|
| Kind | The type of the object, or Empty |
| Object | The object's address |
| Size | For Untyped, CapTable and Thread: the power of two that is its size in bytes |
| Rights | For Endpoint, Notification and Page |
| Badge | For Endpoint and Notification. 0 means no badge |
| Used | For Untyped: how many bytes from its start are not free |
| Device | For Untyped and Page: whether this is device memory instead of ordinary RAM |
| Mapping | For Page and PageTable: the table entry where it is mapped, or none |

A slot also has four links that connect it to related capabilities. [The derivation tree](../design/capabilities.md) describes them.

## Rights

There are three rights. What each allows depends on the kind of object:

| Right | Endpoint | Notification | Page |
|---|---|---|---|
| Read | Receive messages | Wait for signals | Map it readable |
| Write | Send messages | Send signals | Map it writable |
| Extra | Send a capability along with a message | Nothing | Map it executable |

Capabilities of other kinds have no rights field. Holding one allows everything that can be done with the object.

On an Endpoint, seL4 calls the Extra right Grant.

A new object's first capability has every right. A copy can have fewer rights, never more.

## Untyped

An Untyped covers 2^n bytes. Its `used` field divides them:

```text
start            start + used                 start + size
  |  not free          |  free, and all zero       |
```

- New objects are placed at the first suitable address at or after `start + used`. The `used` mark then moves to the end of the last one.
- `used` goes back to 0 only by a **reset**. This happens during a retype, when the Untyped has no children.
- A reset clears the RAM up to `used`, in steps of at most 4,096 bytes, starting from the end. After each step it lowers `used`, so it can stop halfway and continue later. A reset that was started is always completed before new objects are placed.
- An Untyped may cover device memory instead of RAM. It can only become Pages and smaller Untypeds, which are device memory too. The kernel never reads, writes or clears device memory, so resetting it only sets `used` to 0.

An Untyped made by retype starts with `used` 0. At boot every Untyped has `used` equal to its size, because the kernel does not know what the RAM contains. The first retype resets it.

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

Another retype of slot 90 now fails, because nothing is free. If the program revokes slot 90, slots 50 and 51 become empty. The next retype of slot 90 finds no children. It clears the 8 KiB, lowers `used` to 0, and can use the RAM again.

### Lending free RAM

Exactly one capability names each Untyped, and it cannot be copied. A program that moves an Untyped to another program no longer has a capability to revoke. To be able to take it back, first retype it into one Untyped of the same size, then give that one away. Revoking the outer Untyped takes back the inner one and everything made from it.

## When an object dies

An object is live as long as at least one capability names it. What happens when the last one is deleted depends on the object:

- **Reply:** finished at once. If a Thread waits for its answer, that Thread gets an error.
- **Endpoint, Notification:** finished at once if no Thread is in its queue, and for an Endpoint, if no Thread waits for the answer to a message that came through it. Otherwise it is **dying**, like a container without slots. The kernel [ends the wait](messages.md#when-waiting-ends-early) of its Threads one at a time, and then finishes it. No other Thread can reach it any more. A Thread that [uses](messages.md#waiting-for-a-message-or-a-signal) a Notification in `recv` is not in its queue. It goes on waiting for messages.
- **Page:** finished at once. Deleting any capability for a Page, not only the last one, first removes its mapping.
- **PageTable, AddressSpace, DeviceSpace:** finished at once. Everything mapped directly in it becomes unmapped. A PageTable is first removed from the table above it.
- **Container:** it becomes **dying**. The kernel empties its slots one at a time, which can make further objects die. The container is finished when all its slots are empty. A dying Thread never runs again, from the moment its last capability is deleted.
- **Untyped:** it stops existing. Everything made from it stays live and becomes a child of its parent.

### Who empties a dying object

A **dying object** is a container, an Endpoint or a Notification that no capability names any more, but that still holds something. Emptying an Endpoint or Notification means to end the waits there.

A dying object takes the place of its last capability in the derivation tree. It therefore still counts as a child of the Untyped it was made from, and that Untyped cannot be reset. Three things empty it:

1. `revoke` of the Untyped it was made from, or of one further up.
2. `retype` of that Untyped, when the new objects do not fit in the free part.
3. The kernel, a little at a time, once for every 10 ms that programs have run, and when no Thread can run. It takes turns: each dying object gets one step, and then the next one. So a large CapTable does not hold up the Threads that wait at an Endpoint, and nobody can keep the objects of others from being emptied.

So whoever holds the Untyped can always get the RAM back without waiting for anyone else's destruction. Nobody pays for a container made from someone else's RAM, apart from this small share.

**Until its turn comes, a capability in a dying container still counts.** A Thread whose only capability is in a dying CapTable keeps running until the kernel reaches that slot. To be sure that something is gone, revoke the Untyped it was made from.

### Cycles

If a CapTable holds the only capability to itself, it is live although no program can reach it. The same goes for two tables that name each other. Revoking the Untyped they came from destroys them.

### Losing RAM for good

Only the capability for an Untyped, or for one further up, gives its RAM back. An Untyped made at boot has nothing further up. If its capability is deleted, no program can use the free part of that RAM again, or reclaim the rest, until the computer restarts. The kernel does not prevent this. So the first program must keep those capabilities, and hand out only Untypeds made from them.
