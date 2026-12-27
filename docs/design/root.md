# Design: the root program

This page says how the root program does what [the memory server](../spec/memory-server.md) and [the process server](../spec/process-server.md) promise.

**Not done:** a second Thread that also serves requests, and giving back RAM that the root program uses for itself.

## Parts

`user/root` has a library and a small program around it.

| Part | Does | Tested |
|---|---|---|
| `frames` | Knows which RAM is free | On the host |
| `memory` | Ranges, PageTables, shares, limits, page faults | On the host |
| `programs` | Programs, services, news about ended programs | On the host |
| `slots` | Which slot holds what | On the host |
| `Machine`, a trait | What changes RAM, device memory and mappings | |
| `ProgramMachine`, a trait | What changes Threads, Endpoints, small objects and connections | |
| `Fake`, for tests | Carries them out on paper, and panics if the kernel would refuse | |
| `Real`, in the program | Carries them out with system calls | In QEMU |

The library has no `unsafe` and makes no system call. It decides, and `Machine` carries it out, like `kcore` and `kernel`. An action of `Machine` cannot fail: the library has checked everything before. If the kernel refuses one all the same, that is a mistake in the root program, and it stops with a message. Only a signal can fail, because a program can take its Notification back at any moment.

`memory` never calls `programs`. A page fault that ends a program is only returned as a result.

## Many programs

There can be up to 4,096 programs, and [one for every 80 Pages](../spec/process-server.md#the-life-of-a-program). So their number is known only at the start.

- **Lists by place** are slices, made with the other notes when the root program starts. What is known about one program takes 17.8 KiB, which is 5.6 % of the RAM. `memory` needs 10.4 KiB of that, `programs` 7.4 KiB, and the loop the rest.
- **Each program has a kept table:** a CapTable of 8 KiB, whose 2 Pages count for the program. It holds what the root program keeps for this one: its Thread, AddressSpace, CapTable, Endpoints, Notification, ports, interrupts, objects and connections. These are 79 of its 127 slots. The own table of the root program needs one slot for each place.
- **Rooms for borrowed Pages** are CapTables of 8 KiB with 127 places. Each needs a slot in the own table, which follows from the number of its block. The table from the kernel has [one slot for each Page of RAM](#slots), rounded down to a power of two, so there is room for one for every 2 Pages. If there are too few slots, the root program leaves some of the RAM unused.
- **No request looks at everything known about all programs.** The numbers of all programs lie in one short list, which can be searched. The services lie in a list that is sorted by their names, and so do the programs that wait for one. Whoever has created, watched or connected to a program is found through links between the programs, and not by looking at all of them.

## Ending a family

[The specification](../spec/process-server.md#how-a-program-ends) promises small steps. `Programs` has two lists of programs that are ending. In `stopping` are those whose own programs may still run. In `cleaning` are those whose own programs are all gone. The function `step` takes the next piece of work:

| Step | Does at most |
|---|---|
| Stop | Looks at 64 programs of one creator, and destroys the Thread of the first one that still has it. That program joins `stopping`, and its kept request gets `Gone` |
| Clean | The next part for one program, as listed under [Ending it](#a-program) |

`stopping` comes first. So all programs of a family are stopped before the first one is cleaned up, from the top down. Nobody can be added behind the last one, because a program without a Thread creates nothing.

**Cleaning goes from the bottom up.** A program that has stopped all its own programs waits until the last of them is gone, and joins `cleaning` only then. It takes the place of that last one, at the front. At the back, a helper outside the family could make it wait behind many small programs at every level. So every program has a creator as long as it is there, and its limit can be given back to that one.

**A program further down can have ended earlier by itself.** It is in a list already then, and its creator waits for it like for the others. So nothing has to know which programs belong to one family.

`offer` uses `step` too, if more than 64 programs wait for the service. Each step answers 64 of them, and that comes before everything else.

**Who calls `step`:** the root program waits for messages, so somebody has to wake it. It has a second Thread, the **cleaner**, which only sends one request again and again. The root program does one step for each, and answers. So this Thread uses no memory but its own stack of 16 KiB, and the two never change the same thing. If there is nothing to do, it keeps the request until there is. The Endpoint serves messages in the order in which they came, so every other request that is waiting gets its turn between two steps.

**The priority of the cleaner** is that of the creator who waits for the memory, and the highest one if there are several. With 63, no program could run until everything was clean. With 0, a busy program could keep the cleaner from ever running. For clients that wait for a service, it is that of the server. Watchers and clients of a program that ends do not count. `work_priority` returns it, and the root program sets it after each message. **This has a price:** the lists are not sorted by priority. So if a creator with a high priority waits, all the work that is left is done at that priority, also what others have caused. The badge of the cleaner is the highest number that a program can have, which no program ever gets.

A program of the same priority that computes, and sends no messages, gets its turn because the cleaner calls `yield` after every 16 steps. The time of the steps themselves counts for the root program.

**If `init` ends,** `end_all` takes all steps at once. Only then does the root program say how `init` has ended, and stop. If it stopped before that, all others would go on, because they do not need the root program to run.

**Stopping** means a wrong instruction, with [the reason in the registers](../spec/kernel-text.md#if-the-first-program-stops). The kernel then shows it on the screen. There is room for 80 characters, which the module `reason` formats without any memory. The serial port gets the whole text before. A kernel with the feature `testing` has the call `debug_exit`, which the root program tries first. It ends QEMU and says whether `init` ended with code 0.

## Between the two modules

`programs` gets every message first. It turns the badge into a place, and gives requests of protocol 1 and page faults to `memory`.

```rust
impl Memory {
    /// Makes the memory of a new program: AddressSpace, stack, CapTable, Thread, objects.
    /// The limit counts for `creator`, which only `init` does not have.
    fn create(&mut self, machine: &mut impl Machine, place: Place, limit: Limit, creator: Option<Place>) -> Result<(), Error>;
    /// Gives a part of the limits of its own programs back to a creator.
    fn count_less(&mut self, creator: Place, pages: u64);
    /// Copies Pages of one program into a new one.
    fn fill(&mut self, machine: &mut impl Machine, target: Place, source: Place, fill: Fill) -> Result<(), Error>;
    /// Carries out a request of protocol 1.
    fn request(&mut self, machine: &mut impl Machine, place: Place, request: Request, others: &impl Others) -> Result<Answer, Error>;
    /// Supplies the Page that a program has tried to use, or says that it may not.
    fn fault(&mut self, machine: &mut impl Machine, place: Place, address: u64, access: Access) -> Outcome;
    /// Takes back up to 256 Pages. The Thread and the objects have been ended before. Returns
    /// whether nothing is left.
    fn end(&mut self, machine: &mut impl Machine, place: Place) -> bool;

    /// How many Pages of RAM belong to nobody.
    fn free_pages(&self) -> u64;
    /// How many Pages count for a program, or 0 if there is none.
    fn used_pages(&self, place: Place) -> u64;
    /// Whether the kernel has given all of this to the root program, as device memory.
    fn has_device_memory(&self, range: DeviceRange) -> bool;
    /// Gives `init` the archive, after `create`.
    fn add_archive(&mut self, machine: &mut impl Machine, place: Place, pages: u32) -> Result<(), Error>;
    /// The frames for the Thread and the objects of a program.
    fn object_frames(&self, place: Place) -> Option<ObjectFrames>;
    /// The frame of a Page that exists already.
    fn page(&self, place: Place, address: u64) -> Option<Frame>;
}
```

`create` chooses the frames for the Thread and the objects, but `programs` makes them. Before `end`, it destroys them with `Machine::clear` on both frames. `end` then only marks the frames as free. The kept table goes last, because the capabilities for everything else lie in it.

`programs` uses these functions through the trait `MemoryServer`. The tests use the real memory server too.

`Others` is a trait with two questions, which only `programs` can answer. Under which place does the program with this number run, if the caller may share something with it? And has `init` permitted the caller to use all of this device memory?

## RAM

**Chunks.** At the start, the root program cuts all RAM into chunks of 16 KiB, each an Untyped. No object of a program is larger. A chunk is in one of four states:

| State | Holds |
|---|---|
| Free | Nothing |
| Whole | One block of 16 KiB: a CapTable with 256 places |
| Halves | Two blocks of 8 KiB: PageTables, AddressSpaces, DeviceSpaces, kept tables, rooms for borrowed Pages |
| Quarters | Four blocks of 4 KiB: Pages, Threads, small objects. For [a device](#ram-for-devices), all four are taken at once |

Halves and quarters are Untypeds made from the chunk. So each block can be taken back alone: `revoke` on its Untyped destroys what was made from it, with every copy. When the last block of a chunk is free, `revoke` on the chunk makes it free again. For a CapTable, which is made from the chunk itself, that is the only step.

**Why nothing is merged beyond 16 KiB:** the kernel clears an Untyped before it uses it again. With larger blocks, it would clear many megabytes at once to give out one Page.

A new block comes from a chunk that is split in the right way already, if there is one, and otherwise from a free chunk. Blocks of 4 KiB are called **frames** and have numbers. Those of a chunk follow each other.

**A Page has its frame from `map` on.** The frame is chosen then, but becomes a Page only at the first use. So there is nothing to count that has been promised and not supplied: free frames are free, and all others belong to somebody.

## Slots

The place of every capability follows from a number, so nobody has to search for a free slot.

| Table | Slot | Holds |
|---|---|---|
| Chunks | 1 + number of the chunk | Its Untyped |
| Blocks | 1 + number of the frame | The Untyped of a block. For halves, that of the first frame |
| Pages | 1 + number of the frame | The Page made from it, or another object |
| Replies | 1 + number of the Reply | One Reply |
| Notes | 1 to the number of their Pages and PageTables | The memory for the notes |
| Devices | 1 + 256 × number of the piece + number of the Page in it | A Page of [device memory](#device-memory) |
| Devices | 16,129 + number of the half | Half of an Untyped of device memory |
| Own CapTable | 8 + number of Untypeds of RAM + number of the Untyped | An Untyped of device memory, where the kernel has put it |
| Own CapTable | 400 to 412 | The tables above, the Endpoint, what the cleaner needs, and slots for one action |
| Own CapTable | 416 + place | The kept table of a program |
| Own CapTable | 416 + number of places + number of the frame ÷ 2 | The room that is made from this block of 8 KiB. A [table with copies](#devices-that-the-kernel-limits) of 16 KiB has the slot of its first block |
| Copies | 1 + 4 × number of the range + number of the Page in it | The second capability of a Page for a device |

The kernel finds a slot only through a table whose capability is in the caller's own CapTable. The capability for the CapTable of a program is in its kept table instead. So the root program copies it to an own slot for a moment when it puts something in there.

**What the root program takes for itself.** Tables have a power of two as their size, so the share depends on the size of the RAM. The numbers are calculated, for a kernel that leaves 97 % of the RAM:

| RAM | Programs | Notes | Tables and Replies | Together |
|---|---|---|---|---|
| 128 MiB | 397 | 6.5 MiB | 5.7 MiB | 10 % |
| 512 MiB | 1,589 | 26 MiB | 20 MiB | 9 % |
| 2 GiB | 4,096 | 70 MiB | 76 MiB | 7 % |

1 MiB of the tables is for device memory, whatever the size of the RAM. That is 3 % of 32 MiB.

There is no smallest size of RAM. If `init` does not fit, the root program says so and stops.

**Borrowed Pages** are those that another program shares. Each mapping needs a capability of its own, which is a copy. They lie in rooms: CapTables of 8 KiB with 127 slots each. A share has at most 256 Pages, so it needs at most 3 of them. The notes about a range say which blocks they are.

When a share ends, the root program clears the frames of these CapTables. That ends all mappings of the range with at most 3 calls, instead of one for each Page. The frames are free from then on. By [the limit](../spec/memory-server.md#map_shared) they still count for the program until its range is gone.

If the owner ends or frees a Page first, clearing the frame of the Page destroys the copies too. So both orders are right.

## Device memory

The kernel gives out device memory in up to 150 Untypeds, with up to 2^47 bytes each. A program wants a few Pages at one certain address. Two rules of the kernel stand in the way: `retype` hands out addresses only in order, and `revoke` takes back all that was made from an Untyped, and never a part.

So the root program works with **pieces** of 1 MiB, which start at multiples of 1 MiB. The module `memory/devices` decides this:

1. A program maps the first Page of a piece. The Untyped with this piece is split into two halves, the right half again, and so on until one half is the piece.
2. This half becomes 256 Pages at once, each with its own slot. The ones that the program wants are mapped.
3. Other ranges in the same piece use its Pages. One bit for each Page says whether it is mapped.
4. When the last Page of the piece is unmapped, `revoke` takes all 256 back. If the other half of the same Untyped is unused too, `revoke` joins both, and so on upwards.

Where the kernel's Untypeds are smaller than 1 MiB, nothing is split. All of those in the piece become Pages together. The piece can then have holes, for which slots stay empty.

**Example:** the screen lies at `0x8000_0000`, in an Untyped of 2 GiB. A program maps its first 256 Pages, and later the next 256.

| | Before | After the first request | After the second | After `unmap` of both |
|---|---|---|---|---|
| Untypeds that are split | 0 | 11, from 2 GiB to 2 MiB | 11 | 0 |
| Pieces | 0 | 1 | 2: the second is the other half of the last 2 MiB | 0 |

**The slots are the limit.** They lie in one CapTable of 1 MiB with 16,383 slots. 63 pieces take 256 each. What is left is enough for 254 halves, so 127 Untypeds can be split at the same time. The first piece in the largest possible Untyped needs 27 of them, and its neighbour none. So 63 pieces in a row always fit, but if all pieces lie far apart, there is room for about five.

A request counts first how many pieces and halves it needs, so that nothing has to be undone. It splits at most 53 Untypeds and makes 512 Pages, for a range that lies in two pieces.

**One capability for each Page is enough,** because each Page is mapped at most once: `init` permits it to one program only, and that one cannot map it twice.

A range of device memory has no frames, and nothing in the tree. It notes the slot of its first Page, and the piece knows its physical address. A page fault there can only be a forbidden access.

## RAM for devices

A disk reads and writes RAM by itself. It knows nothing about the AddressSpace of its driver, and needs an address of its own for a range that lies in one piece. [`device_pages`](../spec/memory-server.md#device_pages) gives a driver such a range. The module `memory/lent` keeps the notes about it.

If the kernel uses an IOMMU, it [limits the device](#devices-that-the-kernel-limits). Otherwise, the device can reach all RAM, and its address is the physical one. The next paragraphs are about both, up to where a device is not limited.

**Each range takes a chunk of its own,** also for a single Page. A chunk is one Untyped of 16 KiB, so its Pages lie next to each other. That is the reason for the limit of 4 Pages. All of them are made and mapped at once, because a device causes no page faults.

**The physical address** follows from the number of the chunk. At the start, the root program cuts each Untyped of RAM into chunks. It notes for each Untyped the number of its first chunk and the address where that one lies. The kernel says where an Untyped begins, but not how much of it is used. So the root program counts that itself, and stops with a message if the last chunk does not end where the Untyped does.

**Without an IOMMU, a device can go on writing after its driver has ended.** So the chunk is not free when the range is gone. A list with 32 entries knows the drivers, each with its number, its device and up to 63 chunks. This is how one goes through its life:

| Step | The range | The chunk | Counts for the driver |
|---|---|---|---|
| `init` calls [`give_device`](../spec/process-server.md#give_device) for program 7 | | | 12 Pages for the device |
| The driver, program 7, asks for 1 Page | Mapped at `0x2000_0000_0000` | Number 500, noted for 7 | Yes |
| It calls `unmap`, or ends | Gone | Still noted for 7, and nobody else gets it | No |
| `init` calls `device_is_off(7)` | | Free | |

The entry stays after the end of the driver, under a number that is never used again. The kernel clears the RAM before its next use, as for all others.

**What this costs:** a range of 1 Page keeps 16 KiB busy, while 4 KiB count for the program. With all 16 entries full, that is nearly 16 MiB. The 12 Pages of `give_device` only count: without an IOMMU, no RAM is needed for them.

**A device can get a new driver before `device_is_off`,** because the program that resets it is a driver too. So two entries can name the same device. `give_device` refuses it only while something is left of the older program. `memory` does not know when the last of that is gone, and asks `programs`.

**`interrupt_message`** needs both parts: `memory` knows which device belongs to the caller, and `programs` knows its interrupts.

### Devices that the kernel limits

With an IOMMU, a device has a [DeviceSpace](../spec/device-spaces.md), as a program has an AddressSpace. It reaches the Pages that are mapped there, and nothing else. `give_device` makes all of this, and it is the reason for the 12 Pages:

| Pages | For |
|---|---|
| 2 | The DeviceSpace |
| 6 | Its three PageTables |
| 4 | A CapTable with 255 slots, for the copies |

Then it connects the device. At first, the device reaches nothing.

**Each Page of a range is mapped twice,** once for the driver and once for the device. A capability allows only one mapping, so the second one needs a copy. Its slot follows from the number of the range.

**The address for the device** is `0x1000_0000` + 16 KiB × the number of the range. A new range gets the lowest number from 0 to 62 that is free. So all of them lie within 1 MiB, and the three PageTables are always enough. The table with the copies is large enough for the same reason: 63 ranges of 4 Pages need 252 slots.

**The RAM is free at once.** `unmap` clears the Pages of the range. This ends both mappings, and when the call returns, the device does not reach them any more. So the chunk is free, and does not count towards the 63 ranges either.

**When the driver ends,** the first step takes the device away, before any of the RAM is free:

1. Connect the device with nothing. From here on, it reaches no RAM.
2. Clear the table with the copies. All mappings for the device disappear with them.
3. Clear the three PageTables, from the lowest level to the highest, and then the DeviceSpace.

The entry of the driver stays until `device_is_off` here too, which then frees nothing and answers 0. So the limit of 32 programs is the same on every computer.

**If the kernel cannot limit a device** although it uses an IOMMU, `give_device` refuses it. The library asks for that before it makes anything. The kernel looks at the device before it looks at the DeviceSpace, so a `connect_device` with an empty slot gives the answer and changes nothing.

## Finding the Page for an address

Each program has a tree that leads from a Page number to a frame. It takes no space of its own, because the notes of a frame hold its key and one fork of the tree. PageTables are in the same tree, with their level in the key. So all of it has a fixed size, whatever programs do: 23 bytes for each frame, together with the notes about chunks.

Each fork compares one bit, and a key has 37. So a lookup takes at most 37 steps, whatever addresses a program chooses, and no program can make those of another one longer. For Pages in a row, it takes about the logarithm of their number.

A borrowed Page has no note. The range says which share it belongs to, the share says where the owner has it, and the owner's note says which frame it is. If the share has ended, a Page that replaces it has a note like any other.

The number of a share is 128 × the place of its owner + its index there + 2^19 × a number that grows. So the root program finds a share without a search. Those that a program could still map are in a list of that program.

The notes of a PageTable also count what lies in it: each Page of a range, used or not, and each PageTable below. At 0 it is taken away.

## A page fault

1. Find the range. If there is none, or it does not allow this access, the program has crashed.
2. If the range is borrowed and its share has ended: a write gets a new frame, if the limit and the free RAM allow it. Everything else is a crash.
3. If the frame is no Page yet, make it one. The kernel has cleared it.
4. Map it, and let the Thread continue.

For the archive, step 3 also copies the contents. The root program maps the new Page and reads the archive, which lies in its own memory.

## The start

1. Make the tables, the Endpoint, the Replies and the Thread of the cleaner, from the largest Untyped with enough room.
2. Make Pages for the notes, and map them. How many it takes follows from the size of the RAM.
3. Cut everything that is left into chunks. The kernel clears each Untyped here, so this takes time by the size of the RAM: about 4 seconds for 512 MiB in a debug build in QEMU, and far less than one second in a release build. Untypeds below 16 KiB are not used.
4. Make `init`, and give it the archive. Its limit is all RAM from the kernel, also what steps 1 and 2 have used. So it always gets `OutOfMemory`, and never `LimitReached` for its Pages.
5. Copy its segments with `fill`, from the archive in its own memory. The last Page of a segment also has what follows in the file, so the root program writes zeros there. Then add empty Pages for the rest of the segment.
6. Start it, and serve.

Before step 4, the library also gets what the boot information says about device memory and about the computer.

Any mistake up to here, such as an archive without `init`, is printed, and the root program stops. Like the runtime, it refuses a file with more than 64 entries in its segment table, because the time for checking a file grows with the square of that number.

**Text** goes to the serial port directly, through the capability for the ports. So it also works in a kernel without the calls for tests. The root program waits a limited time for the port, and what it has not taken by then is lost.

## Copying Pages

For `fill`, the root program maps copies of both Pages at two fixed addresses of its own, copies 4 KiB, and deletes both copies. Only one module does this. A source Page that has never been used is skipped, because the new one is empty too. One of the archive is not empty even then, so the new Page is filled from the archive.

## A program

It has a **place** from 0 to 4,095, and a number that is never used again. Badges hold the number. A list has the number at each place, and it is searched from the start. Its 4,096 entries take 32 KiB.

What it is made of, 80 Pages by [the limit](../spec/memory-server.md#the-limit):

| Part | Blocks |
|---|---|
| Stack | 64 frames |
| Its PageTables | 3 halves |
| CapTable | 1 chunk |
| Kept table | 1 half |
| AddressSpace | 1 half |
| Thread | 1 frame, for both sizes |
| Endpoint and up to 32 objects | 1 frame |

Five halves fill two and a half chunks. So a program needs 84 Pages of free RAM if nobody else uses the other half. This is why `create` can return `OutOfMemory` with 80 to 83 free Pages.

The Endpoint is made with the program, also if it never offers a service. So `offer` cannot fail for lack of an object, and always gives out the same one.

**Capabilities for the program.** The root program keeps a copy of everything that it gives away: its own Endpoint with the program's number, and one for each connection. The ports and interrupts from `init` are kept too: `narrow` makes each of them from the capability for all, which the kernel has given to the root program. What the program gets is a copy of what is kept. `revoke` on the kept one therefore takes back what the program has, and all that it has lent to others.

**Ending it.** The first part happens at once, or when its creator ends. Each of the others is one step, or several if it says so:

1. `revoke` the frame of the Thread, and answer the kept request with `Gone`. From here on, the program does nothing. Then its own programs end in the same way, and their results are forgotten.
2. `revoke` the kept Endpoint of the root program, the kept ports and interrupts, and all connections of the program. Delete its kept Notification.
3. `revoke` the frame with its Endpoint and objects. Waiting clients get `Gone`. Its services are gone.
4. Forget the connections of its clients, 64 in each step.
5. End its shares and those it has borrowed, unmap its device memory, and free all other blocks apart from [those that a device can use](#ram-for-devices), 256 Pages in each step. A Page of a device counts like others here. If the kernel [limits its device](#devices-that-the-kernel-limits), the first step takes that away and does little else. A step also ends after a range that has made a piece disappear, so at most two pieces go in one step. The AddressSpace goes last. After that, `init` can permit others to use the same device memory.
6. Signal those that have watched it, 64 in each step. Then its creator gets the result and the rest of the limit, or a `wait` of the creator is answered. If the creator is ending too, nobody gets the result.

If `init` ends, `is_over` is true at once, and `init_ending` says what the root program has to print. The root program calls `end_all` after each message, which then ends all others.

## What `programs` knows

One list has an entry of 7,600 bytes for each place, and never grows. More than half of that is for the programs that it watches.

| For each program | What follows from it |
|---|---|
| Its creator, its own programs, and their results in the order in which they ended | `wait` takes the first result |
| Up to 16 names, with whether it may connect and offer | `allow` works only before the program runs, so permissions never change afterwards |
| Up to 4 services | They are also in the sorted list of all services |
| Its name for people, if it has one | The name of `init` is `init`, and nothing else follows from a name |
| The number of the share of the processor's time that it uses | It is copied from the creator when the program is made. See [below](#shares-of-the-processors-time) |
| Whether it may look at others | Only `init` can do that at first. `allow_inspect` passes it on, before the program runs |
| Whether it is untrusted | It is copied from the creator, or comes from `mark_untrusted`. See [below](#untrusted-programs) |
| Whether it has ports, and how many other ranges of them | `give_more_ports` puts the next one at this index, and refuses a fourth |
| Up to 4 interrupts in the order of their slots | `give_interrupt` puts the next one at the first index that is free, and refuses one that is there already |
| Up to 8 ranges of device memory that it may use | All programs with such ranges are linked in one list, so that `give_memory` finds out whether a Page belongs to somebody already. Only `init` can make this list longer |
| Up to 32 places of servers | Each is linked with the other connections to the same server, so its clients are found too |
| Up to 256 programs that it watches, or that have ended without its asking | An end moves an entry from one use to the other, so the sum never grows by itself. Each is linked with the others who watch the same program. `unwatch` frees either kind |
| Whether it listens | If a signal fails, it does not any more |
| Which signals it handles, and which of them wait | Two numbers with one bit for each signal. See [below](#pots-copies-and-signals) |
| The first program of its pot, and the next one in it | All programs of a pot are linked in one list, which starts at the first one |
| How far its copy is, or what is to take its place | Only for a program that is being copied or replaced |
| What its kept request waits for | It has only one |

An ended program keeps its place until `wait` has returned its result, but only its number, its creator, its name, and how it has ended. The links of the others lead only to programs that are not gone yet.

**What the kernel says about the computer** comes in through `set_computer`, before the first program: where the screen and the settings of the PCI devices are, how fast the processor's counter runs, and how many Pages of RAM there are. `programs` passes it on to whoever may ask.

**`next_program`** searches the list of all numbers for the lowest one above that in the request. So it needs no order, and nothing has to be kept between two requests. A list of all 4,096 programs takes as many searches of 32 KiB each.

A program that is ending still counts what is left of its memory. That is 0 from the last step of its memory on. Its creator gets the limit back a little later, after all who watch the program have heard of the end. From then on, the program has ended and counts as 80 Pages.

## Shares of the processor's time

The kernel knows 64 [shares](../spec/processor-time.md) by their numbers. `programs/time.rs` decides who has which one, and `ProgramMachine` makes the calls:

| Share | Who uses it |
|---|---|
| 0 | The root program, with the cleaner. It takes this share itself, before it starts the cleaner |
| 1 | `init`, and programs without another share |
| 2 to 63 | Programs that have got one with [`give_share`](../spec/process-server.md#give_share), and all that they start |

**Each program notes its number when it is made.** It is that of its creator, and `give_share` replaces it. Only a new program can get a share, and it has started nobody yet. So the number of a creator never changes afterwards, and nobody has to look for it further up in the family.

**`use_share` comes before `start`,** for every program. Without it, the kernel would give the new Thread the share of whoever calls `start`, which is the root program.

**`set_share` comes only when a number is handed out or taken back,** because it starts the share afresh and takes it from all its Threads. A number is taken back in the step in which the last memory of its program becomes free. Its whole family is stopped by then, because cleaning goes from the bottom up. The share has the amount 0 until it is handed out again.

Example: `shell/1` has crashed, on a computer without a USB controller and without a network card. `init` gives the next one 125 thousandths, and that one starts `spin`.

| Step | Calls | Given in all |
|---|---|---|
| Before | | 795 |
| `init` creates program 30 | None. It has the number 1, like `init` | 795 |
| `init` calls `give_share` for it | `set_share(14, 125)`, because 14 is the lowest free number | 920 |
| `init` lets it begin | `use_share(thread of 30, 14)`, `start` | 920 |
| 30 creates 31 and lets it begin | `use_share(thread of 31, 14)`, `start` | 920 |
| 30 crashes. 31 is stopped and cleaned up, and then 30 | `set_share(14, 0)` | 795 |

## Untrusted programs

[Untrusted programs](../spec/untrusted-programs.md) have a mark in the kernel, at their Thread. `programs` notes who has one, and `ProgramMachine::distrust` sets it. **A Thread gets its mark as soon as it is known that its program is untrusted, and not only when it starts:**

| Who is marked | When |
|---|---|
| A program of an untrusted one | In `create`, right after its Thread is made |
| A program that its creator marks with `mark_untrusted` | When this request comes. Only a new program can be marked |

So `begin` does not have to think of it. If anything fails before `begin`, the Thread has its mark all the same, and never runs. If the kernel refuses `distrust`, the root program stops, as for every action.

**No mark stays at a place.** The end of a program destroys its Thread, and the next one at this place gets a new Thread and a new note. `init` is not marked, because nobody has created it. A program that `init` starts again after a crash is a new one, so it has no mark either.

**`mark_untrusted` never has to look further down in the family,** because only a new program can be marked, and it has created nobody yet.

Whether the kernel can protect others is in the boot information, and `can_protect` returns it. If it cannot, nobody ever has a mark, and `distrust` is never called.

Example: the shell (8) starts `/home/game`, and that starts `ls`.

| Step | Calls to the kernel | Untrusted |
|---|---|---|
| 8 creates program 20 | None about marks | |
| 8 calls `mark_untrusted(20)` | `distrust(thread of 20)` | 20 |
| 8 lets it begin | `use_share`, `start` | 20 |
| 20 creates program 21, for `ls` | `distrust(thread of 21)` | 20 and 21 |
| 20 lets it begin | `use_share`, `start` | 20 and 21 |

## Pots, copies and signals

[Copies and signals](../spec/copies.md) are for Unix programs. The module `programs/copies` has `create_here`, `copy` and `become`, and `programs/signals` has the rest.

**The pot** is the common limit of some programs. Every program has one, and most are alone in theirs, so there is only one rule. The first program of the pot has the limit and the sum. Each program also has its own count, which is taken off the sum when it ends. The first one cannot end before the others, because it has created them, or their creators.

**`copy` does one part for each request,** and the caller asks for the next one. So a large copy never holds up others for longer than 256 Pages take. The first request only makes the program. Each part takes the next Pages in the order of their addresses, makes them in the new program, and copies those that were used already. The address of the next part lies in the notes of the copy, and a request with another one is refused.

**`become` keeps the place, and exchanges what is in it.** The place stands for the program in every list and link. So its creator, its own programs and those that watch it need no change:

| Step | What happens |
|---|---|
| In the request | The Thread of the caller is destroyed. The new program loses its number, and is hidden from all requests |
| 1 | The caller loses its connections, its Endpoint and its objects, as in the steps 2 and 3 of [an end](#a-program) |
| 2, several times | Its ranges go, 256 Pages in each step |
| 3, several times | Those that watched the new program hear that its number is gone |
| 4 | Its stack, tables and AddressSpace go. The notes on the memory of the new program move to the place of the caller, and so does its kept table. The Thread gets the number and the priority of the caller, and starts |

`Machine::move_kept_table` moves one capability, from the slot of one place to that of the other, and with it all that lies in the table. `ProgramMachine::rename_thread` then makes faults arrive with the right number.

**These steps are in the same list as those of an end,** so `cleaning` does both. If the caller ends in between, its replacement ends too, as an ordinary new program that it has created.

**Signals never interrupt a program.** If one arrives that the program does not handle, the root program ends it. Otherwise it sets a bit and signals the Notification, and the program asks with `next_signal`. The kernel knows nothing about this.

**Groups** are only numbers. A list has the group at each place, next to the one of the numbers, so a signal to a group needs one search of 32 KiB. All members are in one pot, so the rest of them are found through its list.

## Between `programs` and the loop

`programs` never names a slot. The loop passes in a badge and a message. If a capability has arrived, `ProgramMachine` finds it where the loop has put it, and it is gone when `handle` returns. What must happen goes out through the trait `Answers`:

| Function | Does |
|---|---|
| `answer(program, message, capability)` | Answers the request that is being handled. `capability` says which one of the root program's own to send along: an Endpoint, an object or a connection |
| `keep(place, program)` | Says that the request that is being handled gets its answer later. The loop notes it for this place |
| `answer_kept(place, program, message, capability)` | Answers a request that was kept earlier. The place saves the loop a search |
| `resume(program)` | Lets the Thread continue whose fault is being handled |

If `handle` returns and the request has no answer yet, the loop keeps it. A fault without `resume` needs nothing, because its Thread is gone. The loop itself answers `NotAllowed` to badges that nobody has given out.

**How `init` starts:** `create_init` makes it, with the archive in its memory. Then its file has to be copied, and `begin_init` starts it. `programs` does not read the archive or ELF files.

## The loop

The root program uses [the loop of the runtime](runtime.md#many-replies) for many Replies: one for each place, one for the cleaner, and one that is always free. It passes every message on as it is, and the library decodes it. It names no Notification, because it waits for nothing else. Faults come through the same Endpoint, with bit 63 in the badge.

## Tests

- **Random requests** go to the library with `Fake`: valid and invalid ones, page faults and ends, from several programs. A simple model says what each answer must be. After each step, the notes must agree with `Fake`: every block belongs to exactly one owner, `usage` is the sum of what a program has, and no program can reach a Page that is not its own or shared with it. Half of the sequences run on a computer with an IOMMU. There, each device must reach exactly the ranges of its driver, at the right addresses, and nobody else may have one of these Pages.
- **At the end of each sequence,** all programs end, and every chunk must be free again.
- **The process server** has a model and random sequences of its own. The real memory server does the work on `Fake`. The model takes over what it says about RAM, and checks everything else. After each step, all amounts together are at most 920, and as much as the living programs with a share have. No two of them have the same number, and each program that runs uses the share of the next one above it that has one, or that of `init`.
- **Families** of random shape end in random order, while requests come between the steps. After each step, all links must fit together. At the end, nothing may be left.
- **The specification,** sentence by sentence, in single tests. One tries every order in which the owner and the borrower of a Page use it, give it back, and end.
- **Copies and signals** have random sequences of their own, for the memory and for the programs. After each step, the sum of a pot must be what its programs have together, and nobody but the copy may have changed.
- **In QEMU,** `user/system-test` takes the place of `init`.
