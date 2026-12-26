# Design: what a device can reach

This page says how the kernel does what [What a device can reach](../spec/device-spaces.md) specifies.

AMD's names below come from its manual 48882, revision 3.10, and Intel's from D51397, revision 5.20.

## Finding the IOMMUs

The firmware describes the IOMMUs of AMD in an ACPI table called IVRS, and those of Intel in one called DMAR. `kcore::iommu::ivrs` reads the first one, and `kcore::iommu::dmar` [the second one](#the-table-of-intel). Like the other readers of tables, both only look at bytes and never leave them.

An IVRS consists of blocks. `Description::read` takes this from them:

| What | From | At most |
|---|---|---|
| Each IOMMU: its place, the address of its registers, recommended settings | Blocks 40h, 11h and 10h. The same IOMMU can have all three, and then only the highest kind counts | 8 |
| From which place each interrupt controller sends its interrupts | Entries 48h in these blocks | 8 |
| The areas of RAM that [the firmware needs](../spec/device-spaces.md#what-the-firmware-asks-for), and for which devices | Blocks 20h, 21h and 22h | 16 |

**Aliases:** an entry of kind 42h or 43h says that a device uses the place of another one in its accesses. The IOMMU sees only that other place. So the kernel needs no list of aliases, but it gives the areas of the device to the other place too. Otherwise a keyboard behind such a device would stop at boot.

The kernel uses all IOMMUs or none. `Unusable` lists the reasons against it, for example:

- The table is damaged, or one of the limits above is too small.
- `HiddenController`: an interrupt controller of the MADT has no place in the IVRS. All lines that lead to it would be blocked. Some laptops from 2017 and 2018 have this mistake. The two tables name a controller by the same number, so `Controllers` keeps it.
- `SeveralGroups`: a block names a group of buses other than 0. The MCFG can do that too, which `PciArea::has_other_groups` finds out.
- `ShortAddresses`: the IOMMUs do not accept all addresses below 2^39.

**No program gets the registers of an IOMMU,** whether or not the kernel uses it. With them, a program could let its devices reach everything. The same goes for the areas that the firmware needs. So boot takes both [out of device memory](devices.md#device-memory). `Kept` finds them in an IVRS and in a DMAR, also if the kernel cannot use the IOMMUs. If the table itself is damaged, `Kept` finds nothing, because then no address in it can be trusted.

**What the kernel cannot check:** whether the table is complete. If a device is missing, the IOMMU still blocks it. If a whole IOMMU is missing, nothing limits the devices behind it.

**Example:** QEMU describes one IOMMU at `00:02.0` with registers at `0xfed8_0000`, once as a block 10h and once as 11h. An entry in both says that interrupt controller 0 sends from `00:14.0`. The kernel gets one unit from the block 11h, one interrupt controller with the place `0xa0`, and no areas.

### The table of Intel

`dmar::Description::read` takes this from a DMAR:

| What | From | At most |
|---|---|---|
| Each IOMMU: the address and the size of its registers, and which devices are behind it | Blocks of type 0 (DRHD) | 8 |
| From which place each interrupt controller sends its interrupts | Entries of type 3 in these blocks | 8 |
| The areas of RAM that the firmware needs, and for which devices | Blocks of type 1 (RMRR) | 16 |

**A device is named by a path:** a bus, and then a device and a function for each bridge on the way. The bus behind a bridge is not in the table, because the firmware chooses it at each start. So `read` returns `Problem::Bridge` with the place of a bridge that it has to know. The kernel reads the settings of this bridge, adds them to `Bridges`, and calls `read` again. At most 32 bridges fit.

**One IOMMU can take the rest:** all devices that no other block names. Without such a block, a device that nobody names is behind no known IOMMU, and nothing would limit it. Then the kernel looks for all PCI devices at boot. `Search` says which places it has to look at: all 256 buses, and the functions 1 to 7 only if the first one says that there are several. `Description::check_device` fails for the first device without an IOMMU, and the kernel uses none.

**Behind an IOMMU without "Snoop Control", [nobody can connect a device](../spec/device-spaces.md).** Its accesses could go past the processor's caches. The table says which devices are behind it, but only the registers say whether it has this ability. So the kernel reads the registers first, and `Description::unlimited` then returns the places. It names too many rather than too few:

| Case | Refused |
|---|---|
| The IOMMU takes the rest | All places but those that other blocks name |
| A block names a bridge | All buses behind it |
| A block names a device behind a bridge that does not work | All places |
| No block names a place, and none takes the rest | This place, whether or not a device is there now |
| The firmware says that a device goes past the caches in any case (SIDP) | This device |
| More than 32 ranges | Also what is between the last ones |

These are the reasons against using IOMMUs of Intel that AMD does not have:

- **The table contradicts itself:** two IOMMUs take the rest, share registers or name the same device, or an interrupt controller is there twice.
- **A device has no IOMMU,** as above. The line then names its place.
- **The firmware asks for it:** a flag in the DMAR says that it wants no x2APIC, which the kernel always uses, or no IOMMU.
- **An ability is missing:** interrupts for an x2APIC, a list of commands in RAM, waiting for accesses that have begun, 81 domains, or entries for 2 MiB if an area needs them.
- **The firmware uses a line of an I/O APIC itself,** for an SMI. From then on such an entry would be blocked, and [some computers stop without it](../decisions/index.md#92-if-the-firmware-uses-an-interrupt-the-iommus-of-intel-stay-off).

**Example:** QEMU describes one IOMMU with registers at `0xfed9_0000`. Its block names the interrupt controller 0 with the place `ff:00.0`, and each device on the first bus. None takes the rest. So the kernel searches, finds only devices that are named, and uses the IOMMU. `connect_device` for `01:00.0` returns `InvalidDevice`, unless a bridge leads there.

## The areas of the firmware

Until somebody connects a device, it reaches [the areas that the firmware names for it](../spec/device-spaces.md#what-the-firmware-asks-for), each at its physical address. `kcore::iommu::areas` computes everything for that, because QEMU's table names no areas. Only tests on the host run this code before a real computer does.

1. **`AreaSets` finds the sets.** A set is a choice out of the areas, and all devices with the same areas share it. With more than 16 sets, the kernel does not use the IOMMUs, because each needs a domain. From one place to the next, the set changes only where an area begins or has ended. So the kernel looks at 32 places at most, and not at all 65,536.
2. **`AreaTables` finds the page tables of a set.** An entry at any level maps everything that it is for, if the areas allow all of it the same. A table is needed only where an area starts or ends within what one entry could map. That makes at most 97 tables for 16 areas, however large they are.
3. **`FirstEntries` returns the entry of each device.** An interrupt controller keeps its own form for interrupts, also if a device with the same place has areas.

If areas overlap, a device may do what one of them allows.

**For an IOMMU of Intel,** `AreaSets::with_format` gets `intel::AREAS`. Its tables have large entries only for 2 MiB, and not for 1 GiB, which not every IOMMU can read. They have no bit for Snoop Control, because the devices can be behind any IOMMU.

**Example:** the firmware keeps 64 MiB from `0x8000_1000` on for a graphics chip at `00:02.0`. The set needs 5 tables: one each of the levels 4, 3 and 2, and one of level 1 for each end. In between, 31 entries of level 2 map 2 MiB each. If the area started at `0x8000_0000`, 3 tables would be enough.

## Switching them on

`limits.rs` in `kernel` does this at boot, and `arch/x86_64/iommu.rs` waits for the hardware. Both have a folder with a part for AMD and one for Intel. `kcore::iommu::amd` and `kcore::iommu::intel` compute the values of the registers.

These are the steps for AMD. [Those for Intel](#switching-on-an-iommu-of-intel) follow below.

While Limine's page tables are in use:

1. Read the IVRS. Map two pages of registers of each IOMMU, uncached, unless they lie in RAM.
2. Check the rest: the groups of buses, the interrupt controllers, and whether the processor has `cmpxchg16b`, which writes 16 bytes at once.
3. Drop each area of the firmware that overlaps RAM which is free or in use, and write a line about it. The device then stays blocked.
4. Take RAM, and fill the tables. Nobody reads them yet.

After the switch to the kernel's own page tables, and when its clock runs:

5. Check that each IOMMU can forget everything at once, and has tables with four levels.
6. Stop it, if the firmware has left it on, and clear what it has noted.
7. Write the addresses of the tables and of both lists, and switch off the range that devices could reach without any table. Each register is read again, because the firmware can have locked them.
8. Switch it on, let it forget everything, and wait for its answer.

Then the kernel writes `locOS: 1 IOMMU of AMD limits devices`, and `iommu` in the boot information is 1.

**If any step fails,** the kernel switches all IOMMUs off, writes the reason, and goes on without them. Also those that the firmware has left on: they would block devices by rules that nobody here knows. If the IVRS itself cannot be read, the kernel does not know where the registers are, and an IOMMU that is on stays on.

**RAM.** Nothing gives it back, also not if a later step fails.

| What | Size |
|---|---|
| The table of devices | 2 MiB |
| The tables of messages | 16 KiB |
| The empty top table | 4 KiB |
| The CapTable for [connections](#connections) | 8 KiB |
| For each IOMMU: a page for commands, one for reports, one for the counter | 16 KiB, of which 4 stay unused |
| For each set of areas: its page tables | 4 KiB to 512 KiB |

**Example:** QEMU's computer has one IOMMU of AMD and no areas. That makes 2 MiB and 44 KiB. With neither an IVRS nor a DMAR, the kernel takes nothing, and writes `locOS: devices are not limited: the firmware describes no IOMMU`.

### Switching on an IOMMU of Intel

Before the switch of the page tables:

1. Read the DMAR, and the settings of bridges where that is necessary. Map up to 5 pages of registers of each IOMMU.
2. Check the flags of the table, whether each device has an IOMMU, the groups of buses, the interrupt controllers, and whether the processor has `cmpxchg16b`, and `clflush` for 64 bytes.
3. Drop areas that overlap RAM in use, take RAM, and fill the root table and the tables of devices and areas.

After it:

4. Look whether the firmware uses a line itself, and check the abilities of **all** IOMMUs. Until here, nothing has changed.
5. Fill the table of interrupts. If any IOMMU reads past the caches, write everything back to RAM.
6. For each IOMMU, one after the other:
   1. Wait until it has done what the firmware has started. Switch off the limits for RAM, those for interrupts, and the list of commands. The list must be empty for that.
   2. Clear old reports. Write the addresses of the list, the root table and the table of interrupts.
   3. Switch the list on, read the addresses again, and let the IOMMU take over both tables.
   4. Let it forget everything: the devices first, then the translations, then the interrupts. Wait for the answer.
   5. Switch on the limits for interrupts, and then those for RAM.
   6. Switch off the regions that the firmware has protected. Until now they were the only limit.
7. From now on, the entry of each line in the I/O APICs names an entry in the table of interrupts.

Then the kernel writes `locOS: 1 IOMMU of Intel limits devices`, and `iommu` in the boot information is 2.

| RAM | Size |
|---|---|
| The tables of devices, one for each of 256 buses | 1 MiB |
| The root table | 4 KiB |
| The table of interrupts | 4 KiB |
| The CapTable for connections | 8 KiB |
| For each IOMMU: a page for commands, one for the counter | 8 KiB |
| For each set of areas: its page tables | 4 KiB to 512 KiB |

**Lines:** with an IOMMU of AMD, an I/O APIC goes on as before. One of Intel blocks everything in the old format. `intel::line_register` returns what `io_apic.rs` writes for a line. The vector and the mode stand there too, because the controller uses them to notice the end of an interrupt. So a line that several devices share works as without an IOMMU.

## Tables for devices

An IOMMU reads tables of the same shape as the processor: four levels with 512 entries each, and the address in the bits 12 to 51. So a PageTable can serve a program or a device, and finding, connecting and emptying entries is the same code for both. Only the other bits of an entry differ:

| Entry | For the processor: `TableFormat` | For an IOMMU: `DeviceFormat` |
|---|---|---|
| Leads to a table | One value for all levels | One value for each level. An IOMMU of AMD reads the level there. One of Intel ignores these bits, and only [the checks](../spec/invariants.md) read them |
| Maps a Page | A value for each access, and one more for device memory | One value, and bits for Read and Write. A device cannot execute anything |
| Bits that the reader sets by itself | Used and changed | None |

**Which form an entry has** is up to its `Reader`: `Processor` or `Iommu`. The capability that is mapped there stores the reader together with the address of the entry. A PageTable does not store its form. It can only be mapped while it is empty, so all its entries come from one kind of space, and each capability in it says which.

`kcore::iommu::amd::TABLES` has the values for AMD, and `kcore::iommu::intel::TABLES` those for Intel. The kernel also uses the first ones on a computer without an IOMMU, where nobody reads them.

**The tables on the way allow everything,** and the entry of the Page limits the access. The IOMMU combines all levels, so one place is enough.

### Tables that are read past the caches

Many IOMMUs of Intel read their tables from RAM, and do not look into the processor's caches. What the kernel has written can still be only there. Then the IOMMU would find an old entry, or what was in the RAM before it became a table. So the kernel writes the changed part back to RAM with `clflush`, before it tells the IOMMU about the change.

| What | Who writes it back |
|---|---|
| Everything from boot | `Iommus::start`, once |
| Entries of devices and of interrupts | `Round` names each with a `Step::Flush` after the write |
| An entry of a page table | `Window::write_entry_for`, if an IOMMU is the reader |
| A new PageTable, which is full of zeros | `connect`, all 4 KiB before the entry that leads to it |
| The top table of a DeviceSpace | `take_iommu_work`, all 4 KiB when a device gets it |

**No place can be forgotten,** because all entries of page tables go through this one function, whoever changes them: `map_page`, `unmap`, `delete`, `revoke` or a container that dies. [Decision 91](../decisions/index.md#91-whoever-writes-an-entry-writes-it-back) compares this with other ways.

If all IOMMUs look into the caches (`ECAP.C`), and with AMD, nothing is written back. Commands and the counter need it in no case.

**Example:** `map_table` puts a PageTable under a DeviceSpace. `connect` writes back 64 lines of the table, then the entry in the top table, and then the line of that entry. An IOMMU that finds the entry finds only zeros behind it.

## Mapping for a device

A DeviceSpace has the shape of an AddressSpace, but no half for the kernel: all its entries start empty. `map_page` and `map_table` serve both. For a DeviceSpace they refuse more, in this order:

1. `is_refused`: an address from 512 GiB on, or in the 1 MiB where a write is an interrupt. The error is `InvalidAddress`.
2. For a Page: Extra, `Combine` or device memory. The error is `InvalidAccess`.

Every other check is the same as for an AddressSpace, and comes in the same order.

**Example:** `map_page` for `0xfee0_0000` in a DeviceSpace returns `InvalidAddress`, although the way there has no PageTables yet. In an AddressSpace it would return `NoPageTable`.

## Connections

**A connection is a capability** for a DeviceSpace in a CapTable of 8 KiB that belongs to the kernel, as [those of interrupts](devices.md#connections) are. It is a child of the capability that `connect_device` got. So it ends like any other when somebody revokes that one, and nobody has to search for it. No capability of a program leads to this table.

`Connections` in `kcore::iommu::connections` has the rest:

| Field | What it says |
|---|---|
| The table | Slot `c + 2` holds connection `c`, for the numbers 0 to 63. Slot 1 names the table itself |
| `places` | The place of each connection |
| `owners` | To which connection each number from 128 to 175 belongs |
| `told`, `told_owners` | What the IOMMUs were told last about both |

**The kernel compares what is true with what it has told.** `connect_device`, `message_of`, `revoke` and `delete` only set [the flag](#what-an-iommu-may-still-remember). `take_iommu_work` then does the rest:

1. A connection whose slot is empty has ended. Its place goes, and so do its numbers.
2. What is different from `told` becomes an `IommuWork`: changed entries of devices, changed messages, and the connections whose translations must go.
3. `told` becomes what is true now.

**A new DeviceSpace for a connected device keeps the number of the connection.** So only the entry of this device changes, and it keeps its messages.

**The number of an ended connection is free only after `take_iommu_work`.** The number is also the domain under which the IOMMU remembers translations. If two devices had it with different tables, what the IOMMU does would be undefined. `kernel` does all work before the next call, so no program notices this.

**Example:** the disk at place 24 has connection 0. A program revokes the DeviceSpace, and the slot 2 is empty at once. The flag is set, so no RAM of the DeviceSpace is cleared. `take_iommu_work` says: place 24 becomes "blocked", and the translations of connection 0 must go. After the round, a `retype` may clear the RAM.

## Messages

With an IOMMU, `message_of` returns `0xfee0_0000`, and the number minus 128. The IOMMU looks this value up in the table of the connection. The entry there has the vector, or blocks the message. So a device can send only what `owners` allows, whatever it writes.

**With an IOMMU of Intel,** the address is `0xfee0_0018`, and the value is the same. There is one table for all devices, and each entry names the only place that can use it. A program gets the address and the value from `message_of` and writes both into its device, so it does not notice the difference.

**Example:** `message_of` for interrupt 130 returns the value 2. Entry 2 in the table of the disk has the vector 194. If the network card writes the value 2, its own table counts, where entry 2 is empty.

## What an IOMMU may still remember

`kcore` has a second flag next to the one for [the processor](threads.md#old-translations). It is set when:

- An entry for a device is cleared, or **filled**. An IOMMU may remember that an entry was empty.
- A capability for a DeviceSpace is deleted. It may have been the last one, or have stood for a connection.
- `connect_device` changes something, or `message_of` gives a number to another device.

`take_iommu_work` clears the flag. Until then no `retype` clears RAM, because a device could still write into it.

**Without an IOMMU the flag is never set.** Nobody would ever clear it, and nobody remembers anything. `Machine::iommu` says at boot whether the kernel uses IOMMUs.

**RAM that the IOMMUs read** or write, such as the table of devices, is never in an Untyped. `IommuFormat::ram` lists it, so that `check_all` can compare it with every object (rule 21).

## Telling an IOMMU of AMD

`kcore::iommu::amd` only computes: the numbers in the tables, the commands, and the order of both. `kernel` carries the steps out, and so can a test on the host.

**What the IOMMUs read:**

| What | For whom |
|---|---|
| One table of devices, with 32 bytes for each of the 65,536 places | All IOMMUs together |
| A table of messages for each of the 64 connections, with 64 entries of 4 bytes | All together |
| The page tables of each DeviceSpace, and one empty top table | All together |
| A list of commands, a list of reports and a counter | Each IOMMU has its own |

**The entry of a device** has one of four forms. In all of them the IOMMU checks every access. With the wrong bit cleared, it would let everything pass instead.

| Form | Reaches | Interrupts as messages |
|---|---|---|
| Blocked | The empty table | None |
| Connected | Its DeviceSpace | Those in the table of its connection |
| Only areas | Tables with [the areas of the firmware](../spec/device-spaces.md#what-the-firmware-asks-for) | None |
| Interrupt controller | The empty table | All, because the lines arrive this way |

**A domain** is a number under which an IOMMU remembers translations. Connection `c` has domain `c + 1`, all blocked devices have 65, and the sets of areas have 66 to 81. Two devices with equal numbers must have equal tables, and this keeps that.

**A round** tells an IOMMU what has changed. `Round` returns its steps one after the other:

1. The old messages leave the tables of messages.
2. Devices that lose their connection get the entry "blocked".
3. The new messages come into the tables. No device can use them yet.
4. Devices with a new connection get their entry.
5. The IOMMU forgets the changed entries, then the translations of all connections, then the messages. AMD wants the first part before the others.
6. The IOMMU writes a new count into its counter. When the kernel reads that, nothing is on its way any more that used something old.

Words 0 and 1 of an entry change with one write of 16 bytes. So a new DeviceSpace replaces the old one without a moment in between.

**A round forgets the whole domain of each connection,** also if only one Page was unmapped. It also forgets those of the areas as soon as any entry has changed, because a device may have used them until now. That makes at most 211 commands, and a list of 4 KiB has room for 255. Each round ends with waiting, so the list is empty at the start of the next.

**With several IOMMUs,** each gets a round of its own with its own counter. The tables belong to all of them, so the kernel can skip the steps that write to RAM from the second one on.

**Example:** the disk at `00:03.0` has connection 0 and the number 128, and the server ends the connection. The steps: message entry 0 of connection 0 becomes 0. The entry of place 24 becomes "blocked", in two writes. Then come the commands to forget place 24, domain 1, the areas, and the messages of place 24, and the one to write the count.

## Telling an IOMMU of Intel

`kcore::iommu::intel` has the same parts: values, commands and a `Round`. The kernel uses the oldest kind of tables ("legacy mode"), because every IOMMU has it.

| Table | Entries |
|---|---|
| Root table | One for each bus. Each leads to a table of devices, and never changes |
| Tables of devices | 16 bytes for each place: the top table and the domain, or 0 if the device is blocked |
| Table of interrupts | 256 of 16 bytes. The entries 0 to 47 are for the messages 128 to 175, and 48 to 175 for the lines 0 to 127 |

**Domains:** connection `c` has `c + 1`, and the sets of areas have 65 to 80. A blocked device needs none. Number 0 has a special meaning for some IOMMUs, so nobody has it.

**A round** has these steps:

1. The changed entries of interrupts are written. Each names its place, so the order among devices does not matter.
2. Devices that lose their connection get an empty entry, and then those with a new connection get theirs.
3. If an entry of a device has changed, the IOMMU forgets all devices and then all translations. Otherwise it forgets the translations of the connections alone. It also waits for reads and writes that have begun.
4. If an entry of an interrupt has changed, it forgets all interrupts.
5. It writes the new count.

If one of the IOMMUs reads past the caches, a `Step::Flush` follows each write. A round has at most 66 commands, and the list has room for 255.

**Some old chipsets** hold writes to RAM back, and the IOMMU does not see them (`RWBF`). They write everything out before they carry out a command to forget (section 6.8 of Intel's manual). The kernel gives such a command after every change, also after a new mapping, so it needs nothing else.

**Example:** the server for the disk at `00:03.0` ends connection 0, which had the number 128. Entry 0 of the table of interrupts becomes 0, and then the entry of place 24. After each comes a flush. Then the IOMMU gets the commands to forget all devices, all translations and all interrupts, and the one to write the count.

## When the kernel tells them, and how it waits

`tell_iommus` in `state.rs` runs before every program does, and before the processor sleeps. It asks `take_iommu_work`, and mostly there is nothing to do. Without an IOMMU, it only looks at one flag.

**Waiting:** the IOMMU writes a count into RAM, and the kernel looks there again and again. Interrupts are off meanwhile. If no answer comes within 100 ms, the kernel writes `ERROR the IOMMU does not answer`, with the status of the IOMMU, and stops the computer. It cannot go on, because a device could still reach RAM that is about to be used for something else.

**The wait must end also if a clock stands still.** If the timer is [the kernel's clock](threads.md#the-clock), it stops at 0, and no interrupt can start it again. So `kcore::clock::Patience` has three limits, and the first one reached counts:

| Limit | When it counts |
|---|---|
| 100 ms on the kernel's clock | Usually |
| The processor's counter has counted as far as in one second at boot | The timer has reached 0. If the counter is not steady, this can last a few seconds or a fraction of one |
| 2^30 looks | Both stand still |

After the end, the kernel looks once more. In a virtual machine, the host can have stopped the processor for longer than 100 ms, and the answer came meanwhile.

## Reports about blocked accesses

`kcore::iommu::reports` decides which reports become [lines on the serial port](../spec/device-spaces.md). It gets the time and the reports, and nothing else, so tests on the host can try every case.

| Rule | Reason |
|---|---|
| At most 10 lines in any second | A hostile device can cause thousands of reports |
| At most one line each time the kernel looks | A line takes about 3.5 ms, and interrupts are off meanwhile |
| Reports beyond that are counted. One line says how many there were | Nothing disappears without a trace |
| The count comes at the latest with the first line that is allowed a second after the first lost report | Otherwise a flood of new reports could hide it for ever |

**Example:** a device tries 129 forbidden accesses at once. The next 10 looks write a line each. One second after the first line follows `blocked: at least 119 more`.

`next_line_at` says when the next line can be written. The kernel sets its timer for that before it sleeps, or a line would wait for the next interrupt.

**"At least"**, because the hardware can lose reports too, when its list is full.

**When:** the kernel looks once in each turn of 10 ms while programs run, and before the processor sleeps. An unused place in the list is 0. So the kernel only reads RAM if there is no report, and no register. If there are some, it takes all of them, makes their places 0, and gives them back.

**If the list was full,** the IOMMU has stopped writing reports. The kernel switches that part off and on again. If the IOMMU is still busy with the last report, the next look goes on with it.

**An IOMMU of Intel has registers for reports,** between 1 and 256 of them, and no list in RAM. So each look reads one register, also if there is no report. That is accepted, because it happens once in 10 ms. The kernel reads each full register, makes it free, and clears the sign that some were lost. `intel::read_report` translates them. They always say whether the device wanted to read or to write, but not the lowest 12 bits of the address. Blocked interrupts are reported too.

**Reading them:** `amd::read_report` translates an entry of AMD's list. Whether it was an interrupt follows from the address, because QEMU sets the bit for that always. For a Page that is not mapped, AMD's hardware does not say whether the device wanted to read or to write. That is the most frequent case, so most lines say `access`.

## Tests

| What | Where |
|---|---|
| Reading tables of the firmware, page tables for areas, values of registers, rounds, reports, `Patience` | On the host, in `kcore` |
| What a hostile device can reach and send: blocked from the start, mapped, only for reading, every way to take a mapping back, messages, lines, 200 blocked accesses at once | In QEMU, with `cargo xtask qemu --iommu amd` and `--iommu intel`. The device is `edu`, which copies between RAM and a buffer of its own |
| That nobody can connect a device behind an IOMMU without Snoop Control, and that lines still work there | In QEMU, with `--iommu intel-without-snoop` |
| That the right parts are written back in the right order, for an IOMMU that reads past the caches | On the host. `kcore::mem::events` notes each write and each flush, and a model shows what such an IOMMU sees. The feature `events` of `kcore` switches this on, and only its own tests use it |
| Whether a real IOMMU does what they say | On a real computer |

**`ktest` cannot see the serial port.** So it prints which line it expects from the kernel, and `xtask` looks for that. Its last line says what kind of IOMMU there was, so that a boot cannot pass by accident without one.

**What QEMU cannot show:**

- Whether something is still on its way, because it carries out every access and every command at once.
- What happens if an IOMMU does not answer.
- A forged interrupt that a device sends as an ordinary write. QEMU treats it as one from the interrupt controller, and lets it pass with an IOMMU of AMD. With one of Intel, it lets interrupts in the old format pass.
- Areas of the firmware, several IOMMUs, and a full list of reports.
- A part of the cache that was not written back. QEMU's IOMMU of Intel says that it reads past the caches, but finds everything anyway.
- Regions that the firmware has protected, and an IOMMU of Intel that the firmware has left on.
