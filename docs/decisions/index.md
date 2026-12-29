# Decisions

Each entry says what was decided, why, and what it costs. A change to a decision is a commit of its own, and the milestone report mentions it. The [glossary](../spec/glossary.md) explains the terms.

## 1. The kernel never allocates memory after boot

Programs supply the RAM for every kernel object, as in seL4. The kernel cannot run out of memory, and one program cannot use up another's share. The cost is that starting a program takes several steps.

## 2. The code is written with formal verification in mind

Adding proofs to finished code usually means rewriting it. Two tools check proofs about Rust code here. **Kani** tries every input up to a chosen size. **Verus** proves a statement for all inputs, but needs more help and supports only part of Rust. The core therefore avoids Rust features that proof tools handle badly. No proof of the whole kernel is promised.

## 3. New code follows strict lint and documentation rules

No crate is exempt. Until [the old kernel was deleted](#99-the-old-kernel-is-deleted-and-the-system-is-called-hyle), it was.

## 4. The USB code is deleted

Nothing called it. It stays in git under the tag `legacy-monolith`.

## 5. The new kernel is written beside the old one

Almost nothing in the old kernel could be swapped for a new part one piece at a time, because every part assumed a shared kernel heap. *Finished:* the old one is [deleted](#99-the-old-kernel-is-deleted-and-the-system-is-called-hyle).

## 6. The old kernel gets only build fixes

Its known bugs stayed, and the effort went into the replacement. *No longer needed,* since it is [deleted](#99-the-old-kernel-is-deleted-and-the-system-is-called-hyle).

## 7. One kernel stack, one CPU, and no interrupts inside the kernel

Nothing else runs while the kernel is working, so it needs no locks and cannot deadlock on one. The cost is that long operations delay interrupts. They therefore work in short steps and let interrupts in between two steps.

## 8. The kernel never follows a pointer from a program

A message is a label, four 64-bit words in registers, and at most one capability. Larger data goes through pages that two programs share. This removes a whole class of bugs. If four words prove too few, each thread can get a buffer page, as in seL4.

## 9. Capability tables are flat

A table is an array of 64-byte slots, with a fixed size chosen when it is created. Slot 0 is the table's header, so index 0 is never valid. This is simpler than seL4's nested tables. The cost is that a table cannot grow, and a memory server keeps one capability for each 4 KiB page it hands out, so that it can take the page back. Its slots use about 1.6% of that RAM. If the server wants to reuse single Pages, each one needs an Untyped of its own, and so a second slot. That makes 3.1%.

## 10. Deleting a capability leaves its copies working

A copy of a capability works on its own. The object is destroyed when its last capability is deleted. `revoke` deletes every copy made from a capability, and every copy of those. This follows seL4, so a server that dies does not take down everything it handed out. The cost is that the kernel must detect the last capability correctly.

## 11. Large objects are destroyed step by step

Destroying a CapTable means deleting every capability in it, which can destroy further tables. The kernel puts such an object on a list and empties it one slot at a time. This handles tables that contain each other without recursion, which could overflow the kernel stack. Whoever owns the RAM can finish the job by revoking it, and the kernel does the rest in the background. A review showed that one shared queue, which every caller had to finish, would let one program block the others.

## 12. Replies go through Reply objects

When a server receives a request, the kernel records the waiting caller in a Reply object that the server supplies. The server can then answer later, or answer several callers in any order.

## 13. Scheduling uses 64 fixed priorities

The highest priority runs first, and threads of equal priority take turns. No thread has a limit on its CPU time, and messages have no timeout at first, so a server that hangs can block its callers. Servers must have a higher priority than their clients.

## 14. New crates use stable Rust

The workspace uses Rust 1.100.1, the version Verus is built for. Two checks use other compilers, so they test the same source but not the same compiled program: Miri, which finds undefined behaviour, needs a nightly one, and Kani brings its own beta.

## 15. CPU-specific code lives only in `kernel/src/arch`

`kcore`, `abi`, `archive` and `protocol` must also compile for ARM, which keeps a port possible.

## 16. seL4's manual is a reference; its kernel source is not copied

seL4's kernel code is licensed under GPLv2, and Hyle under GPLv3 or later. The two cannot be mixed. The licence was confirmed on 2026-12-23.

## 17. Memory allocators belong in the future memory server

The kernel needs only a small allocator during boot. *Follows from decision 1.*

## 18. The kernel has no processes, files or shared regions

Servers build those from kernel objects. A server tells its callers apart by badge: a number the kernel attaches to every message sent through a given capability. *Follows from decision 1.*

## 19. The documentation is a local website

`cargo xtask docs` builds it. It is not published.

## 20. Agents are used mainly to check each other

There is no limit on how many run at once. The core is small and tightly connected, so agents that change code at the same time work on separate files. Only the lead session runs QEMU, one VM at a time.

## 21. All documentation follows one writing guide

See the [writing guide](../style.md).

## 22. RAM is cleared when an Untyped is reset, not during each retype

The plan was to clear each new object during retype. Clearing a 16 MiB table that way would keep interrupts off for milliseconds. A reset can work in small steps and continue later, so retype itself stays short. seL4 also clears during the reset. *Changed during M1.*

## 23. Long operations take a budget of steps

`kcore` does not ask whether an interrupt is waiting. It stops when its budget is used up and can be called again. A test can therefore stop an operation at every possible point. *Added in M1.*

## 24. A copy is always a child of what it was copied from

seL4 allows one level of copies, plus one for badges: a copy of a copy is a sibling. Here copies can be nested to any depth, so whoever hands out a copy can also take it back. *Differs from seL4; added in M1.*

## 25. An Untyped cannot be copied

Exactly one capability names each Untyped, so there is one `used` mark and no question of who may retype. To lend free RAM and be able to take it back, retype it into a smaller or equal Untyped and give that away. *Differs from seL4, which allows a copy while the Untyped has no children; added in M1.*

## 26. Smaller differences from seL4

- The size of a CapTable is given in bytes, as for an Untyped. seL4 counts slots.
- A size given for a type with a fixed size is an error. seL4 ignores it.
- The third right, Extra, also decides whether a Page can be executable. seL4 has no such right for Pages.
- There is no separate right for sending only a reply capability, because replies use Reply objects.
- There are no calls that move and change a capability at once, or swap two.
- Deleting a CapTable does not wait until it is empty.

*Added in M1.*

## 27. `proptest` for the tests of the core

The tests in `crates/kcore/tests` use the crate `proptest` to make random sequences of calls and to shorten one that fails. Writing that ourselves would be more code to trust. It is a dependency of the tests only, and never part of the kernel.

*Added in M1.*

## 28. The coding style suits Verus

As a trial, Verus proved that new objects lie in free RAM, start at a multiple of their size, and never overlap, for every size and count. It took about a second and rejected a false claim. The functions needed no change beyond writing two `?` as `match`.

**This does not protect the code.** The proof was about a copy of `untyped.rs`, made with Verus 0.2026.12.20, and no check runs it. Kani checks the same claims on the real functions in every full check. Moving Verus into the repository is worth it when a proof is needed that Kani cannot do, such as one about trees of any size.

*Added in M1.*

## 29. A slot name is one 64-bit number

The upper 32 bits name a table and the lower 32 bits a slot in it. All calls then fit into five registers. The cost is a limit of 2^32 slots that can be named in one table, which would need a table of 256 GiB.

*Added in M2.*

## 30. The kernel returns to programs with `iretq`

`sysretq` is faster, but faults in kernel mode on the program's stack if the return address is invalid. Several operating systems had security holes because of this. `iretq` can fault too if the return address is invalid, but it does so on the kernel's own stack. The kernel also checks the address before it returns. The choice can change once there are measurements.

*Added in M2.*

## 31. The first program's own objects come from no Untyped

Its CapTable, Thread, page tables and Pages are children of the root and lie outside every Untyped. So their RAM can never be turned into something else while the program still uses it. The cost is that this RAM, a few MiB plus 1/64 of all RAM for the CapTable, can never be reused.

*Added in M2.*

## 32. Tables remember which capability filled each entry

A PageTable takes 8 KiB instead of 4: the second half holds, for each entry, the address of the slot whose capability is mapped there. The capability in turn holds the address of the entry. So the kernel finds each from the other in one step, also when a table is deleted before the Pages in it.

seL4 instead gives each address space a number and looks the mapping up again when it is needed. That saves the RAM, but the kernel must manage the numbers and check that an old one is not misused. Two links that must agree are easier to check and to prove. The cost is 4 KiB for each 2 MiB of mapped RAM, which is 0.2 %.

*Added in M3.*

## 33. The top of an address space is a kind of its own

A PageTable has one capability and one place where it is mapped. The top table is never mapped anywhere, and several Threads share it, so it must be possible to copy its capability. With two kinds, neither needs exceptions, and a Thread cannot be given a lower table by mistake.

*Added in M3.*

## 34. A Thread can give away at most its own priority

Otherwise any program with a Thread could keep every server from running. seL4 has a second number for each Thread, the highest priority it may give. That allows a Thread with a low priority to start one with a high one. We leave it out until something needs it: holding a capability for a Thread that already has a high priority is enough to start it.

*Added in M3.*

## 35. The timer needs an x2APIC

This is the newer way to talk to the interrupt controller inside the processor, through registers of its own instead of memory. It avoids one mapping of device memory in the kernel. Intel processors have it since about 2008 and AMD ones since about 2019. On older ones, the kernel reports that it is missing and stops.

*Added in M3.*

## 36. The core gets the formats of the processor as numbers

`kcore` decides what is mapped and which Thread runs, so it must write page table entries and saved registers. It contains no format of its own. The `kernel` crate hands it a structure of plain numbers at boot, such as the bits of an entry that can be written. So `kcore` stays the same for ARM, and tests can use any format.

*Added in M3.*

## 37. Smaller differences from seL4 in mapping

- `map_page` fails if it asks for a right that the capability lacks. seL4 maps with fewer rights instead, and the program notices only when it faults.
- To change the access of a mapping, a program unmaps and maps again. seL4 can do it in one call. A second call can come when something needs it.

*Added in M3.*

## 38. An Endpoint serves its senders in the order they came

It ignores their priority. So nobody waits for ever because others with a higher priority keep coming. The cost is that an urgent client can wait behind others that are not. seL4 orders by priority in its newer version. We can change it when something needs it.

*Added in M4.*

## 39. No call cancels messages by badge

After a server has revoked the capability of a client, a message that the client had already sent can still arrive. seL4 has a call that removes such senders. Badges have 64 bits, so a server can use each one only once and ignore messages with old ones. A Thread that waits in `recv` with a revoked capability is a second case, for which seL4 has no call either.

*Added in M4.*

## 40. Dying Endpoints use the list of dying containers

Waking all Threads that wait at an Endpoint can take any number of steps, so it must be possible to interrupt it. Emptying a CapTable has the same problem, and its solution fits: the object keeps its place in the tree until it is empty, so its RAM cannot be reused too early. The objects on the list take turns, so that a large CapTable that somebody else has dropped does not hold up the waiting Threads.

*Added in M4.*

## 41. A fault is a `call` made by the kernel for the Thread

The handler receives and answers faults like any other message. The answer says only whether to go on, because a handler that wants to change registers can stop the Thread and use `set_registers`.

*Added in M4.*

## 42. An answer can carry a capability without any right

A server can send one with every `reply`, if the client offers a slot for it. In seL4, rights on the Endpoint control this, so that a system can keep two programs from passing capabilities at all. Here the client decides with each call. If we need such a separation, the Extra right can control it.

*Added in M4.*

## 43. A capability that arrives says nothing about itself

In seL4, a capability for the very Endpoint that a message goes through arrives as its badge. So a server recognises a capability that it has given out before. Here the receiver only learns that something has arrived. The result register has room to say more later, without changing the calls.

*Added in M4.*

## 44. A `signal` without a badge sets bit 0

In seL4 it only wakes the receiver. Setting a bit keeps one rule for all: something is waiting to be collected exactly if a bit is set.

*Added in M4.*

## 45. Limine 10 instead of 9

The kernel must read the firmware's tables to find the interrupt controllers. Revision 5 of the bootloader's protocol maps them and says which memory belongs to the firmware. Limine 9 supports only revision 3. The version stays pinned to one commit.

*Added in M5.*

## 46. Permissions for devices are ranges

One kind of capability covers any range of interrupts, and one any range of ports. seL4 has a capability that can create others, and those for a single interrupt or a range of ports. With ranges, `narrow` is the only new way to derive one, and holding all of them is nothing special.

*Added in M5.*

## 47. Connections of interrupts are slots of a table

The kernel keeps a CapTable that no program can name, with one slot for each interrupt. So revoking the capability for the Notification ends the connection without any code of its own. The connection is a capability like others, so it also keeps the Notification alive. In seL4, too, a call ends it.

*Added in M5.*

## 48. The kernel knows how the old interrupts are wired

It reads the firmware's table for the numbers 0 to 15, and takes PCI's rules for the others. In seL4, the program says for each interrupt how it is wired. That is more flexible, but every driver system would have to read the same table. If a device needs other settings, a later call can add them.

*Added in M5.*

## 49. Our own reader for the firmware's table

The crate `acpi` can do much more than the one table that we need, and it would become part of what must be trusted. The reader is about as long as the one for ELF files, works without hardware and can be tested and proven in the same way.

*Added in M5.*

## 50. A program with all ports or all device memory is as powerful as the kernel

It can make a device write to any RAM, or restart the computer. The kernel does not try to prevent single dangerous uses, because a list of them would never be complete. The first program must hand out narrow parts. An IOMMU could limit devices later.

*Added in M5.*

## 51. Interrupts and ports can have several holders

In seL4, each interrupt and each port can be handed out only once. Here `copy` and `narrow` work as for other capabilities, so two programs can hold the same port. Whoever hands them out must take care. The kernel needs no list of what is taken.

*Added in M5.*

## 52. A line can interrupt twice for each `acknowledge`

seL4 masks a line at the first interrupt, whatever its kind. The I/O APIC forgets changes that come while a line is masked, so a driver could wait for ever. We mask a line that reports changes only at the second interrupt. That loses nothing, and still limits how often a device can interrupt.

*Added in M5.*

## 53. Addresses of programs have their own type

A program chooses the addresses that it gives to the kernel, so each must be checked to lie in the programs' half. A `ProgramAddr` can only be made by that check, so no function can forget it. There is no type for the kernel's own addresses. They are a few constants and what the kernel calculates from them, and nobody else can choose them.

*Added after M5.*

## 54. A receiver names a Notification in each call

`recv` and `reply_recv` can name a Notification, whose signals end the wait too. In seL4, a Notification is *bound* to a Thread once, and then every receive of that Thread hears its signals. With a slot in each call, the kernel needs no calls to bind and unbind, and a Thread can wait for different Notifications at different Endpoints. The cost is one more register, and that a server has to set it again before each call.

A signal comes before a waiting message, as in seL4. Otherwise clients that send all the time could hide an interrupt for ever.

*Added in M6.*

## 55. Other programs come in an archive

The bootloader could load each program as a file of its own. Then the kernel would have to pass on a list of any length, with names. With one archive, it passes on one address and one size, and does not look inside. The archive has its own format instead of `tar` or `cpio`, because files at multiples of 4,096 can be mapped without copying, and because a reader for it is short enough to test completely.

*Added in M6.*

## 56. Debug calls depend on a feature, not on the kind of build

Before, they existed in every debug build. So nobody could run several programs on a debug kernel without letting each of them stop the computer, and no test could run on a release kernel. The feature `testing` separates the two questions.

*Added in M6.*

## 57. The size of a Thread says whether it can use AVX-512

The registers of AVX-512 take about 2,700 bytes, and a Thread has only 2,048. Making every Thread larger would cost everybody RAM for something that few programs use. Linux gives a process a larger area when it first uses such registers. A kernel that never takes RAM for itself cannot do that.

So the size is chosen in `retype`, as for a CapTable. We considered a separate object for the registers. But that would be one more kind of object with its own rules for dying, and a Thread that loses it could not go on. A size that never changes has no such cases.

*Added in M7.*

## 58. Vector registers are exchanged when another Thread runs

The kernel could exchange them only when a Thread first uses one. That saves time for Threads that never do, but it leaked values on many Intel processors (LazyFP, 2018). Compilers use SSE for ordinary code, so nearly every Thread uses them anyway. The kernel itself uses none. So a call that returns to the same Thread needs no exchange.

*Added in M7.*

## 59. Programs set the bases of `fs` and `gs` by themselves

Processors of about the last ten years have instructions for that. The kernel allows them, and needs no call. On an older processor, both bases are always 0. A call would work there too, but we can add one when somebody needs it.

*Added in M7.*

## 60. Programs are built for a Linux target

Rust's target for bare hardware, `x86_64-unknown-none`, is made without SSE, and programs could not turn it on with a stable compiler. `x86_64-unknown-linux-gnu` uses it for all ordinary code. Our programs take only the compiler's settings from it: no C library, no Linux calls, and our own start code and linker script. A target of our own would need a nightly compiler.

*Added in M7.*

## 61. A server is a struct below one shared loop

Each server could have a loop of its own, as the examples for seL4 do. Then each would have to follow all the rules about Replies, badges and capabilities, and a test would need a kernel. With one loop, the rules are written and tested once.

The loop reaches the kernel through a small trait. The stand-in for tests implements that trait and uses the same loop, instead of imitating the loop too. So both cannot drift apart. The cost is that a server cannot receive messages in any other way.

*Added after M7.*

## 62. The kernel can collect writes to device memory

Drawing on a screen writes megabytes in small pieces. Without a cache, each piece is a trip of its own to the device. With *write-combining*, the processor joins up to 64 bytes into one. So `map_page` got one more bit for it, which works only for device memory. The cost is that the order of such writes is not certain, so nobody may use it for registers.

*Added in M9.*

## 63. `root` hands out device memory in two steps

`init` permits a range, which costs nothing, and the program maps only what it needs. One step would be simpler, but the settings of PCI Express alone can take 65,536 Pages, and `init` would have to know which of them a driver will use.

`root` divides device memory into pieces of 1 MiB, and keeps a note only for pieces that are in use, at most 63. A capability for each Page of all devices would need tables that grow with the computer.

*Added in M9.*

## 64. A program sees others only with a permission

`ps` needs a list of all programs. In Linux, everybody can read it, which tells an attacker what runs. Here, it needs `inspect`, and only who has it can pass it on. It allows looking, and nothing else.

*Added in M9.*

## 65. Streams are a protocol, not a server and not part of the kernel

`cat` must not care whether its text goes to a terminal or into a file. In Linux, the kernel hides the difference. Here, each server that has text speaks the same few requests, next to its own. A server that only passes on text between the two would cost two more messages for every piece. The cost is that each such server has to follow the rules for users of a stream, so the runtime has one implementation for all.

*Added in M9.*

## 66. Without a word from its creator, a program sees no files

A new program could start with everything that its creator sees, as in Linux. But then a program limited to a folder could start another one, which `files` cannot connect with the first, and which would see everything. So the default is nothing, and each creator passes on at most what it has itself. The cost is one more request for every program that is started.

An admission is believed only if it comes from the creator, which `root` can tell. Otherwise anybody could push streams at a program that it does not expect.

*Added in M9.*

## 67. Words and streams come in a Page of the new program

The argument of `begin` is one number. The words of a command could also be fetched with messages, but the creator would have to wait until each new program has asked. A Page with a fixed format needs no server, and works before the program has any connection. The kernel and `root` know nothing about it.

*Added in M9.*

## 68. A few libraries from others, only without adapters

Decoding the keyboard, drawing a font and taking escape codes apart are solved problems. So `keyboard` uses `pc-keyboard`, `screen` uses `spleen-font`, and `terminal` uses `vte`. In M10, `files` came to use [`redoxfs`](#72-the-file-system-on-the-disk-is-redoxfs-090). All work without `std`, and have a licence that fits to ours.

- **We call a library directly, or not at all.** If it needed a layer of ours to fit, we would have to understand both.
- **Of `spleen-font`, only the font files are used.** In 0.2.0, its functions misread the smallest size, and do not find characters that share a shape, such as `A`. So `screen` reads the files itself.
- **Never in `abi`, `kcore`, `kernel` or `root`,** and each only in one server. So a mistake in one harms only that server.
- **The exact version stands in `Cargo.toml`.** We read what a new version changes before we take it.

*Added in M9.*

## 69. Each terminal is a program of its own

One server for all four would need less RAM. With four, a crash loses one terminal and its shell, and the others go on. The font and the pixels are in `screen`, so a terminal is small.

*Added in M9.*

## 70. The shell is a strict subset of bash

Whatever the shell accepts does the same in bash. Everything else that has a meaning in bash is refused, with a message, before any part of the line runs. So nobody has to learn a new language, and no line does something unexpected. A test compares the shell with the real bash. The cost is that some simple things, such as `$NAME`, are refused although they could be printed as they are.

*Added in M9.*

## 71. After the end of a server, its clients are treated in two ways

`log`, `clock` and `power` keep nothing that a client needs later. If one ends, `init` starts it again, and clients connect again by themselves. `files` and the terminals keep streams, which the new server cannot know. If one of them ends, `init` also stops the shells that used it, and with them their tools. The other way would be that each client opens everything again. Then every tool would need code for a case that it can hardly test.

*Added in M9.*

## 72. The file system on the disk is RedoxFS 0.9.0

A file system that survives power cuts takes years to write and to test. RedoxFS comes from the system Redox, is written in Rust, needs no `std`, and never overwrites a block that is in use. So `user/files` uses the library `redoxfs` directly, as [entry 68](#68-a-few-libraries-from-others-only-without-adapters) asks. [The design page](../design/disk-files.md) explains how a change gets to the disk.

- **Exactly 0.9.0, without its default features.** 0.9.1 does not compile without `std`.
- **The licence is MIT.** So is that of most crates which it brings along, or they offer MIT as a choice. The exception is `subtle`, with BSD-3-Clause.
- **It brings along 22 crates that were not here before.** `redox_syscall` has its error codes, and `user/files` names this one too. `seahash` makes its checksums, `lz4_flex` packs contents, and `uuid` and `endian-num` are for its headers. The others are for encryption, which cannot be switched off: `aes`, `xts-mode`, `argon2`, `base64ct`, `blake2` and what these need. The server refuses an encrypted disk, so they never run.
- **It needs up to 182 KiB of stack** in a build without optimization, of the 256 KiB that a program has.

The library was made for a computer on which nothing fails. **We work around these mistakes.** For each row, a test fails if the server does not do it:

| RedoxFS 0.9.0 | What the server does |
|---|---|
| Never flushes | Flushes before and after each header |
| Goes on after a failed write as if nothing of it could be stored | First writes the old state again as the newest one |
| Leaves old bytes behind the end of a shortened file, which come back when it grows | Writes zeros there, and frees records that lie behind the end |
| Never frees the last part of a removed or shortened file, if it is smaller than 128 KiB | Makes the file longer first, in the same change |
| Cannot remove anything on a full disk | Keeps blocks back |
| Damages its list of removed files that are still open, beyond 1,020 | Refuses to remove more |
| Writes sometimes after a request that only reads | Ends such a request so that nothing is written |
| Does not set the times of folders | Sets them |

In some functions, the library also takes a failed read for a missing name. We have found no harm in it, but the server writes nothing in such a change, to be sure.

Two mistakes remain. A disk that somebody has damaged on purpose, with right checksums, can still make the library panic, and that ends the server. And if more than 16 names in one folder have the same checksum of 32 bits, the library can lose one. The server notices that for the name that it adds, but not for the others.

The other way would be a file system of our own. It could be smaller, and would not copy its list of free blocks for each request. But nobody else would test it, and Linux could not read the disk.

*Added in M10.*

## 73. Newer ways to reach a device, where there is a choice

Computers offer old and new ways to do the same: ports or memory for the settings of devices, shared lines or messages for interrupts, an older and a newer form of virtio. We write only the newer one: the [settings area](../spec/pci.md) of PCI Express, message interrupts, and virtio 1. So there is half as much code, and it is the half that real hardware needs in the coming years. The cost is that computers from before about 2006, and very old virtual ones, get no disk. The PS/2 keyboard stays until there is USB.

*Added in M10.*

## 74. The settings of devices belong to a server of their own

The settings of a device decide where its registers lie, and whether it may write to RAM. A driver that could change them could take over other devices. So only `pci` can write there. A driver asks it to switch its device on or off, and can read the settings of its own device. The firmware has given each device its place already, and `pci` changes nothing about that. The cost is one more server that must be trusted.

*Added in M10.*

## 75. RAM for a device stays unused until the device is off

A driver can crash while its disk is still writing into RAM. If another program got these Pages, the disk would overwrite its memory. So `root` keeps them until `init` says that [the device is off](../spec/process-server.md#device_is_off). If that never works, they stay unused until the next start, which wastes RAM but harms nobody.

Until M11, nothing stops a driver that gives its device a wrong address on purpose. So a driver with such RAM must be trusted like the kernel.

*Added in M10.*

## 76. Pipes are a server

With shared memory, two programs can pass on text without a third one. Here, [`pipes`](../spec/pipes.md) keeps the text of all pipes, and speaks the same requests as `files` and the terminals. So a tool does not know what it reads from. Shared memory would save one copy, but both programs would have to trust each other's numbers in it, and each would have to notice the end of the other.

*Added in M10.*

## 77. Settings never keep Hyle from starting

There are two files. [`system.conf`](../spec/settings.md) is part of the boot image and says what each server gets. `/home/settings.conf` belongs to the user. Both have lines of the form `name = value`, because everybody can read and correct that without a tool. A line that is wrong is named in the log, and the built-in value counts instead. The other way would be to stop with an error, but then a typing mistake could lock out the user, who needs a running system to correct it.

*Added in M10.*

## 78. Hyle does not format a disk by itself

If the disk has no file system that `files` knows, it stays as it is, files are in RAM, and the log says so. A disk with an unknown file system looks the same as an empty one, so formatting could destroy the files of another system. `xtask` makes the disk on the host, with the same library and its feature `std`. That brings along more crates, but none of them is in Hyle. The cost is that a new disk needs one more step.

*Added in M10.*

## 79. The clock of the kernel is the steady counter, or else its timer

The kernel looks at the time at each entry, to charge the Thread that ran. [Both ways](../design/threads.md#the-clock) use hardware that every supported processor has:

| Way | Cost of a look | Good for |
|---|---|---|
| The counter that `rdtsc` reads | One instruction | Processors that promise a steady speed |
| The timer in the processor's interrupt controller, which counts down | About 7,000 cycles in a virtual machine | All others |

Before M11, the kernel had only the second way, and used the timer three times for each change of Thread. In a virtual machine, that was about 42,000 of the 60,000 cycles of a call with its answer. Now it sets the timer only if it would fire too late. A third way was left out: a timer that waits for a value of the counter ("TSC deadline"). The laptop on which Hyle is developed has a processor of AMD, which does not offer it. The cost of two ways is that each needs its own tests.

*Added in M11.*

## 80. The kernel offers its timer to one program

Until M10, `clock` used the interrupt of the old clock chip, which came 128 times in a second while anybody waited. So each pause was up to 8 ms too long, the processor never slept for longer than that, and every tick needed several slow accesses to ports. Now, `clock` asks the kernel for [one signal at a time](../spec/devices.md#the-timer), when the next one of its clients is due.

The kernel must have a timer anyway, for the turns of Threads. Giving away a second one, such as the HPET, would need another driver, and not every computer has one. The timer is a call and an interrupt number, and not a list of alarms in the kernel: such a list would need memory for each waiting Thread, and `clock` can keep the list as well. seL4 has no such call, as far as its manual says. There, a driver outside the kernel needs a device of its own.

A capability for number 176 decides who can use the timer. Only one time runs for all who have one, so only one program should.

*Added in M11.*

## 81. Queues consist of rings and tickets

A Thread is chosen only if its [share](../spec/processor-time.md) has time left, unless no such Thread is Ready. A share can have thousands of Threads, and it can be used up and filled again in each period. Three ways to pass over them:

| Way | Cost |
|---|---|
| One list for each priority, and the kernel walks past those without time left | As many steps as there are Threads. A program with 10,000 of them could stop the computer for a while |
| Move all Threads of a share to another list when it is used up | The same, once for each period |
| [One ring for each share](../design/processor-time.md#finding-the-next-thread) in each queue, and a number for each Thread that says where it is in the whole queue | A look at up to 129 rings. 64 KiB of RAM, and 16 bytes in each Thread |

Hyle does the third. What a share has left changes one bit, however many Threads use it. The tickets keep the order of the queue, as if there was one list. Only two things still need steps for each Thread: `set_share`, which is a long call, and the servers of a used up share, of which the kernel moves 64 at a time.

*Added in M11.*

## 82. The client pays until it has its answer

A server works for others. If its own share paid for that, one client that asks all the time could use up the share of a server that all need. If servers had no limit at all, a program could let them work for it and so avoid its own. So the share of the client stands for the server, also through a chain of up to 8 servers.

It ends with the answer, or when the client stops waiting. Until then, the client gets something for its time, and afterwards it does not. If the client's share is used up, the server goes on with its own. Otherwise, a server could be stuck in the middle of a request that other clients wait behind.

seL4's version for real-time systems (MCS) passes an object for the time from the client to the server, and back with the answer. If it is used up in the middle of a request, the server waits for the next amount, or a handler decides what happens. In Hyle, the server goes on by itself, so it needs no code for this. The cost is a rule with many cases, and a walk of up to 7 steps when a request ends in the middle of a chain.

*Added in M11.*

## 83. A share has no debts

Whenever the kernel looks at the time, a share can have used a little more than it had. The kernel does not take this from the next amount. The limits are exact to about one step of the kernel anyway, because the timer is set to the moment at which the share is used up. In turn, what a share has not used in a period is lost. So one look at a share says what it can have in this period: at most its amount. With debts or savings, a program could save up for a long time and then hold up all others, or be unable to run for many periods.

*Added in M11.*

## 84. Spare time is free

If nobody with time left on a share wants to run, others can use the processor, however much they have had. That time is not taken from any share, also not later. The other way is a hard limit, at which a program stops although the processor has nothing to do. That would make a compiler on an idle computer slow, and no other program would gain from it.

Spare time goes by priority, and then from Thread to Thread. So a program with many Threads gets more of it. Dividing it by share would need a second account for each share, and nobody can count on spare time anyway. `time_used` counts it, so a tool can show who really used the processor.

*Added in M11.*

## 85. Only `init` hands out shares of the processor's time

A program that starts others could want to divide its own share among them, as it does with its [limit of memory](../spec/process-server.md). Hyle does not allow this. Each new amount for a share also [starts it afresh](../spec/processor-time.md#shares), with everything left for this period. So a program could give a part of its share to a child, let the child use it up, take it back, and do this again and again. It would get more than its amount, and nobody else could rely on theirs.

`init` could do that too, but everybody trusts it anyway. It needs only one amount for each program that it starts, and these are [settings](../spec/settings.md#settings-of-the-system).

| Way | Why not |
|---|---|
| Give a part away without starting it afresh | The kernel would have to split what is left between two shares, and join it again. That is a new call with rules of its own |
| Let a part that comes back count only from the next period on | The root program would have to know when a period begins, and keep each part until then |
| A share for each program, without asking | There are 64 shares and up to 4,096 programs |

The cost: one shell and all its tools have one share together. In a line such as `spin | wc`, the two compete by their priority alone. If somebody needs more than this, the first way can be added later.

seL4's version for real-time systems (MCS) has an object for each budget, and whoever has the right to set budgets decides all of them, as `init` does here.

*Added in M11.*

## 86. The kernel uses all IOMMUs or none

If the kernel used only some of them, a program would have to know which devices are limited. `message_of` and `connect_device` would mean something else for each device. So one IOMMU that the kernel cannot use, or one mistake in the firmware's table, turns off all of them, and the boot information says so.

| Case | Alternative | Why not |
|---|---|---|
| An interrupt controller has no place in the table | Guess the usual one, `00:14.0` | A wrong guess blocks all lines, and then the keyboard and the disk are silent |
| More than 8 IOMMUs or 16 areas | Leave the last ones out | The devices behind such an IOMMU would not be limited, and a device without its area can stop the firmware |
| The kernel does not know the length of an entry | Go on at the next block | The entry could name an interrupt controller |

The cost: a computer with a small mistake in its table runs without any limit, as every computer did before. The kernel writes the reason to the serial port.

*Added in M11.*

## 87. A mapping says who reads it

The entries of page tables look different for the processor and for an IOMMU. When the kernel clears an entry, it must know who could still remember it. The capability for a mapped Page or PageTable therefore stores one more bit next to the address of its entry.

| Alternative | Why not |
|---|---|
| Two more kinds of objects: a table and a Page for devices | A program would have to decide when it makes a Page whether a device can use it. A buffer that a program and a device share would need two kinds of capabilities for one Page |
| Store the form in the PageTable | A PageTable has 512 entries and 512 back links, and no room left. It would also have to be cleared when the table is empty again |
| Go up to the top table to find out | A PageTable that has lost its place has no way up, but its Pages stay mapped in it |

The cost: none in RAM, because the address of an entry is a multiple of 8, so its lowest bits are free.

*Added in M11.*

## 88. Ten lines about blocked accesses in a second

A device whose driver has a mistake can be blocked thousands of times in a second. Each line on the serial port takes about 3.5 ms, so without a limit such a device would stop the computer. The first lines are the useful ones, and after them a number is enough.

The limit counts for all devices together, and for any second, not for each second of the clock. Otherwise 20 lines could come within a moment: 10 at the end of one second and 10 at the start of the next.

| Alternative | Why not |
|---|---|
| A limit for each device | 64 devices together could still write for 2 seconds in each second |
| Report nothing | Whoever writes a driver would only see that the device does nothing |
| Send the reports to a program | This needs a new call and somebody who reads them. It can be added later |

*Added in M11.*

## 89. The IOMMUs forget whole connections

After a change, an IOMMU must forget what it remembers. The kernel lets it forget everything of every connection, and not only the Pages that have changed. `kcore` then has to remember one bit, "something has changed", and no list of addresses. A list would need a limit, and what happens beyond the limit would be used rarely and tested little.

| Alternative | Why not now |
|---|---|
| Note each Page that was unmapped | Needs a list with a limit. A driver that maps its buffers once does not profit from it |
| Note which DeviceSpaces have changed | One field in each DeviceSpace. It would help a computer with many busy devices, and can be added without a change for programs |

The cost: after any change, all connected devices are slower for a moment, because the IOMMU reads the tables again.

*Added in M11.*

## 90. The IOMMUs are told the difference

`kcore` keeps two lists: which devices are connected, and what the IOMMUs were told last. `take_iommu_work` compares them. `connect_device`, `message_of` and `revoke` change the first list and set a flag.

A connection is a capability in a CapTable of the kernel, so a `revoke` can end it as one of thousands. The code that empties slots does not have to know what a device is. It cannot forget to report a connection either.

| Alternative | Why not |
|---|---|
| Collect what has to be done while it happens | Needs a list with a limit. `revoke` can end 64 connections in one call, and then somebody connects the same places again |
| Write to the tables of the IOMMU at once | `kcore` would need access to them, and tests could not see in which order it happens |

The cost: a comparison of 64 connections and 48 numbers after each change, and about 2 KiB of RAM.

*Added in M11.*

## 91. Whoever writes an entry writes it back

Many IOMMUs of Intel read page tables past the processor's caches. If the kernel forgets to write one entry back to RAM, a device can reach a Page that belongs to somebody else by now. QEMU cannot show such a mistake. So the way had to be one where nobody can forget a place.

All entries of page tables are already written by one function in `mem.rs`, which knows [who reads the entry](#87-a-mapping-says-who-reads-it). It now also writes the entry back, if the reader is an IOMMU and one of them needs that. A whole table is written back at the only two places where an IOMMU can get to know it: when an entry leads to it, and when a device gets a DeviceSpace.

| Alternative | Why not |
|---|---|
| A list of changes that the kernel writes back before it tells the IOMMUs | Needs a limit. A `revoke` can clear thousands of entries |
| Write back all tables of all DeviceSpaces after each change | A driver that maps one Page would pay for thousands |
| Map these tables without caching | The kernel maps all RAM in large pieces, and a table can be any RAM. Every use of it by the kernel would be slow |
| `wbinvd`, which writes back everything | Takes milliseconds, with interrupts off. Any program that maps something could cause it |
| Do not use such IOMMUs | Most laptops have at least one |

The cost: `retype` of a PageTable does not know who will read it, so the zeros are written back when the table is connected, which is 64 lines. Without such an IOMMU, there is only one test of a flag for each entry that an IOMMU reads.

*Added in M11.*

## 92. If the firmware uses an interrupt, the IOMMUs of Intel stay off

Some computers have a line in an I/O APIC that interrupts the firmware itself, for example for the fan or for a key. The kernel leaves such a line as it is. An IOMMU of Intel that limits interrupts for an x2APIC blocks every entry in the old format, and this line has one.

| Alternative | Why not |
|---|---|
| Give the line an entry in the table | The manual allows it, but no test here could show whether it works. A mistake makes the computer hang or too hot |
| Limit only accesses to RAM | Then a device could still send any interrupt, and `message_of` would have a third meaning |
| Block the line | Some computers stop then |

The cost: such a computer runs without limits for devices, and the kernel says why. If one turns up, the first way can be added and tried there.

*Added in M11.*

*There are no decisions 93 and 94.*

## 95. The kernel limits a device through the root program

A driver writes addresses into the registers of its device. Without an IOMMU, a mistake there overwrites any RAM, so a driver has to be trusted like the kernel. With one, the root program makes a DeviceSpace for each driver and [maps its Pages there](../design/root.md#devices-that-the-kernel-limits). `init` only says who gets which device, because it starts the drivers and knows what they are for.

| Way | Why not |
|---|---|
| Each driver gets a capability for its DeviceSpace | It would map Pages that the root program frees later. Then two programs would have to agree about the same RAM |
| `pci` says which device a program may have | The root program would have to know `pci`, and trust it with more than settings |
| One DeviceSpace for all drivers | A mistake in one driver could overwrite the RAM of another |

The cost is 12 Pages of RAM for each driver. They count without an IOMMU too, so a limit that is enough on one computer is enough on all.

*Added in M11.*

## 96. The addresses for a device follow from the number of the range

The first range of each device lies at `0x1000_0000`, and each other one 16 KiB further, whatever its size. So nobody has to search for a free address, three PageTables are always enough, and the slots for the second capabilities follow from the same number. All of them fit into one CapTable of 16 KiB, because a program has at most 63 ranges.

The physical address would do as well. But then the PageTables would depend on where the RAM lies: 63 ranges could need as many tables of the lowest level. And a driver that confuses the two kinds of addresses would seem to work, and fail on another computer.

*Added in M11.*

## 97. The processor forgets at each entry from an untrusted program

An [untrusted program](../spec/untrusted-programs.md) can teach the processor wrong guesses, and find data that others have left in its buffers. The kernel could undo that at different moments:

| Moment | What stays open |
|---|---|
| Only when another Thread runs | The kernel itself uses the guesses, and can read all RAM. On AMD's Zen 1 to 4, a program can choose where a `ret` of the kernel leads (SRSO), and automatic IBRS does not stop that. The buffers also keep what the kernel has read or written in a call |
| The same, and the buffers at each return to an untrusted program | The buffers are clear, but the guesses in the kernel are still open |
| **The same, and the guesses at each entry from an untrusted program** | Only what [the page](../spec/untrusted-programs.md) lists as not done |

Linux replaces every `ret` in the kernel instead. That needs an option of the compiler that Rust offers only in unstable versions, and it does not help with the jumps on Zen 3.

**The price** in a virtual computer with Zen 4, as `cargo xtask measure` shows it. The server has no mark:

| | Without a mark | Untrusted |
|---|---|---|
| A call that returns at once | 2,523 cycles | 6,666 cycles |
| Call and answer between two programs | 12,519 cycles, or 2.7 µs | 25,280 cycles, or 5.3 µs |

Programs without a mark pay about 90 cycles for each entry: one `lfence` and a few cleared registers, because a wrong guess could otherwise leave out the forgetting. Linux protects itself from all programs alike. Between two programs, it forgets by default only if one of them has asked for it, and not because somebody else distrusts the other.

The mark is on the Thread and not on the AddressSpace, because `kcore` chooses Threads and `start` can pass it on. So a program can have Threads with and without a mark. [Whoever starts them](../spec/untrusted-programs.md#the-mark) has to mark each one that needs it.

*Added in M11.*

## 98. Mermaid draws the pictures of the docs

Pages about how programs work together need pictures. [Mermaid](https://mermaid.js.org) makes them out of a few lines of text in the page. So a change is easy to review, and GitHub shows the same picture.

| Way | Why not |
|---|---|
| Pictures from a drawing program | Nobody can review a change, and an agent cannot correct one arrow |
| A preprocessor for mdBook, or a build step with node | One more tool that everybody has to install, only for the docs |
| Loading the library from another website | The site must work without a network, and nobody else should decide what runs in it |
| SVG by hand for everything | Moving one box means moving all. Two pictures of memory and time are made like this, because lengths mean something there |

The library is one file in `docs/pictures`, and only pages with a picture load it. About 160 lines of our own, `pictures.js`, tell it which colours the theme of the reader has.

| | |
|---|---|
| Package | `mermaid` 11.17.2 from the npm registry, the file `dist/mermaid.min.js` with 3,572,661 bytes |
| Hash of the package | `sha512-V6K3C8EBdEsPFZXSKMJe6ppQOENxuHARr9GvHX4hh47lAbhMRD9qf4oEK7LoaRQxULMa80/qt5gHO73aCleBBg==`, as the registry says |
| SHA-256 of the file | `581ed7d74bd9048d0e3a91363927d72ef22942d7722546b27f7cc29e35390eb8`. `cargo xtask gate docs` compares it |
| Licence | MIT, in `docs/pictures/mermaid-license.txt`. The libraries within name theirs at the end of the file |

**Why not the newest version:** 13.0.0 was nine days old, and the file of 12.4.1 is larger by more than half. The last version 11 has all that these pictures need.

The cost is 3.6 MB in the repository, and that nobody here has read them. The file runs only in the browser of a reader. It makes no request to the network, as far as a search for the usual functions can show.

*Added after M11.*

## 99. The old kernel is deleted, and the system is called Hyle

**The old kernel** in `legacy/` was still built by one check, but nothing used it. Hyle now does most of what it did, in another way. It stays in git under the tag `legacy-monolith`, with its code for NVMe and USB. The cost is that nobody notices any more if a new compiler cannot build it.

**The old name** was locOS. It also belongs to that older kernel, which has a repository of its own, so the two were easy to mix up. Hyle is Aristotle's word for matter that has not taken a form yet, like RAM that no program has turned into an object. A search on 2026-12-25 found no other operating system with this name.

The numbers that mark the boot information, the archive and the start page spell the name, so they changed too. A kernel and an archive from before and after the change do not work together. Two things keep the old name: the tag, and the file that stops a second virtual machine from starting, because older worktrees use it as well.

*Added before M12.*

## 100. Hyle runs in a browser, in a QEMU of our own

The site has a page on which everybody can try Hyle. A copy of QEMU, compiled to WebAssembly, runs in the browser and starts the same disc images as everywhere else. Hyle needs no change for that.

| Alternative | Why not |
|---|---|
| `v86`, the best-known virtual computer for browsers | It has no 64-bit mode |
| The official QEMU | In a browser, version 11.2 can only interpret the code of the virtual computer. That is far slower than translating it |
| The finished files of `qemu-wasm` | They lack an x2APIC, which Hyle needs, and any way to show a screen |
| A server that runs QEMU and sends pictures | It costs money for every visitor, and somebody has to keep it safe |

So `web/qemu` builds [`qemu-wasm`](https://github.com/ktock/qemu-wasm) at a fixed commit, with two patches. One brings the x2APIC from QEMU 9.0. The other one, about 100 lines of our own, lets a page read the screen and send keys.

**What it costs:** this is QEMU 8.2 from 2023, with nobody who corrects it for us. The page has no other site's data and no network, so a mistake in it reaches only what the browser gives to any page. Building it needs the network and a compiler of its own, Emscripten 3.1.50. No other part of the project depends on it.

**Licence:** QEMU is under the GNU General Public License, version 2, and parts of it under later ones. Whoever offers the program must offer its source code. So the build packs all of it, with the libraries, our changes and the script, into one file that is published next to the page.

**There are two buttons,** since M16. The first one starts the small image, with 7 MB to load. The second one starts that with [the Unix programs](#118-files-for-unix-programs-are-in-usr-and-links-never-lead-out-of-what-a-program-sees), with 18 MB, so nobody waits for them who does not want them. Next to it is a file with the source code of all these programs. `vim` needs more memory than a terminal gets with 256 MiB of RAM, so this one has 1 GiB, and QEMU 2 GiB together.

*Added before M12.*

## 101. The kernel draws text itself, with a font of its own

If the kernel cannot start, no program can say why, and a real computer often has no serial port. So the kernel [writes on the screen](../spec/kernel-text.md): until the first program runs, and when the computer stops. In between, the screen belongs to the screen server.

The font is a file with the 95 characters from space to `~`, 16 bytes each, taken from [Spleen](https://github.com/fcambus/spleen), which the screen server uses as well. A library would bring code into the kernel that nobody here has read, for something that takes one loop. Linux does the same with fonts of its own.

If the root program gives up, it leaves its reason in its registers, because the kernel [never follows a pointer from a program](#8-the-kernel-never-follows-a-pointer-from-a-program). The cost is that the reason has at most 80 characters. A new system call for text would let every program write over the screen.

*Added in M12.*

## 102. The kernel searches for the numbers that switch the computer off

The firmware describes how to switch off in a program for a virtual machine (AML). Linux runs it, with an interpreter of many thousand lines that also gets access to all devices. Hyle only searches for [the one definition that it needs](../spec/abi.md#switching-off), and runs nothing.

The cost is that some computers stay on, because the definition looks different there, or because the firmware wants to be told first. `shutdown` then says that the user must hold the power button.

The kernel reads these tables because only it can: they lie in RAM of the firmware. It never uses the numbers itself. [The power server](../spec/power.md) gets exactly the ports that it needs.

*Added in M12.*

## 103. A client begins requests and finishes them later

Until M12, `files` asked the disk for up to 16 blocks and slept until they were there. Real disks work on many requests at once, so most of the disk's speed was lost. Three ways to change that:

| Way | Cost |
|---|---|
| Several Threads in `files` | Every structure in there needs locks, and RedoxFS allows only one user at a time |
| A ring in shared memory, as in `io_uring` of Linux | No message for each request. But both sides then read numbers that the other one can change at any time |
| [Two messages for each request](../spec/disk.md#several-requests-at-the-same-time): one begins it, one waits for its end | One more call for up to 64 KiB |

Hyle does the third. The client says which of 8 parts of the buffer a request uses, and so never has more in progress than there is room for. No Notification is needed, because the client asks for the end of one request at a time. `flush` covers all writes that have begun, so a client with many writes looks at one answer.

The blocks are still copied between the RAM for the device and the buffer. [The design page](../design/disk.md) says why.

*Added in M13.*

## 104. Hyle uses a partition only if two things say so

A mistake here can destroy somebody's other system, and nothing brings the files back. So [the rules](../spec/partitions.md) need the mark of Hyle on the partition, and in addition either its number in `system.conf` or that Hyle has started from this disk. In doubt, files stay in RAM.

- **The driver decides, and not `init` or `files`.** So there is one place that knows the borders, and it is the last one before the disk. A server between `files` and the driver could do it for all kinds of disks, but then the driver would still reach everything.
- **If two disks fit, none is used.** One of them can be a backup of the other, and the first start of `files` would already change it. So `init` looks at all NVMe disks before it uses one. With several disks, the start takes a little longer.
- **Hyle never writes a table,** and has no tool that makes partitions. Linux has good ones.
- **Only the first copy of the table counts,** and only if everything in it is right. Linux also takes the second one, which helps with a damaged disk. Hyle leaves that to the user.
- **A virtio disk needs no mark,** because somebody has made it for this virtual computer.

*Added in M13.*

## 105. The driver for USB is a client of the keyboard server

The obvious way is that a driver offers the service `keyboard`, and the screen server asks every such driver for keys. Hyle turns that around: [`usb`](../spec/usb.md) tells [`keyboard`](../spec/keyboard.md#key) which keys are pressed.

- **A driver that hangs holds up nobody.** A client waits for its server, so `screen` would stop with a broken driver for USB, and all terminals with it. `keyboard` never waits for `usb`.
- **A driver can crash without being missed.** The new one connects to `keyboard`, and nobody else has to notice. If `screen` were the client, it would have to find each new driver.
- **There is one place for layouts,** and one queue for the keys of all keyboards.

The part for keyboards is in `usb` itself, and not in a program of its own. It is small, and a program between the two would cost one more message for each key, and memory and processor time of its own. For sticks that is different, because they need much more code.

**Each controller has a driver of its own,** because a program can have only one device, and because the crash of one does not touch the others. Many computers have two to four controllers.

*Added in M13.*

## 106. Files on a stick come from a program of their own

The file server could read FAT itself, as it reads RedoxFS. Instead, the program [`stick`](../spec/stick.md) does that, and `files` gives it jobs.

- **A stick can come from anywhere.** If a damaged one crashes the program that reads it, only `/usb` is gone. The files in RAM, all open files and the shells depend on `files`, and stay.
- **A stick can be slow, or hang.** `files` serves one request after another, and everybody needs it. So it begins a job, serves others, and answers when the job is finished. On Linux, too, a slow stick holds up only those who use it.
- **There is no `/usb` without a stick.** On Linux, the folder for a stick can exist without the stick. Then a copy lands on the disk, and nobody notices.

This costs one more program with its own memory and share of time, and a copy of all bytes. A stick is much slower than such a copy.

**`usb` only moves bytes,** and does not know what a stick is asked for. So the part that can harm a whole controller stays small, and [the same way](../spec/usb-devices.md) can serve other devices later.

*Added in M13.*

## 107. FAT comes from `lamfat` 0.5.0

[`stick`](../spec/stick.md) uses the library `lamfat`, under [the conditions for libraries of others](#68-a-few-libraries-from-others-only-without-adapters). It is a fork of `fatfs` that is maintained.

| Library | Why, or why not |
|---|---|
| `lamfat` 0.5.0 | Forbids `unsafe` code, works without `std`, and needs only `bitflags` and `log`. It answers with an error where the file system is damaged |
| `fatfs` 0.3.6 | `lamfat` has started from its newer state, which has no release yet. Without `std`, this one needs the library `core_io` as well. Not tried |
| `hadris-fat` 2.2.0 | More than twice as much code, with about 100 lines that have `unsafe`, and more libraries behind it. Not tried |

**Tried before we chose it,** on images from `mkfs.fat`:

- 200 runs with up to 150 random steps each, for FAT12, FAT16 and FAT32 and sectors of 512 and 4,096 bytes. The contents were what a simple model expected, and `fsck.fat` found no mistake.
- 12,000 images with 1 to 12 damaged bytes. None led to a panic or to an endless loop.
- 1,200 power cuts between two writes. Never had more than one file changed that the interrupted steps had not touched. `fsck.fat` always had something to tidy up.

**Not tried:** sticks that Windows has made, and writes that arrive in another order or only in part.

It reads and writes in small pieces, and 4 bytes at a time in its tables. So `stick` keeps sectors in RAM below it, and joins writes that follow each other.

*Added in M13.*

## 108. A stick with /home has a program of its own

[`stick`](../spec/stick.md) could serve `/home` too, because it can already talk to sticks. Instead, [`stick-disk`](../spec/stick-disk.md) does that. Both share the code for the commands.

- **A second stick must not take `/home` away.** `stick` reads whatever somebody plugs in, and may crash on it. `stick-disk` reads only tables of partitions of other sticks, and only at the start.
- **`files` needs no change.** For it, a stick is a disk like any other.
- **A stick that was pulled out does not come back** until the computer restarts. Linux does the same. Another computer can have changed it, and `files` would write its old state over that.
- **All sticks that are there at the start are looked at before one is used,** as with NVMe disks: one can be a backup of the other. So each driver for USB says when it has offered everything. A fixed time would be wrong for slow controllers, and too long for fast ones.
- **`init` waits for that,** but only if no other disk fits, and if Hyle knows which one it looks for. Usually, it takes one or two seconds.

The rules for the partition are [those for all disks](#104-hyle-uses-a-partition-only-if-two-things-say-so).

## 109. The network is one server, with TCP/IP from `smoltcp` 0.14.0

[`net`](../spec/network.md) uses the library `smoltcp`, under [the conditions for libraries of others](#68-a-few-libraries-from-others-only-without-adapters).

| Library | Why, or why not |
|---|---|
| `smoltcp` 0.14.0 | Works without `std`, has no `unsafe` code of its own, and expects of us only what a server for a card does anyway: receiving and sending packets |
| lwIP | Written in C. Every mistake with memory in it could be used from outside |
| Our own | TCP has many special cases that only show between different computers |

**Tried before we chose it,** on Linux, with two of them connected by a queue in RAM and all checks for overflow switched on:

- 100 MiB arrive without a mistake in 0.2 seconds, and 4 MiB arrive with 5 % of the packets lost.
- 226,965 TCP connections in which 30 % of the packets were damaged, half of these with a correct checksum. None led to a panic.
- 303,747 short runs with TCP, DHCP, DNS and `ping`. **One kind of packet led to a panic:** an answer of DHCP with the sender 0.0.0.0. `net` drops it before the library sees it.

**What it does not do for us,** and `net` does itself:

| The library | `net` |
|---|---|
| Uses random numbers for connections that can be worked out after a few | Hands it a new start from [`random`](../spec/random.md) for each connection. The first packet of one from outside goes through a second, short-lived interface of the library, after `net` has checked that somebody listens there and all limits |
| Takes answers for names from everybody who sends from port 5353, and asks a second name server only after 10 seconds | Asks and checks by itself, and uses only the library's functions for the format |
| Begins with the first connection again when the card has no room, so that later ones can starve | Has a queue of its own for packets, and lets the library begin a round only if there is room in it for one packet of each connection |
| Has no queue for connections that wait. Each place would need its own memory, even without anybody there | Makes the memory for a connection only when its first packet comes |
| Has no limit for connections that are only half open, and one limit for all others that also counts when nothing is to be sent | Counts all times itself |

**TCP is in a program and not in the kernel,** unlike in Linux. If somebody takes it over from outside, they get what goes over the network, and no files. `net` also starts again after a crash, but all connections are gone then.

*Added in M14.*

## 110. Permissions for the network are names of services

Opening connections and accepting them are two permissions, and each one is a name: `network` and `network-listen`. A program gets them from the one that starts it, as for every other service. `net` asks the root program with [`may_connect`](../spec/process-server.md#may_connect).

- **Why not at `net` itself,** as `files` does it with folders: `init` and the shells would have to call `net` then. It reads packets from strangers, so it is the server that is most likely to hang one day, and they would hang with it. A crash would also forget the permissions of programs that run already.
- **There is room for more:** a creator could later give a program a list of addresses in addition to the name.
- **On Linux, every program may use the network.** There, a program that shall only sort a file can send it away.
- **`allow` in the shell** says it in the line itself, for one command. A list of trusted files would be forgotten, and somebody could replace a file in it.

*Added in M14.*

## 111. Random numbers come from the processor, checked by one program

[`random`](../spec/random.md) checks the processor's generator, and mixes its numbers with SHA-256 from the library `sha2`. If there is no good source, the network stays off.

- **We trust the maker of the processor.** We do so for everything else that it computes. Linux mixes in the times of interrupts and more. A new source can be added later, and changes nothing for programs.
- **No weak replacement.** Times and counters alone can be guessed. A network that looks safe and is not would be worse than none.

*Added in M14.*

## 112. A change to a file is stored when its answer comes, and requests are larger

A copied file is safe as soon as `cp` ends. Linux writes it a few seconds later, and a program that needs more calls `fsync`. We keep the stricter promise of [the file server](../spec/files.md), and make it cheaper: a program can send 256 KiB in one request instead of 64 KiB.

**Storing was the slowest thing that a user noticed.** Each request that changes something [flushes the disk twice](../design/disk-files.md#what-it-costs), and that takes nearly as long for one byte as for 256 KiB. In a virtual computer on a laptop:

| | 64 KiB | 256 KiB | 512 KiB | 1 MiB |
|---|---|---|---|---|
| `cp` of 10 MiB | 0.92 s | 0.31 s | 0.18 s | 0.13 s |
| The same without waiting for the disk | 0.43 s | 0.15 s | | 0.07 s |
| `cp` of 10 files with 64 bytes | 0.11 s | 0.12 s | 0.15 s | 0.15 s |
| The same without waiting for the disk | 0.06 s | 0.06 s | | 0.08 s |

- **Waiting for the disk is about half of it.** Of the 0.61 s that `cp` saves, 0.28 s would also be saved without waiting, because fewer requests are less work.
- **Why not later, as on Linux:** RedoxFS uses the blocks that one change has freed again in the very next one. If the disk does not store them in order, a power cut can then damage files that nobody has touched. For large files, larger requests also help more than storing later.
- **What stays slow:** many tiny files, with about 12 ms for each. About half of that is waiting for the disk, and one change for several requests could save most of it. It needs an answer to what happens if one of them fails, and an operation such as `fsync`.
- **Why not 512 KiB:** it would save another 0.13 s for 10 MiB, and take a bit more than 4 MiB of RAM.
- **Why not 1 MiB:** it would be faster again, but every computer would have to keep about 13 MiB more RAM free for the buffers and for the work of RedoxFS. Saving 0.2 s for 10 MiB is not worth that yet.
- **Why only 16 programs get the large buffer:** with 64 Pages for all 128 programs, the buffers would take 32 MiB. So they take at most 11 MiB instead of 8. More programs than that rarely use files at the same time, and the others work as before.
- **The price is RAM:** `init` keeps 3 MiB more free for the file server. A computer with a disk, USB and a network card now needs 200 MiB instead of 192. Copying 10 tiny files also takes 125 ms instead of 114.

*Added in M15.*

## 113. Unix programs run on `musl`, and POSIX says what must be true

Programs such as `bash` and `vim` expect a C library and an operating system like Unix. They get `musl` 1.2.6, and below it a layer of ours that turns its calls into requests to Hyle's servers.

- **The standard is POSIX 2024, and not "what `musl` does" or "what Linux does".** [Unix programs](../spec/unix.md) names every difference. So the library can be exchanged later, and no program defines by accident what Hyle does. Extras from Linux come in one by one, each for a program that needs it.
- **What is missing fails.** It never pretends to have worked.
- **This is an exception to [decision 68](#68-a-few-libraries-from-others-only-without-adapters),** which forbids a layer between us and a library. It goes only for Unix programs. No server, and none of our own tools, uses `musl` or the layer.
- **Why not `relibc`,** the C library of Redox in Rust: in a try-out on Linux, `sed` with `s/a/b/` failed with it, and it needs a nightly compiler. With `musl`, both `sed` and "Hello" worked, with few files changed.
- **Why not our own:** it would take far longer, and `musl` has been used for years.

*Decided in M16.*

## 114. The root program copies programs, and all copies share one limit

`fork` makes a second program that is the same as the first one. The root program [does that](../spec/copies.md) with ordinary Untyped memory and Pages. The kernel does not change.

- **A copy has memory of its own at once.** Linux shares it until one of the two writes. That saves time and RAM, but needs a fault for each Page, and a rule for who pays if there is no RAM left at that moment. Here, `fork` fails or everything is there. If `bash` is too slow with it, we measure first.
- **All copies count towards the limit of their original,** which is their pot. If each copy got a part, as our own shell gives parts to its programs, a shell would have to guess how much its commands need. If each got a limit of its own, copying would be a way around the limit.
- **A pot has at most 64 programs,** so one that copies itself without end cannot take the places of all others.
- **Only programs with the permission `copies` can do it,** and never one with a device or a service. A copy has at most what its original has.
- **A program that replaces itself keeps its number.** Streams and permissions depend on it. So the root program must be sure that nothing of the old program is left, and that the mark for untrusted files comes before the new code runs.

*Decided in M16.*

## 115. The library for Unix programs never uses a request that waits

A program has one Thread. If that waits for the answer of a server, it can hear nothing else, and so no signal. So streams got [requests that answer at once](../spec/streams.md), with the error `NotYet`. The library waits only for its one Notification, which stands for streams, signals, ended programs and the alarm alike.

- **`poll` and `select` follow from that,** and so do time limits.
- **The price** is one more request each time when there is nothing to read yet.
- **Programs for Hyle stay as they are.** `read` and `write` that wait are simpler, and enough for them.

*Decided in M16.*

## 116. A signal can end a program at any time, but a handler runs only in the library

A signal that nobody handles [ends the program](../spec/copies.md#signals) at once, also in the middle of a calculation. A handler runs only when the program calls [certain functions](../spec/unix.md#signals).

- **Why:** to interrupt a program between any two instructions, somebody must stop its Thread, change its registers and later put them back. The root program could do that, but it is the hardest part of signals on every system, and few programs need it.
- **The price:** a loop in `bash` that calls no command, such as `while :; do :; done`, may not notice Ctrl+C. Ctrl+\ ends everything.
- **Nothing can be stopped and go on later.** So Ctrl+Z and `fg` do not work.

*Decided in M16.*

## 117. What becomes part of a C program has the MIT licence

Hyle has the GPL, version 3 or later. The layer below `musl` ends up inside of each Unix program. Some of them, such as `vim` and `git`, have licences that may not fit to the GPL 3. So the layer has the MIT licence, and so does what it uses: `abi`, `protocol`, `elf`, and `runtime` without its stand-in for the kernel. The kernel, the root program and the servers keep the GPL, because a program only sends messages to them.

**The reader of ELF files is a crate of its own for this reason.** It was a part of `kcore` before, and `kcore` has the GPL. `elf` uses no other crate, and the kernel uses it as well.

*Decided in M16.*

## 118. Files for Unix programs are in `/usr`, and links never lead out of what a program sees

`vim` and `git` bring hundreds of files. They come with the image, like `/bin`. Only `init` can change them, so [the shell trusts them](../spec/untrusted-programs.md).

- **They have a folder of their own,** so that the small image can leave them out.
- **They are always in RAM,** as `/bin` is. That is simple, and costs RAM.
- **[Symbolic links](../spec/files.md#links) come with them.** A link with a `/` at its start begins at the top folder of the program that uses it. So nobody can put a link into a folder that leads another program, or themselves, to files outside of what it sees.
- **No hard links.** One file with several names would need rules for `/usb`, `/bin` and what `remove` means.

*Decided in M16.*

## 119. Foreign programs are built on Linux, in a box without a network

`cargo xtask unix` gets the source of each program, checks that it is the right one, and builds it with the `gcc` of the computer. [The folder `ports`](https://github.com/JayAndJef/hyle/tree/main/ports) says how.

- **The source is not in the repository.** It is a submodule of git where that can be built as it is, and otherwise an archive with a checksum. Whoever does not want Unix programs downloads nothing.
- **Their build scripts are foreign code that runs on your computer.** So they run in a box made by `bwrap`, which shows them neither the network nor your files. They can only write to two folders in `target/`.
- **Why not Docker:** it needs a service that runs as `root`, and an image with a compiler that somebody must keep up to date. `bwrap` is one small program, and comes with Flatpak on most systems.
- **The price:** the result depends on the version of `gcc` on the computer, so two people can get different files.

*Decided in M16.*
