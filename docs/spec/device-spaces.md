# What a device can reach

Many devices read and write RAM by themselves (DMA). A disk, for example, writes what it has read directly into the RAM of its driver. Without a limit, a wrong address in the driver would let the disk overwrite any RAM, also the kernel's.

Most computers have a part that can prevent this, the **IOMMU.** It lies between the devices and the RAM and translates each address that a device uses, as the processor does for programs. The kernel uses those of AMD (AMD-Vi) and Intel (VT-d).

**The kernel uses all IOMMUs of a computer, or none.** It uses them only if, by what the firmware and the hardware say:

- there is one group of buses, and the firmware does not say that a device is without an IOMMU. With Intel's, one is there for all devices that no other one names, or else each PCI device that the kernel finds at boot is named. A device that appears later at a place without an IOMMU is not noticed. With AMD's, the kernel does not notice if the firmware leaves a device out
- the firmware's table is not damaged, and does not contradict itself
- they read tables with four levels, and accept all addresses below 2^39
- they can limit interrupts too, and the firmware says where each interrupt controller is
- they can wait until everything that a device has begun has arrived

Otherwise the kernel writes the reason to the serial port, and `iommu` in the [boot information](abi.md#boot-information) is 0. **Then nothing limits devices:** whoever controls one can reach all RAM with it.

Some IOMMUs of Intel cannot force the accesses of a device through the processor's caches. Usually that is only the one for the built-in graphics chip. A device behind it could read what was in a Page before the kernel cleared it. So such devices stay blocked, and `connect_device` refuses them with `InvalidDevice`. If [the firmware needs](#what-the-firmware-asks-for) one of them, it reaches these areas and nothing else. No program ever has a Page there.

**Not done:**

- **A device can lie about its place.** It then reaches what the other one reaches, and can send its interrupts. The ports of PCI Express can refuse places on other buses (ACS Source Validation), but nobody switches that on yet. Devices on the same bus could still imitate each other.
- A virtual device can go around the IOMMU of its virtual computer. A disk of the kind virtio says so, but the kernel does not ask. [The driver](disk.md) refuses such a disk, and somebody else's driver might not.
- Some parts of the chipset have the same place as an interrupt controller. They can send any interrupt, but not reach RAM, and nobody can connect them.
- Devices behind a bridge to old PCI do not have places of their own for the IOMMU. It sees that of the bridge, or the first place on the bus behind it. So such a device stays blocked, whatever is connected with its own place. Whoever connects the place of the bridge connects all of them.
- Two devices behind the same switch of PCI Express can reach each other's registers without passing the IOMMU. So a server should not map a Page at a device address at which registers of a device lie.
- A device that [the firmware needs](#what-the-firmware-asks-for) loses that when it is connected, and nobody can map these areas for it. A graphics chip that shows its picture from there goes dark.
- Whoever can make a DeviceSpace can slow down the devices of others, by unmapping all the time.
- Nobody but the reader of the serial port hears of blocked accesses.
- Nothing limits how often a device interrupts, or how much of the memory's speed it uses.
- Large Pages.

## DeviceSpaces

A **DeviceSpace** is an [AddressSpace](address-spaces.md) for a device. It is the top of a map from the addresses that the device uses to Pages. Under it are the same PageTables and Pages, with the same four levels, and `map_page`, `map_table`, `unmap`, `copy` and `revoke` do the same. These things are different:

| | AddressSpace | DeviceSpace |
|---|---|---|
| Who uses it | Threads, through `attach` | Devices, through [`connect_device`](#connecting-a-device) |
| `access` | Read, Write, Extra, Combine | Read and Write. Everything else is `InvalidAccess` |
| Pages | All | Only those of RAM. A Page of device memory is `InvalidAccess` |
| Addresses that are refused | From `0x7fff_ffff_f000` on | From `0x80_0000_0000` (512 GiB) on, and `0xfee0_0000` to `0xfeef_ffff`, where a write is an interrupt |
| The kernel's half | In every one | None |

Both `map_page` and `map_table` refuse these addresses.

**One capability has one mapping,** as always. A driver and its device both need the Page, so the server that maps it uses two copies of the capability.

**When `unmap`, `delete`, `revoke` or `connect_device` returns, the device cannot use the old mapping any more,** and nothing that it has begun with it is still on its way to RAM. So the RAM can be used for something else at once. In the same way, a new mapping works when `map_page` or `connect_device` returns. If an IOMMU does not answer within 100 ms, the kernel stops the computer.

Whoever makes a DeviceSpace needs no permission for that. It has an effect only when a device is connected with it.

## Connecting a device

The permission **Devices** is a [capability without an object](devices.md#permissions-without-an-object), like Interrupts. It names a range of [places](pci.md#places), which are numbers from 0 to 65,535 for PCI devices. The first program gets all of them.

`connect_device(devices, place, space)` lets the device at this place use a DeviceSpace. From then on, a device that gives this place in its accesses reaches what is mapped there, and nothing else.

- **Each device is blocked** as long as it is not connected. This begins before the first program runs. There is [one exception](#what-the-firmware-asks-for).
- A device has at most one connection. A new `connect_device` replaces the DeviceSpace, and the device can be blocked for a moment meanwhile. With 0 instead of a DeviceSpace, it ends the connection.
- Several devices can use the same DeviceSpace.
- The kernel keeps a copy of the capability for the DeviceSpace, as a child of the one given. So *revoking* that one ends the connection, and *deleting* it does not. A connection that has ended in this way does not count any more.
- The connection stays if the capability for the Devices is deleted or revoked.
- At most 64 devices can be connected.
- The kernel does not check whether there is a device at the place. It refuses only the places of the IOMMUs and of the interrupt controllers, those behind an IOMMU that [cannot protect the caches](#what-a-device-can-reach), and with Intel's IOMMUs those that none covers.

**A driver should not get Devices,** not even for its own place. With them, it could connect its device again after a server has ended the connection. So the server that connects the device also calls `message_of`, and tells the driver the result.

## Interrupts as messages

A device sends a [message interrupt](devices.md#interrupts) by writing a value to an address, so without a limit it could send any interrupt, also one of another driver. With an IOMMU, **a device can send only the interrupts that were given to it:**

- `message_of(interrupts, number, devices, place)` gives the number to the device at this place, and returns the address and the value that the driver must write into the device. It needs both permissions.
- The device must be connected.
- A number belongs to at most one device. If it belonged to another one, that one cannot send it any more when the call returns. A signal from before can still arrive.
- When the connection of the device ends, also by `revoke`, it loses its numbers. It keeps them if a capability for the Interrupts is deleted or revoked. A new DeviceSpace for the same device changes nothing about them.
- All other messages of a device are blocked. There is one exception: with an IOMMU of AMD, a device can still send the interrupt that calls the firmware (SMI), unless the firmware prevents that.

Without an IOMMU, `message_of` checks the same permissions, but needs no connection, and nothing stops a device from sending other messages.

Interrupts that arrive on lines come from the interrupt controllers, and work as before. A device can still raise a line that it shares with others.

## What is blocked is reported

If a device tries something that it may not do, nothing happens in RAM. The device may notice it or not: some report an error, and others believe that everything went well.

The kernel writes a line for it to the serial port, as for a fault that nobody handles:

```text
blocked: device 00:03.0 access 0x1f37000
blocked: device 00:03.0 interrupt
blocked: at least 119 more
```

The line says `read` or `write` if the hardware reports it, and else `access`. The address can be rounded down to a Page.

It looks for such reports when programs have run for 10 ms, and before the processor sleeps. It writes at most one line each time, and at most 10 in a second for all devices together. When the second is over, one more line says how many reports it has left out. So a hostile device cannot fill the log, or keep the kernel busy, but it can hide what others do. If the kernel looks too late, reports can be lost. What is blocked while the processor sleeps is reported after that.

## What the firmware asks for

Some devices are used by the firmware also while the system runs, such as a keyboard at USB that looks like an old one, or a graphics chip that shows its picture from ordinary RAM. The firmware's tables then name the areas of RAM that this device must reach.

**Until somebody connects such a device, it reaches exactly these areas.** If an area for AMD's IOMMU has only a part of a Page, the device reaches the whole Page. AMD's manual allows that, and Intel's says that such a table is wrong. They are never part of an Untyped, neither of RAM nor of device memory. If an area overlaps RAM that is free or that the kernel uses, the kernel does not allow it, and writes that to the serial port. After the first `connect_device` for this place, only the connection counts. So with 0, it takes these areas away, also if there was no connection.

## Limits

| What | Limit |
|---|---|
| Devices that are connected at the same time | 64, also for places without a device |
| Places | 65,536, which is one group of buses |
| Numbers for messages | 48, for all devices together |

## Example

A server starts the driver for a disk at the place `00:03.0`, which is the number 24. It holds Devices for all places in slot 7 and Interrupts for all numbers in slot 4. The Page for the disk is in slot 60, and is mapped for the driver. A copy of its capability is in slot 61.

| Step | Call | Effect |
|---|---|---|
| 1 | `retype(0:8, 9, 0, 1, 70)` | A DeviceSpace in slot 70 |
| 2 | `connect_device(0:7, 24, 0:70)` | The disk is connected, and still reaches nothing |
| 3 | `map_table(…, 0:70, 0x1000_0000)`, three times | The PageTables for this address |
| 4 | `map_page(0:61, 0:70, 0x1000_0000, Read + Write)` | The disk reaches this Page at `0x1000_0000` |
| 5 | `message_of(0:4, 128, 0:7, 24)` | The address and the value for the disk |
| 6 | The driver tells the disk to write to `0x1000_1000`, by mistake | `blocked: device 00:03.0 access 0x10001000`. No RAM changes |
| 7 | `revoke(0:70)`, and `delete(0:70)` | The disk reaches nothing any more, and nothing is on its way to the Page. `unmap(0:61)` makes the copy ready for another mapping |
