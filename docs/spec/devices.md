# Devices

A device driver is an ordinary program. It needs three things from the kernel: to hear when its device wants something, to reach the device's I/O ports, and to reach the device's memory. This page specifies all three.

**Not done:**

- **A device can send so many interrupts as messages that nothing else runs.**
- **On a computer without an [IOMMU](device-spaces.md), nothing limits what a device does by itself.** A device that writes to RAM on its own (DMA) can overwrite any RAM, also the kernel's, and a message can be one that stops the computer. So whoever controls such a device must be trusted like the kernel.
- No call returns the physical address of a Page, which DMA needs without an IOMMU. A server can work it out from the [boot information](abi.md#boot-information) and the order in which it has made its Pages. The root program [does this](memory-server.md#device_pages) for drivers.
- Large Pages.

## Permissions without an object

Four kinds of capability name a range of numbers instead of an object in RAM:

| Kind | Its numbers | The first program gets |
|---|---|---|
| Interrupts | 0 to 176, as below | All of them, in slot 4 |
| Ports | I/O ports 0 to 65,535 | All of them, in slot 5 |
| Shares | [Shares of the time](processor-time.md) 0 to 63 | All of them, in slot 6 |
| Devices | [Places of PCI devices](device-spaces.md#connecting-a-device) 0 to 65,535 | All of them, in slot 7 |

`narrow` makes a copy for a smaller range. So a server that holds all ports can give a driver exactly those of its device. All four kinds can be copied, moved, sent, deleted and revoked like others. They have no rights and no badge. Deleting one changes nothing about the device or the share.

## Interrupts

| Number | Source |
|---|---|
| 0 to 15 | The numbers that the original PC gave to its devices, such as 0 for the old timer, 1 for the keyboard and 4 for the first serial port. The kernel finds out on which line each one arrives |
| 16 to 127 | The line with this number at the interrupt controllers for devices (I/O APICs). Most PCI devices use these |
| 128 to 175 | Messages. A modern PCI device sends one by writing a value to an address, instead of using a line. The driver must first allow it to write to memory by itself. With an IOMMU, a device sends [only the numbers that it was given](device-spaces.md#interrupts-as-messages) |
| 176 | [The timer](#the-timer), which is a part of the processor |

**The kernel assumes how a line works:** numbers 0 to 15 report changes and are active high, unless the firmware says otherwise, and the others stay active until served and are active low. Some computers have devices on the first 16 lines that work like the others, without the firmware saying so. Their drivers may never hear of them. A call to choose this does not exist yet.

**Each line has one number.** If one of the numbers 0 to 15 arrives on a line whose own number is another one, that other number does not exist. If two of them name the same line, only the first one counts, and the second keeps the line with its own number. In QEMU, for example, number 0 arrives on line 2, so there is no number 2.

**An interrupt arrives as a signal.** `bind` connects a number with a Notification and switches the interrupt on. When it comes, the kernel sets the bits of the badge there, as `signal` does. So one Thread can wait for several devices, and knows which of them called.

**After a signal, the driver must call `acknowledge`** before it hears of the same interrupt again. The order for a driver is:

1. `bind`, and serve the device once. It may have called before, and some devices call only once until they are served.
2. `wait`, or `recv` with the Notification if it has clients too.
3. Serve the device.
4. `acknowledge`, and back to step 2.

What comes between the signal and `acknowledge` is not lost: if the device needs something then, the next signal follows right after `acknowledge`. This limits how often a line can interrupt: at most twice for each `acknowledge`. Otherwise a device that keeps its line active, or calls very often, could keep every program from running. The kernel cannot limit messages in this way.

**A signal can come without a reason,** for example because of an interrupt from before `bind`, or from another device on the same line. A driver must look at its device to know.

**Connections:**

- A number has at most one. A new `bind` replaces the old one and starts afresh: the first interrupt gives a signal, whatever the driver before has left open.
- `bind` puts a copy of the capability for the Notification into a table of the kernel. The copy is a child of the one given, so *revoking* that one ends the connection. *Deleting* it does not, because the copy keeps the Notification alive.
- `bind` with 0 instead of a Notification ends the connection.
- Without a connection, nobody hears an interrupt. `bind` with 0 switches the line off at once. If the capability was revoked, the kernel does it when the next interrupt comes. Messages are ignored. `acknowledge` then does nothing.
- The connection stays if the capability for the Interrupts is deleted or revoked. A driver that has lost it can get one more signal from a line, because it cannot `acknowledge` it. Messages go on arriving until the connection ends.

**Several devices can share a line.** Then a server must hold the connection, signal all their drivers, wait until each has served its device, and only then `acknowledge`. One driver that never answers silences the others.

## The timer

The processor has a timer that counts in steps of less than a microsecond. The kernel needs it for turns and shares, and lets one program use it besides. That one can offer pauses and alarms to all others.

- `bind` connects number 176 with a Notification, as for any other.
- `set_timer(interrupts, 176, nanoseconds)` asks for one signal, at the earliest after this time. A new `set_timer` replaces the old one, and 0 ends it without a signal.
- The time starts when the kernel is entered for this call. It goes on while the processor sleeps, and while nobody is connected.
- The signal goes to the Notification that is connected when the time is over. If there is none, no signal comes, also not after a later `bind`. `bind` itself does not change the time.
- `set_timer` returns the time since boot in nanoseconds, from which the new time counts. It never goes back. With 0 instead of a time, a program can ask only for that. This works also if the processor has no steady counter, so a program needs no other clock for pauses.
- The kernel looks at the timer before it handles a call. So a time that is over still gives its signal, even if the call is the next `set_timer`.
- `acknowledge` is not needed and does nothing: each `set_timer` brings at most one signal.
- The signal can come later than asked for, but never earlier. It comes when the kernel is entered next, which the timer brings about.
- The longest time is one hour. A longer one counts as one hour, so a program that waits longer must ask again.

**Example:** a clock has Interrupts 176 to 176 in slot 21, and a Notification with badge 1 in slot 22. After `bind(0:21, 176, 0:22)`, a client wants to sleep for 3 ms, and another one for 5 ms. The clock calls `set_timer(0:21, 176, 3_000_000)` and waits. The answer is 8,000,000, so the pauses end at 11,000,000 and 13,000,000. After the signal, it calls `set_timer(0:21, 176, 0)`, which returns 11,200,000. So it wakes the first client, and asks for the 1,800,000 that are left of the 5 ms.

## Ports

`port_in` and `port_out` read or write 1, 2 or 4 bytes at a port. The kernel only checks that all ports touched are in the range. **It does not check what the access does.** Some ports control the whole computer: with all of them, a program can restart it, or change what the interrupt controller does. So a server should hand out narrow ranges, and know what each port does: the keyboard's port 0x64 can restart the computer too. `port_in` returns a number whose upper bits are 0.

## Device memory

The first program gets Untypeds of **device memory** for the physical addresses that belong to devices or to the firmware. It can turn them into Pages and map those like others.

| Physical addresses | Handed out |
|---|---|
| RAM that is free, that the kernel or the bootloader uses, or that is broken | No |
| The registers of the interrupt controllers, and 1 MiB from `0xfee0_0000` on, where a write is an interrupt message | No |
| The registers of every IOMMU that the firmware names, also if the kernel does not use it. Whoever reaches them could switch it off. If the firmware's table is damaged, the kernel cannot know them | No |
| Areas that [the firmware needs a device to reach](device-spaces.md#what-the-firmware-asks-for) | No |
| The firmware's tables and its own RAM otherwise | Yes. The kernel does not need them after boot |
| Everything else that the processor can address, up to 2^47 | Yes |

- The kernel never reads, writes or clears device memory, with one exception: [it writes text](kernel-text.md) into the memory of the screen, before the first program runs and when the computer stops. It uses `Combine` for that, as described below.
- Pages of it are mapped without caching, so that every access reaches the device, in order.
- **For the memory of a screen,** a program can map them with [Combine](address-spaces.md#access) instead. The processor then still caches nothing, but it collects writes. Reading is as slow as before. Writes that must have arrived need the instruction `sfence` after them.
- One Page should not be mapped in both ways at once. The kernel does not check that, because it happens only through two capabilities for the same Page. Makers of processors advise against it.
- An access to an address where no device is can stop the computer.
- The boot information says at which physical address each of these Untypeds starts, where the screen is, and where the firmware's tables are. The tables say which PCI device uses which line.
- A driver finds the address of its device in the device's configuration, and needs the Page at exactly that place. `retype` hands out addresses in order, so a server can split an Untyped into halves until it has the right piece.

## Example

A driver for the old PC timer. It holds Ports 0x40 to 0x43 in slot 20, Interrupts 0 to 0 in slot 21, and a capability for a Notification with badge 1 in slot 22.

| Step | Call | Effect |
|---|---|---|
| 1 | `bind(0:21, 0, 0:22)` | Interrupt 0 is connected and switched on |
| 2 | `port_out(0:20, 0x43, 1, 0x34)` | The timer expects a new speed |
| 3 | `port_out(0:20, 0x40, 1, 0x9c)`, then `0x2e` | It now fires 100 times per second |
| 4 | `wait(0:22)` | Sleeps, and returns 1 when the timer fires. The first time, this can be a tick from before step 2 |
| 5 | `acknowledge(0:21, 0)` | The next tick can come |

`port_out(0:20, 0x44, 1, 0)` fails with `OutOfRange`.
