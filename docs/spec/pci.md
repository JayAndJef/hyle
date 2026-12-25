# PCI Express

The server `pci` finds the devices of the computer and decides which program may use each one. It is an ordinary program, offers the service `pci`, and speaks protocol 12, version 1.

Every PCI device has **settings**: 4,096 bytes that say what it is and where its registers are, and that switch it on and off. The firmware puts the settings of all devices into one area of memory. The server alone can reach this area, because whoever changes the settings of a device can move its registers over those of another one.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** devices that come or go while the computer runs, computers with several groups of buses, and choosing addresses for registers. The firmware must have done that. The old way through the ports 0xcf8 and 0xcfc is not used, so without the area there are no devices.

## Who may use it

`init` starts the server, permits it to use [the area with the settings](process-server.md#pci_area), and decides which program gets which device. A driver may only read the settings of its own device, and switch it on. For everybody else, every operation apart from `describe` is `NotAllowed`.

**A device that is switched on can write to all RAM.** Nothing stops it yet, so its driver must be trusted like the kernel. When a driver ends, the server switches its device off.

## Places

Every device has a **place**, a number from 0 to 65,535: bus × 256 + device × 8 + function. In lists it is written as `03:00.0`, which is bus 3, device 0, function 0.

The server looks for devices once, at its start. It begins at the first bus, and follows every bridge to the buses behind it. Bridges are devices themselves and appear in the list.

## Operations

| Number | Label | Operation | Who | Does |
|---|---|---|---|---|
| 0 | `0xc_0000` | `describe` | All | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0xc_0010` | [`next_device`](#next_device) | `init` | Goes through all devices |
| 17 | `0xc_0011` | [`area`](#area) | `init` | Says where registers of a device are |
| 18 | `0xc_0012` | [`hand_over`](#hand_over) | `init` | Gives a device to a driver |
| 19 | `0xc_0013` | [`take_back`](#take_back) | `init` | Switches a device off |
| 20 | `0xc_0014` | [`read_setting`](#read_setting) | The driver | Reads the settings of its device |
| 21 | `0xc_0015` | [`switch_on`](#switch_on) | The driver | Lets its device work |

There is no `buffer`, and no operation waits. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. After that, `NotAllowed` for the wrong caller counts first. The sections below list the other errors, in order. The protocol has one error of its own:

| Number | Name | Means |
|---|---|---|
| 100 | `NoMessages` | The device cannot send interrupts as messages in the way that is needed here (MSI-X) |

## next_device

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The first place to look at | 0 | 0 | 0 |
| Answer | 1, or 0 if there is no device from there on | Its place | Its maker + its model × 2^16 | Its class |

The class has 24 bits, as the device reports it: the kind in the highest byte, then a finer kind, then its interface. `0x01_0000` is a simple disk. For the next device, `init` asks again with the place + 1.

Error: the place is above 65,535: `InvalidArgument` with 1.

## area

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The place | The number of the area, 0 to 5 | 0 | 0 |
| Answer | Its physical address | Its size in bytes, or 0 | 0 | 0 |

A device can have up to six areas with registers. The size is 0 if there is no area with this number, if it consists of ports instead of memory, or if it is the second half of the one before. The address is that from the settings, and the server does not check it.

**To find the size, the server must switch the device off for a moment.** So `init` asks only for a device that nobody uses.

Errors, in order: the place is above 65,535: `InvalidArgument` with 1. The number is above 5: 2. There is no device: `NotFound`. It is handed over: `AlreadyExists`. It is a bridge: `NotAllowed`.

## hand_over

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The place | The program | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The program can be new and need not have connected yet.

Errors, in order: the place is above 65,535: `InvalidArgument` with 1. The program is 0, 1 or above 2^48 − 1: 2. There is no device: `NotFound`. It is a bridge: `NotAllowed`. The device is handed over already, or the program has another one: `AlreadyExists`. 32 devices are handed over: `LimitReached`.

## take_back

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The place | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The server forbids the device to use memory and to send messages, and waits until it has finished what it had begun, for 100 ms at most. **After the answer, the device writes to no RAM any more,** and the driver has lost it. Then `init` can tell [the root program](process-server.md#device_is_off) that the RAM of the driver is free. If nobody has the device, it is switched off all the same.

Errors, in order: the place is above 65,535: `InvalidArgument` with 1. There is no device: `NotFound`. It is a bridge: `NotAllowed`. The device has not finished after 100 ms: `Gone`. Then its RAM must never be used again.

## read_setting

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | Which byte is the first | How many: 1, 2 or 4 | 0 | 0 |
| Answer | The value, with the first byte lowest | 0 | 0 | 0 |

The caller's own device is meant. Settings that do not exist read as 0 or as all ones, depending on the device.

Errors, in order: the number of bytes is not 1, 2 or 4: `InvalidArgument` with 2. The first byte is no multiple of it, or is 4,096 or more: 1.

## switch_on

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The caller's own device may read and write memory from now on, answers at its registers, and sends its interrupts as messages. The old line for interrupts is switched off. The driver chooses the messages itself, in a table among the registers of its device. Doing it twice changes nothing.

Error: the device has no table for messages: `NoMessages`. Then it stays switched off.

## Example

`init`, program 1, starts the driver for a disk.

| Step | Program | Server | Request | Answer |
|---|---|---|---|---|
| 1 | 1 | `pci` | `next_device(0)` | 1, `00:00.0`, a bridge to the processor |
| 2 | 1 | `pci` | `next_device(1)` | 1, `00:03.0`, `0x1042_1af4`, `0x01_0000`: a virtio disk |
| 3 | 1 | `pci` | `area(00:03.0, 4)` | `0xc000_0000`, 16,384 |
| 4 | 1 | Root program | `create(…)`, `give_memory(7, 0xc000_0000, 4)`, `allow_device_pages(7)` | Program 7 |
| 5 | 1 | `pci` | `hand_over(00:03.0, 7)` | Success |
| 6 | 7 | `pci` | `read_setting(0, 2)` | `0x1af4` |
| 7 | 7 | `pci` | `switch_on()` | Success |
| 8 | 7 | | Crashes | `pci` hears of it, and switches the device off |
| 9 | 1 | `pci` | `take_back(00:03.0)` | Success |
| 10 | 1 | Root program | `device_is_off(7)` | 17: so many Pages are free again |
