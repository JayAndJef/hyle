# USB

The program `usb` drives one USB controller and the keyboards that are connected to it, directly or behind a hub. It is an ordinary program. It offers no service: it tells [the keyboard server](keyboard.md#key) which keys are pressed, and is only a client.

Every controller has a driver of its own, called `usb/1` to `usb/4`. [`init`](init.md#usb-controllers) starts them. If one crashes, the others go on.

The controller must speak **xHCI**, the interface of all computers since about 2015. The rules for it are in the public specification "eXtensible Host Controller Interface" by Intel, and those for devices in "Universal Serial Bus 2.0" and "Device Class Definition for Human Interface Devices".

**Not done:** sticks and all other devices apart from keyboards, controllers of the older kinds (UHCI, OHCI, EHCI), the faster half of a USB 3 hub, the lights for Caps Lock, keys for volume and the like, and saving power.

## What it trusts

**It believes nothing that a device or the controller says.** Anybody can plug in a device, and it can send any bytes. Every length and number is checked before it is used, and a wrong one costs only this device.

**A new keyboard is accepted at once,** with a line in the log. Whoever can plug in a device can type, as on other systems. A device can also claim to be a keyboard.

The controller writes to RAM by itself. [An IOMMU](device-spaces.md) limits it to the memory of its driver. Without one, the driver must be trusted like the kernel.

## Getting the controller ready

1. `usb` checks whether it can use the controller: it has interrupts as messages, Pages with 4,096 bytes, and needs at most 128 Pages for itself. Otherwise `usb` ends with [the code 2](#how-it-ends).
2. It takes the controller from the firmware, which often uses it to imitate a PS/2 keyboard. It asks, waits for up to 1 second, and then goes on in any case. It also switches off the interrupts for the firmware.
3. It stops and resets the controller. For both, it has 5 seconds. It touches no other register while the controller says that it is not ready.
4. It connects its interrupt, gives the controller its queues, and lets it run.
5. It looks at every port, because devices can be there already.

**After step 2, the firmware does not imitate a PS/2 keyboard any more.** From then on, a USB keyboard works only through `usb`.

## A new device

`usb` gets one device ready at a time, because every new one answers at the address 0 first. Meanwhile it goes on with all others: no device can hold up the keys of another one.

| Step | What | At most |
|---|---|---|
| 1 | The device must stay connected without a break for 100 ms | |
| 2 | Its port is reset, and tells how fast the device is. Then `usb` waits 50 ms | 1 s |
| 3 | The controller gives it an address. `usb` waits 10 ms | 5 s, as for every command to the controller |
| 4 | `usb` reads the description of the device, and that of its first configuration. Of a long one, it looks only at the first 1,024 bytes | 1 s for each request |
| 5 | If it is a hub or a keyboard, `usb` chooses this configuration, and starts to use it | 1 s for each request |

- **Every other device is left alone.** `usb` writes to the log what it is, and gives it no configuration.
- **If a step fails, `usb` tries this device again,** 3 times in all. Other new devices come first. After that, it ignores the device until somebody pulls it out. One attempt has 5 seconds for everything together.
- **If the controller itself does not answer a command within 5 seconds,** it is broken, and `usb` ends with the code 1.
- **There is room for 16 devices,** hubs among them. Further ones are ignored until another one is gone, and the log says so.

## Hubs

A hub is a device with ports of its own. `usb` switches on the power of all its ports, waits as long as the hub asks for, and then watches them. The hub reports changes, and `usb` treats a device there as in [the section above](#a-new-device).

- There can be up to 5 hubs one behind the other, as the specification allows. A device behind more is ignored.
- Only the first 15 ports of a hub count, because the controller cannot name others.
- A hub of USB 3 has two halves, and appears as two devices. `usb` uses only the half for USB 2, which every keyboard works with.
- **If a hub is gone, all devices behind it are gone too,** also if nobody reports them.

## Keyboards

`usb` uses the first part of a device that says it is a keyboard with the simple "boot" protocol: class 3, subclass 1, protocol 1, with an endpoint for interrupts towards the computer. Nearly every keyboard has one, because the firmware needs it too. It chooses this protocol, and asks the keyboard to report only changes. A keyboard may refuse the second request.

A report has 8 bytes: one with a bit for each of the keys Ctrl, Shift, Alt and "Windows" on both sides, one without a meaning, and up to six keys that are held down, by [their numbers](keyboard.md#key). A shorter report is ignored.

`usb` compares each report with the one before:

1. For each key that is not there any more, it calls [`key`](keyboard.md#key) with 0.
2. For each key with a bit that is new, it calls `key` with 1.
3. The same for the six keys, in the order of the report. A number that comes twice counts once.

**If too many keys are held down,** the keyboard sends the number 1 for all six. Then the six keys stay as they were, and only the bits count. The numbers 0, 2 and 3 never stand for a key.

**A key that is held down comes again and again.** A USB keyboard does not do that by itself, so `usb` does: the key that was pressed last comes again after 500 ms, and then every 40 ms, until it is let go or another one is pressed. The eight keys with a bit do not come again.

**If a keyboard is gone,** `usb` lets go of all its keys. After an error in a report, `usb` asks for the next one. After 3 errors in a row, it begins with the device as if it were new.

## While the keyboard server is missing

`usb` connects to `keyboard` when the first key is pressed. If there is no such service, the key is lost, and `usb` tries it again with the next one. After `Gone`, it does the same. It then also tells the new server which keys are held down already, before the new one.

## Settings

The server expects a [start page](start-page.md#settings-for-servers) with these settings:

| Name | Means | Built in |
|---|---|---|
| `reset` | `yes`: only take the controller from the firmware, stop and reset it, and end. `no`: serve | `no` |

It also gets its device, one interrupt, and the areas with the registers, as [the driver of a disk](init.md#the-disk) does.

## How it ends

| Code | Means | Can the controller still write to RAM? |
|---|---|---|
| 0 | `reset=yes` has succeeded | No |
| 1 | The controller has not answered in time, or says that it is broken | Perhaps |
| 2 | `usb` cannot use this controller | No, if it was off before |
| 3 | The program cannot start, such as when it does not get its interrupt | Perhaps, if an earlier driver has crashed |

`usb` never tries to repair a controller while it runs. It ends, and `init` [starts it again](init.md#usb-controllers), which resets everything. If all bits of a register are 1, the controller is gone, and that also counts as broken.

**With `reset=yes`, `usb` does not switch the device on,** and connects no interrupt. The controller is reset for certain only if it says so itself.

## What it writes to the log

A device is named by its port. `3.2` is port 2 of the hub at port 3. The two numbers are those of the maker and the model, as `lsusb` on Linux shows them. `usb` never writes a text that comes from a device.

| When | Text |
|---|---|
| A keyboard works | `usb/1: port 3: a keyboard, 046d:c31c` |
| A hub works | `usb/1: port 3: a hub with 4 ports, 05e3:0608` |
| Another device | `usb/1: port 3: Hyle cannot use this device, 0781:5567, class 8` |
| All attempts have failed | `WARN usb/1: port 3: the device does not work: ` and the reason |
| No room | `WARN usb/1: port 3: there are 16 devices already` |
| A keyboard or hub is gone | `usb/1: port 3: gone` |
| It ends | `ERROR usb/1: ` and the reason |

The class is that of the device, or that of its first interface if the device names none.

**A device can come and go without end.** So `usb` writes at most 20 lines within a minute, apart from the last one of the table. Then it writes once that it leaves out the others.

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
