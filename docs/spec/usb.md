# USB

The program `usb` drives one USB controller and the keyboards that are connected to it, directly or behind a hub. It is an ordinary program. It offers no service, and is only a client: it tells [the keyboard server](keyboard.md#key) which keys are pressed, and moves bytes to and from sticks for [`stick` and `stick-disk`](usb-devices.md).

Every controller has a driver of its own, called `usb/1` to `usb/8`. [`init`](init.md#usb-controllers) starts them. If one crashes, the others go on.

The controller must speak **xHCI**, the interface of all computers since about 2015. The rules for it are in the public specification "eXtensible Host Controller Interface" by Intel, and those for devices in "Universal Serial Bus 2.0" and "Device Class Definition for Human Interface Devices".

**Not done:**

- All other devices apart from keyboards and sticks.
- The USB 3 half of hubs. [Sticks behind one](#ports-of-usb-3) work with the speed of USB 2.
- Controllers of the older kinds (UHCI, OHCI, EHCI). Some Intel computers from about 2012 to 2014 connect their ports to such a controller until somebody changes the settings of a PCI device, which Hyle does not do.
- The lights for Caps Lock, keys for volume and the like, and saving power.
- **Only QEMU has tried it so far.** Its controller needs no memory of its own, and is never used by the firmware when Hyle starts. Its hub is as slow as its keyboard.

## What it trusts

**It believes nothing that a device or the controller says.** Anybody can plug in a device, and it can send any bytes. Every length and number is checked before it is used, and a wrong one costs only this device.

**A hostile keyboard can disturb the others:** it can type so much that [the 64 places](keyboard.md#next_key) for keys are full, or that its driver uses up its share of the processor's time.

**A new keyboard is accepted at once,** with a line in the log. Whoever can plug in a device can type, as on other systems. A device can also claim to be a keyboard.

The controller writes to RAM by itself. [An IOMMU](device-spaces.md) limits it to the memory of its driver. Without one, the driver must be trusted like the kernel.

## Getting the controller ready

1. `usb` checks whether it can use the controller. Otherwise it ends with [the code 2](#how-it-ends), and has changed nothing. With `disks=yes`, it connects to `usb-disks` before that, so that [nobody waits for it](usb-devices.md#looked). With `reset=yes`, it leaves this step out.
2. It takes the controller from the firmware, which often uses it to imitate a PS/2 keyboard. It asks, waits for up to 1 second, and then goes on in any case. It also switches off the interrupts for the firmware.
3. It stops the controller, and resets it only when it has stopped. After it has asked for the reset, it touches no register for 1 ms, because some controllers of Intel stop the whole computer otherwise. Then it waits until the controller says that the reset is over and that it is ready. All of this has 5 seconds.
4. Only now, after the reset, it calls [`switch_on`](pci.md#switch_on). Before, the controller could still use addresses that the firmware has given it, and somebody else may have that RAM by now.
5. It connects its interrupt, gives the controller its queues, and lets it run.
6. It switches on the power of every port, and looks at each one, because devices can be there already. The controller has a list that says which ports are for USB 2, and which for [USB 3](#ports-of-usb-3).

**What the controller says about errors counts only after the reset.** Until then, they can come from the firmware, or from switching off a controller that was still running.

**`usb` can use a controller if** all of this is so:

- It sends interrupts as messages, in one of [the two ways](pci.md#switch_on).
- Its Pages have 4,096 bytes, and it asks for at most 128 of them for itself. `usb` gets them in pieces of 4, because it can have at most [63 pieces](memory-server.md#device_pages).
- It takes addresses with 64 bits, or all addresses that `usb` has got for it are below 4 GiB. Four models of ASMedia (`1b21:1042`, `1142`, `2142` and `3242`) say that they take 64 bits, and do not. They count as controllers with 32 bits.

**The firmware does not imitate a PS/2 keyboard any more** as soon as `init` calls [`hand_over`](pci.md#hand_over) for the controller, also if `usb` then ends with the code 2. From then on, a USB keyboard works only through `usb`. Whoever needs the firmware's keyboard can write [`usb.interrupts = none`](settings.md#settings-of-the-system).

**All RAM for the controller** is there from step 1 on, and `usb` gives none of it back while it runs.

## A new device

`usb` gets one device ready at a time, because every new one answers at the address 0 first. Meanwhile it goes on with all others, so no device can make another one wait for its keys.

| Step | What | At most |
|---|---|---|
| 1 | The device must stay connected without a break for 100 ms. That runs for all new devices at the same time | |
| 2 | `usb` looks at the port once more. If the device is still there and has not changed, its port is reset, and tells how fast the device is. Then `usb` waits 50 ms | 1 s |
| 3 | The controller gives it an address. `usb` waits 10 ms | 1 s for each command to the controller |
| 4 | `usb` reads the first 8 bytes of the description of the device. They say how long its packets can be, and `usb` tells the controller | 1 s for each request |
| 5 | It reads the whole description, and that of the first configuration, which it uses. Up to 16,384 bytes of it count, because [cameras](usb-devices.md#looked) can have long ones | The same |
| 6 | If it is a hub, a keyboard or a stick, `usb` chooses this configuration, and starts to use it | The same |

- **Devices wait in the order in which they came.** One that has failed, or that comes again, goes to the end.
- **One attempt has 5 seconds for everything together.** If a step fails, or takes too long, the attempt has failed. After 3 attempts, `usb` ignores the device until somebody pulls it out. An attempt has also failed if the controller has no room for the device, or not enough time on the bus.
- **If `usb` drops an attempt or does not use a device, it disables its port.** Otherwise the device could still answer at the address 0, together with the next one. Only when the port is off, or the device is gone, does `usb` let the controller forget a device that has an address. A port of the controller has 1 second to go off, and then `usb` goes on in any case. The controller may give that address to the next device at once, and both would answer. That holds only for ports of USB 2. One of USB 3 stays on, because it does not notice any more that the device is pulled out when it is disabled (section 4.19.1.2.1 of xHCI 1.2).
- **[A stick](usb-devices.md#from-a-device-to-its-orders) is offered to a server,** first to `stick-disk` if `disks` is `yes`, and then to `stick`. It gets no attempt beyond the three if nobody wants it. When `stick-disk` passes it on, the attempts are counted anew.
- **Every other device is left alone.** `usb` writes to the log what it is, and lets the controller forget it.
- **There is room for 16 keyboards, hubs and sticks together.** Further ones are ignored until another one is gone, and the log says so.

**A command that hangs is usually the fault of the device,** above all the one that gives it an address. So after 1 second, `usb` tells the controller to give the command up, and the attempt has failed. Only if the controller has not done that after 5 more seconds, it is broken, and `usb` ends with the code 1. The same goes if the controller refuses to forget a device, because nobody knows then which RAM it still uses. If it only refuses to stop an endpoint, or does not answer that in time, `usb` lets it forget the whole device, ignores it until somebody pulls it out, and all others go on.

**A request that takes too long can still write to RAM.** So `usb` stops this endpoint of the device, and uses the RAM again only when the controller says that it has stopped. That is a command too, with the same limits.

**After an error, an endpoint of the device stands still.** Before `usb` uses it again, it tells the controller to reset it and where to go on. The endpoint for reports is [cleared](usb-devices.md#clearing-an-endpoint) on both sides. If a slow device is behind a fast hub, the hub gets the request `CLEAR_TT_BUFFER` after an error in a control request or at a bulk endpoint.

## Hubs

A hub is a device with ports of its own. `usb` switches on the power of all its ports, waits as long as the hub asks for, and then watches them. The hub reports changes, and `usb` treats a device there as in [the section above](#a-new-device).

- There can be up to 5 hubs one behind the other, as the specification allows. A device behind more is ignored.
- Only the first 15 ports of a hub count. The controller has no way to tell further ones apart.
- A hub of USB 3 has two halves, and appears as two devices. `usb` sees only the half for USB 2.
- If a slow device is behind a fast hub, the controller must know which hub and which port that is.
- **If a hub is gone, all devices behind it are gone too,** also if nobody reports them.

## Ports of USB 3

A blue port is two ports for the controller: one of USB 2 and one of USB 3. A device uses only one of them, and a hub of USB 3 both. Keyboards are always at the half for USB 2. A stick of USB 3 is at the other one, so without it, most sticks of today would not appear at all.

- **The port trains the connection by itself.** `usb` waits until the port says that it is enabled, and resets it only if it is not after 1 second.
- **If that has failed, the port says that nothing is connected.** Only the state of its link shows it ("compliance mode" or "inactive"), and for the first of these there is not even an event. So `usb` looks at the link of every such port 1 second after the start, and 1 second after each event of a port. If it has failed, the port gets a "warm reset". After three of them, it gets another one only every 10 seconds, until something is connected there. `usb` never gives up, because somebody can have exchanged the device, and the port does not tell.
- **Every speed is accepted,** also those above 5 Gbit/s, which have numbers above 4.
- The largest packet at the start has 512 bytes. The description gives it as an exponent: 9 means 512. A bulk endpoint can send several packets in a row, and its additional descriptor says how many.
- **If a hub is at the half for USB 3, `usb` switches this port off.** The hub then works through its other half, and what is behind it should connect there too, at the speed of USB 2. Nobody has tried that with a real hub. The port is switched on again when its other half says that the hub is gone, or at once if that has happened already. If no other half has come within 1 second, it is switched on again too. Section 4.24.2.2 of xHCI 1.2 says which two ports belong together.
- In the log, the port has the number that the controller gives it. So the same hole in the case has two numbers.

## Sticks

What a stick is, and what `usb` does for it, is in [Devices on USB for other programs](usb-devices.md). One transfer of a stick can have 65,536 bytes. While it runs, `usb` goes on with all other devices, so a slow stick holds up no key.

## Keyboards

`usb` uses the first part of a device that says it is a keyboard with the simple "boot" protocol: class 3, subclass 1, protocol 1, with an endpoint for interrupts towards the computer. Nearly every keyboard has one, because the firmware needs it too. It chooses this protocol, and asks the keyboard to report only changes. A keyboard may refuse the second request.

A report has 8 bytes: one with a bit for each of the keys Ctrl, Shift, Alt and "Windows" on both sides, one without a meaning, and up to six keys that are held down, by [their numbers](keyboard.md#key). A shorter report is ignored. Some keyboards send more than 8 bytes. So `usb` asks for as many as the largest packet of the endpoint has, up to 64, and uses the first 8.

`usb` compares each report with the one before:

1. For each key that is not there any more, it calls [`key`](keyboard.md#key) with 0.
2. For each key with a bit that is new, it calls `key` with 1.
3. The same for the six keys, in the order of the report. A number that comes twice counts once.

**If too many keys are held down,** the keyboard sends the number 1 for all six. Then the six keys stay as they were, and only the bits count. The numbers 0, 2 and 3 never stand for a key.

**A key that is held down comes again and again.** A USB keyboard does not do that by itself, so `usb` does: the key that was pressed last comes again after 500 ms, and then every 40 ms, until it is let go or another one is pressed. The eight keys with a bit do not come again. `usb` looks at all reports that have arrived before it repeats a key, and never makes up for repetitions that it has missed. So a late `usb` does not repeat a key that is up already.

**If a keyboard is gone,** `usb` lets go of all its keys. After an error in a report, `usb` makes the endpoint usable again and asks for the next one. After 3 errors in a row, it lets go of all keys, and begins with the device as if it were new. The 100 ms of the first step need not pass again.

## While the keyboard server is missing

`usb` connects to `keyboard` when the first key is pressed. If there is no such service, the key is lost, and `usb` tries it again with the next one. After `Gone`, it does the same. It then first tells the new server which of the eight keys with a bit are held down. It leaves out the others, because the new server would take them for keys that somebody has pressed now.

## Settings

The server expects a [start page](start-page.md#settings-for-servers) with these settings:

| Name | Means | Built in |
|---|---|---|
| `interrupt` | The number of its interrupt, from 128 to 175 | None, so it ends with the code 3 |
| `number` | Its own number, from 1 to 8, for the log | 1 |
| `reset` | `yes`: only take the controller from the firmware, stop and reset it, and end. `no`: serve | `no` |
| `disks` | `yes`: offer each stick to [`usb-disks`](usb-devices.md) first. `no`: never connect to that | `no` |

It also gets its device, this interrupt, and the areas with the registers, as [the driver of a disk](init.md#the-disk) does.

**`usb` watches `clock`,** as [the disk server](disk.md#operations) does. If that ends, it sets its alarm again at the new one, for the full time. A limit or a pause always has its full time, and never more than twice that, also on a processor whose counter stands still while it sleeps, and whatever wakes `usb` in the meantime. Without a clock, it still serves the devices that it knows, but gets no new ones ready and repeats no key.

## How it ends

| Code | Means | Can the controller still write to RAM? |
|---|---|---|
| 0 | `reset=yes` has succeeded | No |
| 1 | The controller has not stopped or not answered in time, or says that it is broken | Perhaps |
| 2 | `usb` cannot use this controller. It has never switched it on | No, unless an earlier driver has crashed |
| 3 | The program cannot start, such as when it does not get its interrupt | Perhaps, if an earlier driver has crashed |

`usb` never tries to repair a controller while it runs. It ends, and `init` [starts it again](init.md#usb-controllers), which resets everything. If all bits of a register are 1, the controller is gone, and that also counts as broken. **A broken controller need not say so with an interrupt.** So while `usb` uses a device, it looks at the state of the controller at least every 2 seconds.

**With `reset=yes`, `usb` does only the steps 2 and 3** of [getting ready](#getting-the-controller-ready). It never switches the device on, and connects no interrupt.

## What it writes to the log

A device is named by its port. `3.2` is port 2 of the hub at port 3. The two numbers are those of the maker and the model, as `lsusb` on Linux shows them. `usb` never writes a text that comes from a device.

| When | Text |
|---|---|
| A keyboard works | `usb/1: port 3: a keyboard, 046d:c31c` |
| A hub works | `usb/1: port 3: a hub with 4 ports, 05e3:0608` |
| A stick | `usb/1: port 3: a stick, 0781:5567` |
| Another device | `usb/1: port 3: Hyle cannot use this device, 0781:5567, class 6` |
| All attempts have failed | `WARN usb/1: port 3: the device does not work: ` and the reason |
| No room | `WARN usb/1: port 3: there are 16 keyboards, hubs and sticks already` |
| A hub is at a port of USB 3, and [its other half](#ports-of-usb-3) has not come within 1 second. Once for each hub | `WARN usb/1: port 3: a hub of USB 3, but its half for USB 2 does not come` |
| 15 seconds after the start, a device or a port still keeps `usb` from calling [`looked`](usb-devices.md#looked). Once for each | `WARN usb/1: port 3: keeps Hyle from choosing a stick, because ` and the reason |
| A keyboard, hub or stick is gone | `usb/1: port 3: gone` |
| [The server has ended twice with this device](usb-devices.md#from-a-device-to-its-orders) | `WARN usb/1: port 3: ignored, the server for sticks has ended twice with it` |
| It ends | `ERROR usb/1: ` and the reason |

The class is that of the device, or that of its first interface if the device names none.

**A device can come and go without end.** So `usb` writes at most 20 lines within a minute. Then it writes once that it leaves out the others. Two lines of the table do not count and always come: the one about `looked`, because each device gets it at most once, and the last one.

## Example

Somebody plugs a keyboard into port 3, and presses Shift and `a`.

| Step | What happens |
|---|---|
| 1 | The controller interrupts: something has changed at port 3. `usb` sets an alarm for 100 ms |
| 2 | The keyboard is still there. `usb` resets the port. The device is slow, with 1.5 MBit/s |
| 3 | It gets the address 1, and says that it is `046d:c31c`, with one interface: class 3, subclass 1, protocol 1. Its endpoint 1 has reports of 8 bytes, at most every 10 ms |
| 4 | `usb` chooses configuration 1 and the boot protocol, and writes `usb/1: port 3: a keyboard, 046d:c31c` |
| 5 | The report `02 00 00 00 00 00 00 00` arrives: the left Shift. `usb` calls `key(0xe1, 1)` |
| 6 | The report `02 00 04 00 00 00 00 00` arrives. `usb` calls `key(0x04, 1)`, and `keyboard` keeps the key `A` |
| 7 | 500 ms later, the key is still held down. `usb` calls `key(0x04, 1)` again |
| 8 | The report `00 00 00 00 00 00 00 00` arrives. `usb` calls `key(0x04, 0)` and `key(0xe1, 0)` |
