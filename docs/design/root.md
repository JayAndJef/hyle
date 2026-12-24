# Design: the root program

This page says how the root program does what [the memory server](../spec/memory-server.md) and [the process server](../spec/process-server.md) promise.

**Not done:** more than one Thread in the root program, and giving back RAM that the root program uses for itself.

## Parts

`user/root` has a library and a small program around it.

| Part | Does | Tested |
|---|---|---|
| `frames` | Knows which RAM is free | On the host |
| `memory` | Ranges, PageTables, shares, limits, page faults | On the host |
| `programs` | Programs, services, news about ended programs | On the host |
| `Machine`, a trait | What changes RAM and mappings | |
| `ProgramMachine`, a trait | What changes Threads, Endpoints, small objects and connections | |
| `Fake`, for tests | Carries them out on paper, and panics if the kernel would refuse | |
| `Real`, in the program | Carries them out with system calls | In QEMU |

The library has no `unsafe` and makes no system call. It decides, and `Machine` carries it out, like `kcore` and `kernel`. An action of `Machine` cannot fail: the library has checked everything before. If the kernel refuses one all the same, that is a mistake in the root program, and it stops with a message. Only a signal can fail, because a program can take its Notification back at any moment.

`memory` never calls `programs`. A page fault that ends a program is only returned as a result.

## Many programs

There can be up to 4,096 programs, and [one for every 80 Pages](../spec/process-server.md#the-life-of-a-program). So their number is known only at the start.

- **Lists by place** are slices, made with the other notes when the root program starts. What is known about one program takes about 12 KiB, which is 4 % of the RAM.
- **Each program has a kept table:** a CapTable of 8 KiB, whose 2 Pages count for the program. It holds what the root program keeps for this one: its Thread, AddressSpace, CapTable, Endpoints, Notification, ports, objects and connections. The own table of the root program needs one slot for each place.
- **Rooms for borrowed Pages** are CapTables of 8 KiB with 127 places. Each needs a slot in the own table, which follows from the number of its block. The kernel's table has about one slot for each Page of RAM, so there is room for one for every 2 Pages. The root program checks that at the start.
- **No request looks at everything known about all programs.** The numbers of all programs lie in one short list, which can be searched. Whoever has created, watched or connected to a program is found through links between the programs, and not by looking at all of them.

## Ending a family

[The specification](../spec/process-server.md#how-a-program-ends) promises small steps. `Programs` has a list of the programs that still have to be stopped, and one of those that have to be cleaned up. The function `step` takes the next piece of work:

| Step | Does at most |
|---|---|
| Stop | Destroys one Thread, and adds the children of the program to the first list |
| Clean | One of these for one program: take back its capabilities, end its Endpoint, tell 64 watchers, or free 256 Pages |

All programs of a family are stopped before the first one is cleaned up. The order in the first list is from the top down. Nobody can be added behind the last one, because a program without a Thread creates nothing.

`offer` uses `step` too, if more than 64 programs wait for the service.

**Who calls `step`:** the root program waits for messages, so somebody has to wake it. It has a second Thread, the **cleaner**, which only sends one request again and again. The root program does one step for each, and answers. If there is nothing to do, it keeps the request until there is. The Endpoint serves messages in the order in which they came, so every other request that is waiting gets its turn between two steps.

**The priority of the cleaner** is that of the creator who waits for the memory, and the highest one if there are several. With 63, no program could run until everything was clean. With 0, a busy program could keep the cleaner from ever running. The badge of the cleaner is the highest number that a program can have, which no program ever gets.

If `init` ends, the root program does not clean up. It says how `init` has ended, and stops.

## Between the two modules

`programs` gets every message first. It turns the badge into a place, and gives requests of protocol 1 and page faults to `memory`.

```rust
impl Memory {
    /// Makes the memory of a new program: AddressSpace, stack, CapTable, Thread, objects.
    fn create(&mut self, machine: &mut impl Machine, place: Place, limit: Limit) -> Result<(), Error>;
    /// Copies Pages of one program into a new one.
    fn fill(&mut self, machine: &mut impl Machine, target: Place, source: Place, fill: Fill) -> Result<(), Error>;
    /// Carries out a request of protocol 1.
    fn request(&mut self, machine: &mut impl Machine, place: Place, request: Request, others: &impl Others) -> Result<Answer, Error>;
    /// Supplies the Page that a program has tried to use, or says that it may not.
    fn fault(&mut self, machine: &mut impl Machine, place: Place, address: u64, access: Access) -> Outcome;
    /// Takes back everything but the Thread and the objects, which `programs` has ended before.
    fn end(&mut self, machine: &mut impl Machine, place: Place);

    /// How many Pages of RAM belong to nobody.
    fn free_pages(&self) -> u64;
    /// Gives `init` the archive, after `create`.
    fn add_archive(&mut self, machine: &mut impl Machine, place: Place, pages: u32) -> Result<(), Error>;
    /// The frames for the Thread and the objects of a program.
    fn object_frames(&self, place: Place) -> Option<ObjectFrames>;
    /// The frame of a Page that exists already.
    fn page(&self, place: Place, address: u64) -> Option<Frame>;
}
```

`create` chooses the frames for the Thread and the objects, but `programs` makes them. Before `end`, it destroys them with `Machine::clear` on both frames. `end` then only marks the frames as free.

`programs` uses these functions through the trait `MemoryServer`, which also has a version on paper for its tests.

`Others` is a trait with one question, which only `programs` can answer: under which place does the program with this number run, if the caller may share something with it?

## RAM

**Chunks.** At the start, the root program cuts all RAM into chunks of 16 KiB, each an Untyped. No object of a program is larger. A chunk is in one of four states:

| State | Holds |
|---|---|
| Free | Nothing |
| Whole | One block of 16 KiB: a CapTable with 256 places |
| Halves | Two blocks of 8 KiB: PageTables and AddressSpaces |
| Quarters | Four blocks of 4 KiB: Pages, Threads, small objects |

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
| Own CapTable | Fixed ranges for each of the 128 places for programs | Thread, AddressSpace, CapTable, Endpoints, objects, connections, slots for borrowed Pages |

The first three tables are made at the start, from the largest Untyped. With the notes about each frame, they take about 5 % of the RAM. The root program needs a CapTable of its own with 32,768 slots, which it has from 128 MiB of RAM on. With less, it says so and stops.

**Borrowed Pages** are those that another program shares. Each mapping needs a capability of its own, which is a copy. They lie in CapTables of 4 KiB with 63 places each. A share has at most 256 Pages, so it needs at most 5 of them. A program can borrow 32 ranges, so 160 slots for each program are enough for these tables.

When a share ends, the root program clears the frames of these CapTables. That ends all mappings of the range with at most 5 calls, instead of one for each Page. The frames are free from then on. By [the limit](../spec/memory-server.md#map_shared) they still count for the program until its range is gone.

If the owner ends or frees a Page first, clearing the frame of the Page destroys the copies too. So both orders are right.

## Finding the Page for an address

One hash table for all programs leads from a program and a Page number to a frame. It has a place for each frame, and the notes of a frame hold its key and the next one in the same place. PageTables are in the same table, with their level in the key. So all of it has a fixed size, whatever programs do: 23 bytes for each frame, together with the notes about chunks. What the root program knows about the programs takes 1.2 MiB more, on every computer.

Pages in a row are in places in a row. So each range adds at most one Page and three PageTables to a place, and a lookup never takes time by the number of Pages. A program that chooses its addresses badly on purpose can make one take 520 steps longer.

A borrowed Page has no note. The range says which share it belongs to, the share says where the owner has it, and the owner's note says which frame it is. If the share has ended, a Page that replaces it has a note like any other.

The number of a share is the place of its owner + 128 × a number that grows. So the root program finds the owner without a search, and looks only at the shares of that program.

The notes of a PageTable also count what lies in it: each Page of a range, used or not, and each PageTable below. At 0 it is taken away.

## A page fault

1. Find the range. If there is none, or it does not allow this access, the program has crashed.
2. If the range is borrowed and its share has ended: a write gets a new frame, if the limit and the free RAM allow it. Everything else is a crash.
3. If the frame is no Page yet, make it one. The kernel has cleared it.
4. Map it, and let the Thread continue.

For the archive, step 3 also copies the contents. The root program maps the new Page and reads the archive, which lies in its own memory.

## The start

1. Make the three large tables, the Endpoint and the Replies, from the largest Untyped with enough room.
2. Make Pages for the notes, and map them. How many it takes follows from the size of the RAM.
3. Cut everything that is left into chunks. The kernel clears each Untyped here, so this takes time by the size of the RAM: about 4 seconds for 512 MiB in a debug build in QEMU, and far less than one second in a release build. Untypeds below 16 KiB are not used.
4. Make `init`, and give it the archive. Its limit is all RAM from the kernel, also what steps 1 and 2 have used. So it always gets `OutOfMemory`, and never `LimitReached` for its Pages.
5. Copy its segments with `fill`, from the archive in its own memory. The last Page of a segment also has what follows in the file, so the root program writes zeros there. Then add empty Pages for the rest of the segment.
6. Start it, and serve.

Any mistake up to here, such as an archive without `init`, is printed, and the root program stops.

**Text** goes to the serial port directly, through the capability for the ports. So it also works in a kernel without the calls for tests. The root program waits a limited time for the port, and what it has not taken by then is lost.

## Copying Pages

For `fill`, the root program maps copies of both Pages at two fixed addresses of its own, copies 4 KiB, and deletes both copies. Only one module does this. A source Page that has never been used is skipped, because the new one is empty too. One of the archive is not empty even then, so the new Page is filled from the archive.

## A program

It has a **place** from 0 to 127, and a number that is never used again. Badges hold the number. A table leads from the number to the place, which is searched from the start: 128 comparisons are cheap.

What it is made of, 80 Pages by [the limit](../spec/memory-server.md#the-limit):

| Part | Blocks |
|---|---|
| Stack | 64 frames |
| Its PageTables | 3 halves |
| CapTable | 1 chunk |
| AddressSpace | 1 half |
| Thread | 1 frame, for both sizes |
| Endpoint and up to 32 objects | 1 frame |

The last 2 Pages stand for the slots in the root program's own table.

The Endpoint is made with the program, also if it never offers a service. So `offer` cannot fail for lack of an object, and always gives out the same one.

**Capabilities for the program.** The root program keeps a copy of everything that it gives away: its own Endpoint with the program's number, and one for each connection. What the program gets is a copy of this copy. `revoke` on the kept one therefore takes back what the program has, and all that it has lent to others.

**Ending it,** in this order:

1. `revoke` the frame of the Thread. From here on, the program does nothing.
2. `revoke` the kept Endpoint of the root program, and all connections of the program. Delete its kept Notification.
3. `revoke` the frame with its Endpoint and objects. Waiting clients get `Gone`.
4. End its shares and those it has borrowed. Free all other blocks.
5. Answer its kept request with `Gone`.
6. Remove its new programs in the same way, and give the others to `init`.
7. Tell those that have watched it, and then answer a `wait` of its creator or of `init`.

If `init` ends, steps 1 to 5 run for every program, and nobody is told. `is_over` then says that the loop can stop, and `init_ending` what the root program has to print.

## What `programs` knows

One list has an entry for each place. It takes about 230 KiB and never grows.

| For each program | What follows from it |
|---|---|
| Up to 16 names, with whether it may connect and offer | `allow` works only before the program runs, so permissions never change afterwards |
| Up to 4 services | The server of a name is found by looking at all places |
| Up to 32 places of servers | The clients of a server are found in the same way |
| Which places it watches, and up to 128 numbers that it has not asked for | An end moves a program from the first list to the second, so the sum never grows by itself |
| Whether it listens | If a signal fails, it does not any more |
| What its kept request waits for | It has only one |

An ended program keeps its place, but only its number, its creator, how it has ended, and the order of the ends. The lists of the others name places only of programs that run.

## Between `programs` and the loop

`programs` never names a slot. The loop passes in a badge and a message. If a capability has arrived, `ProgramMachine` finds it where the loop has put it, and it is gone when `handle` returns. What must happen goes out through the trait `Answers`:

| Function | Does |
|---|---|
| `answer(program, message, capability)` | Answers the one request of this program, which can also be a kept one. `capability` says which one of the root program's own to send along: an Endpoint, an object or a connection |
| `resume(program)` | Lets the Thread continue whose fault is being handled |

If `handle` returns and the request has no answer yet, the loop keeps it. A fault without `resume` needs nothing, because its Thread is gone. The loop itself answers `NotAllowed` to badges that nobody has given out.

**How `init` starts:** `create_init` makes it, with the archive in its memory. Then its file has to be copied, and `begin_init` starts it. `programs` does not read the archive or ELF files.

## The loop

The root program uses the loop of the runtime, with 129 Replies: one for each program, and one that is always free. It passes every message on as it is, and the library decodes it. It names no Notification, because it waits for nothing else. Faults come through the same Endpoint, with bit 63 in the badge.

## Tests

- **Random requests** go to the library with `Fake`: valid and invalid ones, page faults and ends, from several programs. A simple model says what each answer must be. After each step, the notes must agree with `Fake`: every block belongs to exactly one owner, `usage` is the sum of what a program has, and no program can reach a Page that is not its own or shared with it.
- **At the end of each sequence,** all programs end, and every chunk must be free again.
- **The process server** has a model and random sequences of its own. Most run with a memory server on paper. In others the real one does the work on `Fake`, with 1 to 4 MiB of RAM. There, the model takes over what it says about RAM, and checks everything else.
- **The specification,** sentence by sentence, in single tests. One tries every order in which the owner and the borrower of a Page use it, give it back, and end.
- **In QEMU,** `init` is a test program.
