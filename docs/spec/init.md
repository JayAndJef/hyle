# The first program

`init` starts everything else, and starts again what has ended. It is the file `init` in [the archive](archive.md), and [the root program](process-server.md) starts it. It serves nobody. All that it starts comes from the archive too, so it marks no program as [untrusted](untrusted-programs.md).

This page says which programs there are, and what they may do.

**Not done:** starting servers only when somebody needs them.

## What it starts

In this order, each with the [ports, interrupts and memory](process-server.md#give_ports) of its device. The numbers are those that are built in. [The settings of the system](settings.md#settings-of-the-system) can change them.

| Program | Priority | Time | May connect to | Devices |
|---|---|---|---|---|
| [`log`](log-server.md) | 58 | 30 | | Ports 0x3f8 to 0x3ff |
| [`clock`](clock.md) | 56 | 30 | `log` | Ports 0x70 to 0x71, interrupt 176, which is [the timer](devices.md#the-timer) |
| [`pci`](pci.md) | 57 | 10 | `log` | [The area with the settings](process-server.md#pci_area) of all devices |
| [`disk`](disk.md) or [`nvme`](disk.md#nvme) | 54 | 60 | `log`, `clock`, `pci` | The registers of [one disk](#the-disk), interrupt 128, [the disk itself](process-server.md#give_device) |
| [`stick-disk`](stick-disk.md), instead of `disk`, only [for `/home` on a stick](#a-stick-for-home) | 55 | 60 | `log`, `clock` | |
| [`stick`](stick.md), if there is a USB controller | 55 | 12 | `log`, `clock` | |
| [`usb`](usb.md), for [each controller](#usb-controllers) | 54 | 20 together | `log`, `clock`, `pci`, `keyboard`, `usb-devices`, and `usb-disks` if it gets `disks=yes` | The registers of one USB controller, one interrupt from 129 on, the controller itself |
| [`files`](files.md) | 52 | 70 | `log`, `clock`, `disk`, `stick` | |
| [`pipes`](pipes.md) | 51 | 20 | `log` | |
| [`power`](power.md) | 53 | 10 | `log` | Port 0xcf9, and those for [switching off](power.md#who-may-use-it) |
| [`keyboard`](keyboard.md) | 56 | 30 | `log` | Ports 0x60 to 0x64, interrupt 1 |
| [`screen`](screen.md) | 54 | 60 | `log`, `keyboard` | The memory of the screen |
| [`terminal`](terminal.md), four times | 50 | 25 each | `log`, `screen` | |
| [`shell`](shell.md), four times | 40 | 109 each | `log`, `files`, `clock`, `pipes`, `power`, `random`, `network`, `network-listen`, its terminal | |
| [`random`](random.md), if there is a [network card](#network-cards) or the archive has `usr/` | 57 | 2 | `log` | |
| [`net`](network.md), if there is a network card | 53 | 20 | `log`, `clock`, `random` | |
| [`virtio-net`](network-cards.md#virtio-net), if there is a network card | 52 | 10 | `log`, `clock`, `pci`, `network-cards` | The registers of the card, interrupt 137, the card itself |

- **Time** is the program's [share of the processor's time](process-server.md#processor-time), in thousandths. Tools use that of their shell. Together this is 920, which is all that `init` can give away. **A server for a device that Hyle does not use is not started, and the four shells share its part:** each one has 8 more without a USB controller, or if `usb.interrupts` is `none`, and 8 more without a network card, or if [`network`](settings.md#settings-of-the-system) is `no`. Without both, that is 125. If `random` runs without a network card, they have only 7 more instead of 8.
- **`pipes` starts only after `/home/settings.conf` has been read,** with everything below it. So [the settings of the user](settings.md#settings-of-the-user) count for `keyboard`, `screen` and the shells. `init` also passes the time zone to `clock`, with [`set_zone`](clock.md#zone), and does so again after a crash of `clock`.
- **`init` waits until a server offers its service,** before it starts a program that needs it from the start. That does not go for [the network](#network-cards). It waits for each server only once, for 30 seconds at most. After that, it writes to the log that the server does not answer, and goes on. So a slow server does not make another one fail.
- **As soon as `log` offers its service,** and before it starts anything else, `init` writes [the lines of the kernel](process-server.md#kernel_text) there. Each one begins with `kernel: ` instead of `hyle: `, or in front of any other beginning. A line with more than 100 characters goes on in a new one, with `kernel: ` too. After a crash of `log`, `init` does the same for the new one.
- **If nothing limits a device,** `init` writes to the log that its driver must be trusted like the kernel.
- **Before a terminal runs,** `init` calls [`give`](screen.md#give) for it.
- **Before a shell runs,** `init` calls [`control`](terminal.md#control) at its terminal, and [`admit_to`](files.md#admit_to) for the whole tree with the current folder `/home`. It also gives it [`inspect`](process-server.md#looking-at-other-programs) and [`copies`](copies.md#the-permission).
- `/bin` holds every file of the archive whose name starts with `bin/`, and `/usr` every one with `usr/`. If the archive has none of the second kind, `init` makes no `/usr`. If there is not enough RAM for all files of `/usr`, `init` makes none of them, and says so in the log. It gives [`files`](files.md#settings) for `tmp` at most 4,096 Pages, and at most an eighth of what is left after `/bin` and `/usr`, but at least 1. If there is no folder `/home`, `init` makes one. If that fails, because the disk is full or can only be read, the shells begin in `/`.
- A program gets the name in the table for lists. The terminals and shells have their number behind it, such as `shell/1`.
- **Without a screen,** `init` writes that to the log. It then starts neither `keyboard`, `stick`, `usb` nor `screen`, terminals or shells, and nothing for the network.

### The disk

`init` asks [`pci`](pci.md#next_device) for all devices. Two kinds of them can hold `/home`:

| Kind | Known by | Driver |
|---|---|---|
| Virtio disk | The maker `0x1af4` and the model `0x1042` or `0x1001` | `disk` |
| NVMe disk | The class `0x01_0802` | `nvme` |

The first of these rules that fits decides:

| If | `init` tries |
|---|---|
| `disk.partition` in [`system.conf`](settings.md#settings-of-the-system) names a partition | All NVMe disks, with `partition=` and this number. No virtio disk |
| There is a virtio disk | The first one |
| The bootloader [knows the disk](process-server.md#boot_disk) from which Hyle has started | All NVMe disks, with `boot-disk=` and its number |
| None of these | Nothing |

If this leads to no disk, `init` can still look for [a stick](#a-stick-for-home).

If `system.conf` cannot be read [as a whole](settings.md#the-format), nobody knows whether it names a partition. Then only the rule for the virtio disk counts.

**If there are several NVMe disks, `init` looks at all of them first,** one after another in the order of their places. It starts `nvme` with [`look=yes`](disk.md#settings) for each. If the code is 0 for exactly one and 2 for all others, `init` starts the driver for this disk. Otherwise it uses none, and writes the reason to the log: if two fit, one can be a copy of the other, and nobody knows what is on a disk that has not answered. With only one disk, it starts the driver at once.

If `pci` ends during the search, or while the driver for the chosen disk gets ready, `init` stops the driver and resets its disk as soon as the new `pci` runs. Then the whole search begins again, at most 5 times. After that, `files` uses RAM. Otherwise a `pci` that ends again and again could keep the shells from starting.

**A disk that is not Hyle's must not hold up the start.** So until a driver has offered the service `disk` for the first time, nothing is tried twice:

| The driver | `init` |
|---|---|
| Ends with 0 after `look=yes`, or with 2 | Calls `take_back` and `device_is_off`, and goes on with the next disk |
| Ends with another code, crashes, or has not ended or offered its service after 30 seconds | Stops it, calls `take_back`, and starts it once with `reset=yes`, also for 30 seconds at most. It calls `device_is_off` only as [after a crash](#when-a-program-ends), and goes on with the next disk |
| Cannot get the device, because `give_device` or `hand_over` fails | Stops it, calls `device_is_off` if only `hand_over` has failed, and goes on with the next disk |

These ends do not count as crashes. "The next disk" means the next one to look at: if the driver for the chosen disk ends like this, `files` uses RAM. The table is for `nvme`. A virtio disk is there only for Hyle, so for `disk` everything is as after a crash.

**Once `files` has used a disk, `init` never changes to another one.** `files` remembers what is on the disk, and would write that to the wrong one. If `nvme` ends with the code 2 after its first offer, the disk has changed. Then `init` leaves the driver stopped, and starts `files` with `disk=no` if it has not used the disk yet. Every other end of a driver after its first offer counts as a crash, whatever its code is. An offer counts from the moment at which `init` has seen it. If 5 attempts in a row to start `nvme` again bring no new offer, it is left stopped too, because each attempt can take so long that there are never 5 crashes within a minute.

`init` permits the driver to use all [areas](pci.md#area) of the device. The rest is as in [the example there](pci.md#example). `disk` and `nvme` never run at the same time, so the settings that begin with `disk.` count for both, and so does everything on this page about `disk`. For [`stick-disk`](stick-disk.md), only `disk.time`, `disk.memory` and `disk.partition` count, because it has no interrupt and no device. Its priority is `stick.priority`, so that [the rule for priorities](settings.md#settings-of-the-system) covers both servers of `usb`.

| What is missing | What `init` does |
|---|---|
| The area with the settings | It starts neither `pci` nor a driver, tells `files` to use RAM, and writes that to the log |
| A disk that Hyle may use | It tells `files` to use RAM, and writes that to the log |
| An answer from the disk | `files` finds out itself, [after 5 seconds at most](disk.md#operations), or [20 with a stick](stick-disk.md#reading-and-writing), and uses RAM. `nvme` offers its service only when its disk has answered |

**`files` starts only when the service `disk` is there,** so that it cannot miss it. `init` tries `connect` every 10 ms for this, for 5 seconds at most, and for `nvme` for 30 seconds. If `disk` still runs then, `init` writes to the log that it does not answer, and starts `files` all the same: `files` finds out itself. If `disk` ends before that, `init` starts it again first. If it ends while `files` is still [looking for its file system](files.md#where-files-are-kept), `init` starts `files` again too.

### A stick for /home

`init` looks for `/home` on a stick if all of this is so:

- `system.conf` could be read, and `disk.partition` in it names a partition or is not set. In the second case, the bootloader must know the disk from which Hyle has started. After [a mistake there](settings.md#settings-of-the-system), Hyle uses no stick either.
- There is no virtio disk, or `system.conf` names a partition.
- There is no NVMe disk, or every one of them has ended with the code 2 after a look or a start. One that has not answered could be the right one.
- There is a [USB controller](#usb-controllers), Hyle uses all of them, and the archive has the files `usb` and `stick-disk`. If `usb.interrupts` has too few numbers, a copy of the right stick could be at a controller at which nobody looks. The log then says `init: no stick is used for /home, because Hyle does not look at all USB controllers`.
- There is a screen. Without one, `init` does not start `usb`.

Then it does the following:

1. It writes to the log `init: looking for /home on a USB stick`.
2. It starts `stick-disk` with `partition=` or `boot-disk=`, as it would start `nvme`, and with `drivers=` and the number of drivers for USB. It waits until that offers `usb-disks`, for 5 seconds at most. If it does not, or cannot be started, that counts as "not found", as in step 5, and the drivers for USB get `disks=no`.
3. It starts the drivers for USB with [`disks=yes`](usb.md#settings).
4. It waits until `stick-disk` offers `disk` or ends, for 35 seconds at most, counted from the [`begin`](process-server.md#begin) of the last of these drivers. That is more than `stick-disk` needs in the worst case. Usually, it takes one or two seconds.
5. If `disk` has come, `init` starts `files`, as with every other disk. Otherwise it stops `stick-disk`, writes that to the log, and tells `files` to use RAM.

**After step 5, `init` never looks again.** A stick that is plugged in later is only `/usb`. The drivers for USB go on in both cases.

| Ends before step 5 | What `init` does |
|---|---|
| `stick-disk`, whatever its code is | "Not found". `files` uses RAM. Drivers for USB that run go on |
| `pci` | The same, but the drivers have ended with it. They start again as usual, with `disks=no` |
| A driver for USB, or it cannot be started | `stick-disk` ends by itself if it knew that driver. Otherwise its 20 seconds pass. **Only after step 5** does `init` reset the controller and start the driver again, with `disks=no`. A reset that hangs would hold up the search |
| `clock` or `log` | It starts them again as usual, and goes on waiting. The 35 seconds do not begin again |

**If `stick-disk` ends later, `init` leaves it stopped:** nobody knows whether somebody has changed the stick in between. `files` then goes on with `/bin` alone, as if `disk` were [left stopped](#when-a-program-ends). If it was still [looking for its file system](files.md#where-files-are-kept), `init` starts it again with `disk=no`. If `pci` ends later, all drivers for USB end with it, so the stick is [gone](stick-disk.md#when-the-stick-is-gone).

In all other cases, `usb` gets `disks=no`, or no such word, which means the same, and nobody waits for USB.

### USB controllers

`init` asks [`pci`](pci.md#next_device) for every device of the class `0x0c_0330`, which is a USB controller with xHCI. It uses the first ones in the order of their places, as many as `usb.interrupts` has numbers. That is 8 if nothing is set, and never more. The log says if there are others.

**Controllers of an older kind stay unused:** those with the classes `0x0c_0300`, `0x0c_0310` and `0x0c_0320` (UHCI, OHCI and EHCI). Many computers have one next to an xHCI, so this does not end the search for `/home` on a stick. But if Hyle has started from a stick there, it does not see this stick, and would use a copy at an xHCI. So before a search, the log says `init: Hyle cannot see sticks at the older USB controllers of this computer: ` and their number.

- **Each controller gets a driver of its own,** from the file `usb` of the archive. The first is called `usb/1`. `init` gives it the registers and the device as [the driver of a disk](#the-disk) gets them, and the interrupt with the same position in `usb.interrupts`. It tells the driver both numbers with [`number` and `interrupt`](usb.md#settings).
- **They share time and memory.** Each driver gets the same part of `usb.time` and of `usb.memory`, rounded down, and at most 400 Pages.
- **Nobody waits for them, and nobody waits for `stick`,** apart from [the search for `/home`](#a-stick-for-home). `init` starts them after the driver of the disk, and before `files`. A keyboard that is plugged in at the start works as soon as `keyboard` runs too.
- **If one cannot be started,** the log says why, and everything else goes on. That includes a part of `usb.memory` that is too small: these drivers have no other minimum. If the archive has no file `usb`, `init` leaves all controllers to the firmware, writes that to the log once, and uses no controller: there is no `stick` either, and the shells get its time.

### Network cards

`init` asks `pci` for a device of the maker `0x1af4` with the model `0x1041` or `0x1000`, which is a network card of a virtual computer. It uses the first one, and the log says if there are others. If `system.conf` has `network = no`, or the archive lacks one of the files `random`, `net` and `virtio-net`, it uses none. **`random` also runs without a card,** and with `network = no`, if the archive has `usr/`, because Unix programs need it.

**If `init` starts no network, the log says why,** in one line at the start. If `pci` or the screen is missing, only the log lines about those say it:

| Why | The line of `init` |
|---|---|
| There is a network card, but none that Hyle knows. That is so on every real computer today | `there is no network, because Hyle has no driver for the network card 8086:15f3 at 00:1f.6`. The numbers are the maker, the model and the place of the first one |
| There is no network card | `there is no network card` |
| `network = no` | `there is no network, because system.conf says so` |
| A file is missing | `ERROR there is no network, because the archive has no file net` |

A network card is a device of the class 2.

**Nobody waits for the network.** As soon as the shells have started, `init` starts `random`, `net` and `virtio-net`, and waits for none of them: they find each other by themselves. A Unix program that needs random numbers before that waits for the service. It gives `virtio-net` the registers and the device as [the driver of a disk](#the-disk) gets them. What fails here is only written to the log. `init` also never asks `net` anything.

**If `random` ends with [the code 2](random.md#where-the-numbers-come-from),** the processor has no good source of random numbers. Then `init` stops `net`, stops `virtio-net` and resets its card, and leaves all three stopped until the computer restarts. The log says why. Their shares of the time stay unused.

## When a program ends

Whatever depends on it is stopped first, together with all that it has started. Then `init` starts all of them again, in the order above. So no program has to cope with a server that has forgotten it.

| Ends | Stopped with it |
|---|---|
| `log`, `clock`, `power` | Nobody. Clients connect again at their next request |
| `random` | Nobody, unless [its code is 2](#network-cards). `net` connects again at its next request |
| `net` | Nobody. The shells go on, and `virtio-net` connects again |
| `virtio-net` | Nobody. For `net`, the card is gone until the new driver offers it |
| `pci` | `disk`, `virtio-net` and all `usb`, because nobody can switch their devices off otherwise |
| `usb/1` to `usb/8` | Nobody. The keys of its keyboards count as let go, and its sticks as pulled out, also [the one with `/home`](stick-disk.md#when-the-stick-is-gone) |
| `stick` | Nobody. `usb` and `files` connect again |
| `stick-disk` | Nobody. It is [left stopped](#a-stick-for-home) |
| `disk` | Nobody. `files` [connects again](files.md#where-files-are-kept) at its next request |
| `files` | All shells. The files on the disk stay, and those in RAM are gone. `/bin` is filled again |
| `pipes` | All shells. If it is left stopped, see below, they start again without it |
| `keyboard` | `screen`, all terminals, all shells |
| `screen` | All terminals and shells |
| A terminal | Its shell |
| A shell | Nobody. Its terminal gets the new one with `control` |

`init` writes to the log what has ended and why.

**After the end of `disk`,** the device must first forget what the old driver has told it. Without an [IOMMU](device-spaces.md), the RAM of the driver can also be used again only then:

1. `init` calls [`take_back`](pci.md#take_back) at `pci`. If `pci` has ended too, it does so as soon as the new one runs.
2. It starts `disk` with [`reset=yes`](disk.md#after-a-crash), and waits for its end, for 30 seconds at most.
3. If the code is 0, it calls [`device_is_off`](process-server.md#device_is_off) at the root program, for this one and for all earlier drivers of the same disk for which it has not done so. It also does that if an IOMMU limits the disk, whatever the code is, because their RAM is free already. Otherwise their RAM stays unused until a later reset works, or until `nvme` ends with 0 or 2 after a look at this disk, because it has reset the disk then too.
4. In both cases, it calls `take_back` again and starts the real `disk`.

**After the end of a driver for USB or a network card,** `init` goes through the same four steps for its controller or card, with these differences:

- The reset has 10 seconds instead of 30.
- **If the reset fails, `init` leaves this driver stopped** until the computer restarts, and writes that to the log. Otherwise a broken controller could use up all [the places for drivers](process-server.md#give_device), which the disk needs too. That stays so if `pci` ends at the same moment.
- If the driver has ended with [the code 2](usb.md#how-it-ends), `init` calls `take_back`, leaves it stopped, and writes that to the log: another attempt would end in the same way. It also calls `device_is_off`, if no earlier driver of this controller has crashed since the last reset that worked. Otherwise it does the reset first.
- Every other end counts as a crash.
- **If `disk` or `pci` ends while a controller is being reset,** `init` stops this reset, starts `pci` and `disk` first, and then resets the controller again, with the full 10 seconds. That is no reset that has failed. Otherwise a slow controller would hold up `/home`.
- **A driver that never began has not used the controller,** such as when `init` could not give it everything, or `pci` ended in between. A reset is not needed then, but `init` may do it: it does no harm, and there is only one way to start a driver again.

**`init` never asks `files` for anything while `disk` is missing.** Otherwise the two could wait for each other. So it starts `disk` again before everything else, also before `usb`.

**If a program crashes 5 times within one minute,** `init` leaves it and all that depends on it stopped, and writes that to the log. Only crashes count, and not a shell that ends with `exit`. Of `random`, `net` and `virtio-net`, only the one that crashes is left stopped, and the shells go on. For these three, every end counts as a crash, apart from the code 2 of `random` and `virtio-net`. After the last crash of `virtio-net`, there is no further reset: [`pci`](pci.md) has switched the card off, and the RAM of the driver stays unused. There are three more exceptions, so that a shell stays as long as possible. If `files` crashes too often with a disk, `init` starts it once more without one. If `disk` is left stopped, `files` goes on with `/bin` alone. If `pipes` is left stopped, the shells go on, and only lines with `|` fail.

**A damaged file system can make `files` crash.** `files` looks through the disk before it offers its service, so `init` waits for it, for 30 seconds at most. After that, it stops `files`, and counts this as a crash. If `files` crashes twice before `init` has filled `/bin` and read the settings of the user, `init` starts it with [`disk=no`](files.md#settings), and writes that to the log. So there is a shell also with a damaged disk, which nobody changes then. It does the same if `files` must be started again while `disk` is left stopped.

**This also works if `files` computes without end.** When its share of the time is used up, `init` runs before it.

## Example

| Step | What happens |
|---|---|
| 1 | `terminal/2` crashes. `init` hears of it, because it [watches](process-server.md#watch) all that it has started |
| 2 | `init` stops `shell/2`, and with it the tool that was running there |
| 3 | It starts a new `terminal/2`, after `give(2, …)` at `screen`. The screen of this terminal is empty |
| 4 | It starts a new `shell/2`. The other three have noticed nothing |
