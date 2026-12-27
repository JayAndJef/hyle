# Devices on USB for other programs

[`usb`](usb.md) moves bytes between the computer and a device, and does not know what they mean. Some devices need much more than that, such as [a stick](stick.md) with files. For them there is a program of their own, and this page specifies how it works together with `usb`: protocol 15, version 2. Two programs offer it, under different names, and only `usb` may connect to them:

| Name | Offered by | Asked |
|---|---|---|
| `usb-disks` | [`stick-disk`](stick-disk.md), for `/home` | First, but only if `usb` has the setting [`disks=yes`](usb.md#settings) |
| `usb-devices` | [`stick`](stick.md), for `/usb` | Second, or alone |

**A device belongs to one server at a time.** `usb` offers it to the first one. If that does not want it, passes it on, or ends, `usb` offers it to the second one. It never goes back. The rest of this page says "the server" for each of them.

**The program for the devices is the server, and `usb` is its client.** The server gives out **orders**, such as "send these 31 bytes". `usb` fetches them, carries them out, and says how each one has ended. So a driver that hangs holds up nobody, for [the same reason as with keyboards](../decisions/index.md#105-the-driver-for-usb-is-a-client-of-the-keyboard-server).

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** devices that send bytes unasked, several orders at the same time, and servers for other devices than sticks.

## From a device to its orders

1. `usb` finds a device that fits: a part of it has the class 8, the subclass 6 and the protocol `0x50`, with one bulk endpoint in each direction. Nearly every stick is like this.
2. It chooses the configuration, gets both endpoints ready, connects to the server if it has not yet, and calls [`arrived`](#arrived).
3. If the server wants the device, it gives out orders. Each new order comes with a signal, and `usb` calls [`next`](#next).
4. When an order has ended, `usb` calls [`done`](#done).
5. When the device is pulled out, `usb` calls [`gone`](#gone).

**One order at a time for each driver and server.** The next one of the same server comes only after `done`, also for another device. If both servers have an order, `usb` carries them out at the same time, each with a buffer and a time limit of its own. So a slow stick can hold up a second one at the same server, but neither the other server nor a keyboard. Up to 8 drivers can be clients at once, and each can have several devices.

**If `usb-disks` is not there or ends,** `usb` does not ask for it again, and offers its devices to `usb-devices` from then on, also those that `usb-disks` had. Each of those is reset first, as in the next paragraph, because the old server can have ended in the middle of a command. `init` starts `stick-disk` before `usb`, so it cannot be late.

**If there is no `usb-devices`, or it ends,** `usb` keeps the devices ready. It asks to be told when the server ends, and tries to connect again every second as long as it has such a device. A new server knows nothing. So before `usb` calls `arrived` for a device again, it gives up the order in progress, resets the port of the device, and gets it ready like a new one, under a new number. Otherwise a device that still waits for the data of a write would take the next command for this data, and store it.

**If `usb-devices` ends twice while it has the same device,** also while it answers `arrived`, `usb` ignores this device until somebody pulls it out, and the log says so. What is on it is probably what makes the server crash, and other devices should still work.

**If the driver ends,** all its devices are gone for the server.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0xf_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 1 | `0xf_0001` | `buffer` | The same. The buffer has 16 Pages |
| 16 | `0xf_0010` | [`listen`](#listen) | Asks for a signal when there is an order |
| 17 | `0xf_0011` | [`arrived`](#arrived) | Offers a device |
| 18 | `0xf_0012` | [`gone`](#gone) | Says that a device is not there any more |
| 19 | `0xf_0013` | [`next`](#next) | Fetches an order |
| 20 | `0xf_0014` | [`done`](#done) | Says how an order has ended |
| 21 | `0xf_0015` | [`looked`](#looked) | Says that everything that was there at the start has been offered |

No operation waits. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 | Capability |
|---|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 | A Notification with the Write right |
| Answer | 0 | 0 | 0 | 0 | |

It follows [the rules for signals](protocol.md#hearing-of-something-later).

Errors, in order: no capability has arrived, or it cannot be signalled: `InvalidArgument` with 5. 8 other programs are clients: `LimitReached`.

## arrived

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The number of the device | The maker, and the model in bits 16 to 31 | 0 | 0 |
| Answer | 1 if the server wants it, otherwise 0 | 0 | 0 | 0 |

The driver chooses the number, from 1 on, and never uses one twice, also not at the other server. If the answer of `usb-disks` is 0, it offers the device to `usb-devices` at once, under a new number. If the answer of `usb-devices` is 0, it lets the controller forget the device, and ignores it until somebody pulls it out. An error counts as 0, except when the server has ended.

Errors, in order: the number is 0 or 2^48 or more: `InvalidArgument` with 1. Word 2 is 2^32 or more: 2. The caller has not called `listen` or has no buffer: `NotAllowed`. The server has a device of this caller with this number: `AlreadyExists`.

## gone

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The number of the device | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

`usb` does not call it for a device that the server did not want, has ordered to forget, or has passed on. An order for this device has ended with that too, and needs no `done`. Error: the server has no such device of this caller: `NotFound`.

## next

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The number of the order, or 0 if there is none | The number of the device | The kind in bits 0 to 7, and from bit 8 on how many bytes | How many thousandths of a second it may take |

| Kind | Name | What `usb` does |
|---|---|---|
| 1 | Send | Sends the bytes at the start of the buffer to the device. 1 to 65,536 |
| 2 | Receive | Receives up to so many bytes, 1 to 65,536, and puts them at the start of the buffer. A packet that is not full ends the order |
| 3 | Reset | Sends the request "Bulk-Only Mass Storage Reset" to the device, and then [clears](#clearing-an-endpoint) both endpoints, first the one for receiving. 0 bytes |
| 4 | Clear sending | [Clears](#clearing-an-endpoint) the endpoint for sending. 0 bytes |
| 5 | Clear receiving | The same for the one for receiving. 0 bytes |
| 6 | Forget | Lets the controller forget the device, and ignores it until somebody pulls it out. 0 bytes. The order is over as soon as it is fetched, and needs no `done` |
| 7 | Pass on | Only from `usb-disks`. `usb` resets the port of the device, gets it ready like a new one, and offers it to `usb-devices`, under a new number. 0 bytes. The order is over as soon as it is fetched, and needs no `done`. From `usb-devices`, it means the same as 6 |

The numbers of the orders grow. Until `done`, `next` returns the same order again, apart from "forget" and "pass on". The server leaves the buffer alone in that time.

Error: the caller has no buffer: `NotAllowed`.

## done

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The number of the order | The result | How many bytes have moved | 0 |
| Answer | 0 | 0 | 0 | 0 |

| Result | Means |
|---|---|
| 0 | It has worked. When receiving, there can be fewer bytes than ordered |
| 1 | The device has refused it: the endpoint stands still |
| 2 | There were errors on the line, even after the controller has tried it again, or the device has sent more than ordered |
| 3 | It has taken too long, and `usb` has given it up |

**In the orders 3 to 5, each request to the device may take 1 second,** as every other one, and all together the time of the order.

**After the results 1, 2 and 3 of an order to send or receive, the endpoint stands still.** The server clears it with the orders 3, 4 or 5 before it uses it again.

**After `done`, the controller uses no RAM for this order any more.** So `usb` calls it only after the controller has said that the transfer is over, or that the endpoint has stopped.

Errors, in order: the result is above 3: `InvalidArgument` with 2. More bytes than ordered: 3. The order is not the current one: `NotFound`.

### Clearing an endpoint

Both sides count packets with one bit, so that a repeated one is noticed. After this, both must begin at 0 again. Otherwise the device takes the next packet for a repetition, and drops it without a word.

1. `usb` makes sure that the endpoint is stopped in the controller.
2. It sends the request `ClearFeature(ENDPOINT_HALT)` to the device, which sets the bit there to 0.
3. If the endpoint has halted with an error, it uses the command "Reset Endpoint". That command fails for an endpoint that has only been stopped, such as after a time limit. Then it uses "Configure Endpoint", which drops the endpoint and adds it again (section 4.6.8 of xHCI 1.2).
4. It tells the controller where to go on.

## looked

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

Only for `usb-disks`. A driver calls it once, as soon as all of this is so:

- 1 second has passed since the power of the last port was switched on, also of each hub that it has found. Before that, a port can still say that nothing is connected. **The second begins anew whenever the driver switches off the USB 3 half of a hub,** or when a port of USB 3 has failed after [its three quick resets](usb.md#ports-of-usb-3): only then do the devices there move to the USB 2 half, and they need time for it. **It also begins anew when a device disappears that is still open** by the points below: it can come back at once, also at the other half.
- It has looked at every port of its controller, and of every hub behind it, at the end of this second or later.
- Each device that it has found there has been offered, or is known to be neither a hub nor a device with storage. A device has storage if any part of it has the class 8, also if `usb` cannot use this part, or uses another one. For a port of USB 3 whose connection fails, that means after the 3 quick resets.

**A device that has failed [all 3 attempts](usb.md#a-new-device) keeps the driver from calling it,** unless the driver has read before that it is neither a hub nor a device with storage. The same goes for storage that `usb` cannot use, for a hub of USB 3 whose other half does not come, and for a hub with more than [15 ports](usb.md#hubs). It could be the right stick, or a hub with this stick behind it, and a copy could be at another port. The log says which port it is, and why. As soon as somebody pulls the device out, it does not count any more.

**For that, the driver reads the whole description of a device, with all its configurations,** because laptops have cameras with a long one, and phones often have several. After the first configuration, it asks for each further one, before it chooses any. Only if one is longer than 16,384 bytes, if there are more than 8, or if a further one cannot be read, the rest can be storage, and the device keeps the driver from calling it. An error at a further configuration does not count as a failed attempt: a keyboard still works.

If this takes too long, `stick-disk` [uses no stick](stick-disk.md#which-stick), which is safe.

A device that arrives before this call counts as there at the start, also if somebody has plugged it in a moment before. **A driver that cannot use its controller** never calls it, because nobody knows what is connected there. It connects to `usb-disks` and ends, so that `stick-disk` decides at once. A copy of the right stick could be at that controller.

Errors, in order: the caller has not called `listen`: `NotAllowed`. It has called `looked` before, or the server is `stick`: `AlreadyExists`.

## What the server may rely on

**Nothing that comes from a device or a driver.** The numbers of bytes can lie, and what was received can be anything. If a driver has not called `done` 5 seconds after the time of an order is over, the server gives up this device, and ignores its driver until that calls `arrived` for another one.

## Example

A stick is at a driver with the number 21. The server `stick` wants to know what it is.

| Step | Who | Request | Answer |
|---|---|---|---|
| 1 | `usb/1` | `arrived(1, 0x5567_0781)` | 1 |
| 2 | `stick` | Signals | |
| 3 | `usb/1` | `next()` | Order 1 for device 1: send 31 bytes, in at most 10,000 ms. In the buffer: the command "inquiry" |
| 4 | `usb/1` | `done(1, 0, 31)` | Success |
| 5 | `stick` | Signals | |
| 6 | `usb/1` | `next()` | Order 2 for device 1: receive 36 bytes |
| 7 | `usb/1` | `done(2, 0, 36)`, with the bytes in the buffer | Success |
| 8 | | Somebody pulls the stick out: `gone(1)` | Success |
