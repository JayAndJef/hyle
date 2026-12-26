# Design: the runtime

`user/runtime` is the library on which every program is built. It holds the start of a program, the system calls, and the rules of [the protocol for servers](../spec/protocol.md) that are the same for all of them.

[Write your first server](../guide/first-server.md) shows how to use it. This page explains how it works and why.

**Not done:** more than one Thread in a program. The heap never gives memory back to the root program, and searches a list for each allocation.

## Parts

| Module | Does | Tested |
|---|---|---|
| `kernel` | Makes the system calls | In QEMU |
| `client` | Sends a typed request, and returns a typed answer or a failure. Opens the buffer of a server | On the host and in QEMU |
| `root` | Has a function for each request to [the root program](root.md), and starts programs from their files | On the host |
| `slots` | Knows which of the slots 10 to 242 are empty | On the host |
| `links` | Keeps [one connection for each server](#one-link-for-each-server) that a program talks to | On the host |
| `command` | Holds [the streams of a program](#words-and-streams), and has the macros for printing | On the host |
| `streams` | Reads, writes and passes on [streams](../spec/streams.md), for a client | On the host |
| `files`, `terminal` | Have a function for each request to [the file server](../spec/files.md) and to [a terminal](../spec/terminal.md) | |
| `network` | Opens and accepts [connections](../spec/network.md), and [goes on after a crash](#one-link-for-each-server) of `net` | On the host |
| `random` | Gets [numbers that nobody can guess](../spec/random.md) | On the host |
| `log` | [Prints](#printing-to-the-log) through the log server | On the host |
| `clients` | Keeps something for each client of a server, with its buffer, until the client ends | On the host |
| `users` | Knows [who uses which stream](#the-users-of-streams) of a server | On the host |
| `heap` | Is a `GlobalAlloc` on top of `map` | On the host |
| `stack` | Gives a program [a larger stack](#a-larger-stack) | On the host |
| `reserve` | Says whether memory is left, before a server keeps something | On the host |
| `panic` | Prints the reason of a panic, and ends the program with the code 357 | |
| `server` | Has the trait `Server`, and the loop that receives and answers | On the host and in QEMU |
| `calls` | Two small traits: the system calls that `client` and `server` need | |
| `stand_in` | Imitates the kernel and the root program for tests | On the host |
| `buffer` | Copies in and out of shared Pages | On the host |
| `example` | The smallest server with [the protocol of the example server](../spec/example-server.md), for `ktest`. The one to copy is in `user/example` | On the host and in QEMU |

"On the host" means with `cargo test`, on the system where Hyle is compiled.

Unsafe code is only in `kernel`, `buffer`, `heap`, `stack`, `root::memory`, the start code and the functions for bytes, such as `memcpy`. `cargo xtask check` makes sure of that.

## A server is a struct

A server implements the trait `Server` and knows nothing about the kernel:

| Function | Called when | Returns |
|---|---|---|
| `request` | A valid request arrives | An answer, an error, "kept", or "no answer" |
| `signal` | Somebody has signalled the server | Nothing |
| `given_up` | The loop has ended a request that the server had kept | Nothing |
| `fault` | A Thread has caused a fault. Only the root program needs this | Whether the Thread continues |

Only `request` must be written. The others do nothing by default, and `fault` stops the Thread.

`request` gets a `Call`. With it, the server learns who asks, keeps the request, or takes the capability that came with it. In all functions but `given_up`, the server can also answer requests that it has kept before, signal its clients, and delete capabilities. `answer` returns whether the client got the answer. A server that gives something away, such as the bytes of a stream, keeps it if not. `answer_now` does the same for the request that the server handles at the moment, without keeping it before.

**Two protocols on one Endpoint** are one type, `Either<A, B>`. The loop decodes the first one, and tries the second if the first does not know the operation.

## The loop

`Loop::run` repeats two steps:

1. **Receive.** It sends the answer to the last message and waits for the next one, with a Reply that is free. Usually that is one call, `reply_recv`.
2. **Handle.** It checks the badge, ends an older request of the same program, decodes the message and calls the server. What the server returns is stored for the next step 1.

What the loop does so that no server has to:

| Rule | How |
|---|---|
| A program has at most one kept request | Before the new message is even decoded, the older request gets `Gone`, and the server hears of it through `given_up` |
| A fault does not end a kept request | Only badges without bit 63 count for the rule above |
| One Reply is always free | `keep` fails with `LimitReached` if no other Reply is free |
| Strange badges get `NotAllowed` | The server never sees such a message |
| A capability that nobody asked for is deleted | If the server has not taken it by the end of `request`, the loop deletes it before it waits again |
| Every request gets an answer | See the next section |
| The Notification is named in each call | The trait below the loop takes it as an argument of every call that waits |

### Many Replies

A request always gets the first Reply that is free. So those with a kept request are at the front, and the loop remembers how many Replies that are. To find the older request of a program, it looks only at those. This takes time by the number of programs that wait, and not by the number of Replies.

**`LargeLoop`** does the same as `Loop`, but gets its Replies as a slice. The root program uses it, because it knows only at the start how many programs there can be. Everything but the space for the Replies is in one type that both use.

### No answer gets lost

- **The client has disappeared.** `reply` then fails with `NoCaller`, and `reply_recv` does not even report it. Both mean that the Reply is free again.
- **The capability for an answer has disappeared.** `reply` has sent nothing then, so the loop answers with `Gone`. An answer with a capability always takes two calls, `reply` and `recv`. After an error from `reply_recv`, the loop could not tell which of the two parts had failed.
- **The server cannot receive any more.** If `reply_recv` refuses to wait, it has not sent the answer either. The loop sends it with `reply` before it ends.
- **The server says "no answer".** The root program does so if it has ended the Thread that asks. If somebody waits all the same, that one gets `Gone`. Otherwise its Reply would stay in use for ever.

### Keeping a request

`keep` returns a `Kept`, which is used up by answering. It holds the index of the Reply and a count of the requests that were kept with it. If the loop has given up the request, the count or the Reply does not fit any more, and the answer goes nowhere. So a late answer cannot reach the wrong request, even if a server ignores `given_up`.

**Example:** a server has the Replies in the slots 11 and 12.

| Step | What happens | Reply 11 | Reply 12 |
|---|---|---|---|
| 1 | Program 5 sends a request, and the server keeps it | Program 5 | Free |
| 2 | Program 6 sends one that the server wants to keep. No other Reply is free, so it gets `LimitReached` | Program 5 | Free |
| 3 | Program 5 sends another request. The first one gets `Gone`. The server keeps the second one | Free | Program 5 |
| 4 | A signal comes, and the server answers program 5 | Free | Free |

If the server still used the `Kept` from step 1 in step 4, nothing would happen.

## Asking a server

`Connection::ask` turns the errors of `call` into those of the protocol:

| Error of the kernel | The client gets |
|---|---|
| `Cancelled`, `NoReply` | `Gone` |
| `EmptySlot` | `InvalidArgument` with 5, if the slot of the capability to send is empty. Otherwise `Gone` |
| `CannotCopy` | `InvalidArgument` with 5 |
| All others | `NotAllowed`. The program has named a wrong slot, or lacks a right |

No call only looks at a slot. The runtime moves the capability to its own slot instead, which always fails: with `EmptySlot` if there is none, and otherwise with `SlotInUse`.

`Connection::ask_for_capability` names a slot for a capability in the answer. If one arrives that the answer does not name, it is deleted.

## Asking the root program

`Root` has one function for each operation of [the memory server](../spec/memory-server.md) and [the process server](../spec/process-server.md). Most of them send one request. These do more:

| Function | What it adds |
|---|---|
| `map`, `map_at` | More than 256 Pages take several requests. If a later one fails, those before it are undone, the last one first |
| `map` | It lets the root program choose the place of the first piece, and asks for the others right behind it. If something is in the way there, it starts again at a higher address |
| `unmap` | It goes from front to back. Only the first piece can be refused, because a range is split in two only there. So a failure still means that nothing has changed |
| `fill` | More than 64 Pages take several requests. No request undoes a `fill`, so after a failure the new program must be stopped |
| `map_device` | More than 256 Pages take several requests. The first piece can be anywhere, and the others must come right behind it. If one fails, those before it are undone. `unmap_device` gives all of it back |
| `mark_untrusted` | The root program answers `NotFound` if the processor offers no protection, and also if the program is not one of the caller's. Then `wait` tells the two apart: for a new program of the caller, it fails at once with `NotAllowed`. The result is a `MarkError`, with `NoProtection` as an error of its own |
| `make_notification`, `make_reply`, `offer`, `connect` | They take an empty slot from `FreeSlots`, and give it back if the request fails |

**`share` is never split.** Each request gives a share of its own with its own number, and a share cannot be ended alone. So more than 256 Pages are an `InvalidArgument`.

A `Mapping` is what `map` returns: an address, a size and the access. It copies in and out like [the buffer](#the-buffer), and has no destructor. Memory that nobody gives back stays until the program ends. `map_device` returns a `DeviceMapping`, which can only be written. Its `finish` waits until the processor has sent everything that it has collected.

## Starting a program

`Root::start` turns an ELF file into a running program:

1. It checks the whole file, without asking the root program: the rules of [the kernel's own check](boot.md), that every segment lies where `map` allows it, and that all of it fits into the limit.
2. `create` makes the program.
3. `fill` copies the segments. Whole Pages come directly from the file, if they lie at a multiple of 4,096 there, as in an archive. All others go through one Page on the stack, with zeros where the file has nothing.
4. `allow` gives it the services.
5. `begin` starts it.

If a step after `create` fails, the program is stopped and its result fetched. So nothing is left of it. `Root::load` leaves out the last step, for a program that has to be told its own number, or gets [a start page](../spec/start-page.md). `Root::give_words` writes that page directly behind the last segment. It sends one Page after the other from the stack, so it needs no heap.

**A file may have 64 entries in its segment table.** The check compares each segment with all others. A file of 4 MB can have 65,535 entries, which would be over two billion comparisons.

The check is `kcore::elf`, which the kernel uses for the first program. So every program that starts others contains a part of `kcore`.

## Slots with a purpose

Some slots never come from `FreeSlots`, because more than one part of a program has to know them:

| Slot | Kept for |
|---|---|
| 1 | The root program |
| 2 | [The ports](../spec/process-server.md#give_ports) |
| 3 to 6 | [The interrupts](../spec/process-server.md#give_interrupt), in the order in which `init` has given them |
| 7 to 9 | [More ports](../spec/process-server.md#give_more_ports), in the order in which `init` has given them |
| 243 to 254 | The servers in `Links` |
| 255 | The log server |

## One link for each server

A program can have only one connection to a server, because a second `connect` ends the first. But several parts of a program can need the same server: `cat a > b` reads from `files` and prints there too. So `Links` has one `Link` for each name of a service, at most 12, and everybody asks there.

- **A `Link` connects at its first request.** So a program can hold links to servers that do not run.
- **It connects again** if the server has ended and there is a new one, but only as long as it has no buffer. With a buffer, the program probably has streams there, and the new server knows nothing of them. Every request then returns `Gone`. A program that outlives its servers, such as `init`, gives up the link with `Links::reset`. `Link::connect_again` tells whether an error such as `NotFound` came from the server or from the root program.
- **`Network` goes on with the next server,** also with a buffer. It gives the old buffer back, and every `Stream` and `Listener` that it returns remembers the number of its server. If the link leads to another one now, their requests fail with `Gone` and are not sent. The new server gives out the same small numbers again, so an old one would mean another connection there. A buffer from `Link::buffer` cannot be given back, because somebody has a reference to it. So this works only if nobody has called that.
- **The buffer is the same for all users of the link.** So nobody may rely on its contents after another request. `Files::list` copies the names out before it returns them, because printing them can use the same buffer.

## Words and streams

`runtime::command!(main)` makes the start of a program that expects [a start page](../spec/start-page.md). It checks the page, and passes a `Command` and the words to `main`. If the page is wrong, the program ends with 102.

A `Command` has the root program, the links and the three streams. The parts of a tool get it as an argument, so that tests can run them with a stand-in. The macros cannot get an argument, so the start code also puts it into a `static`:

| | Program with a start page | Every other program |
|---|---|---|
| `print!`, `println!` | `stdout`, or the log if it has none | The log |
| `eprint!`, `eprintln!`, a panic | `stderr`, or the log if it has none | The log |

A `Writer` collects up to 512 bytes for one `write`, and sends the rest when it is dropped. After an error, it sends nothing more. The macros ignore that error. `finish` returns it, for a tool that has to tell whether all its output has arrived.

**Example:** a tool prints 1,300 bytes in pieces of 100 bytes.

| Pieces | What the `Writer` does |
|---|---|
| 1 to 5 | Collects 500 bytes |
| 6 | It does not fit any more. So the 500 bytes are sent, and the piece is collected |
| 7 to 10 | Has 500 bytes again |
| 11 to 13 | Sends them, and then has 300 |
| | Sends those when it is dropped |

## Printing to the log

The log is where text goes that has no stream. Printing works anywhere in a program, also in the panic handler, so it cannot ask for a list of empty slots. That is why the capability of [the log server](../spec/log-server.md) has a slot of its own.

`Log` remembers nothing. It sends each piece of text with the capability in slot 255, and only if that fails with `Gone`, it connects and tries once more:

| Situation | What happens |
|---|---|
| The first `println!` | Slot 255 is empty. `connect` fills it |
| The log server has ended, and there is a new one | The same |
| There is no log server | `connect` fails with `NotFound`. The rest of this line is lost |
| The program may not connect to `log` | `connect` fails with `NotAllowed`. The rest of this line is lost |
| The program is the log server | The same, because no program may connect to itself |

**It never waits for a server.** It uses `connect` and not `connect_later`. Otherwise a program that starts before the log server would stop at its first line, also if it is needed to start that server.

**If the log server ends and starts again, a line can be damaged.** Printing does not know how far the old server had come:

- **It can be cut.** If a line takes several requests, its first part may have gone to the old server, which took it along. The new one then prints only the rest.
- **It can appear twice.** If the old server ended after it had written the line and before it answered, the program gets `Gone`, and sends the text again to the new one.

A `Printer` collects up to 32 characters for one request. It sends them earlier at the end of a line, or when it is dropped. After an error, it sends nothing more.

**Example:** `println!("the answer is {}", 42)` is the first line of program 7.

| Step | Request | Answer |
|---|---|---|
| 1 | `write("the answer is 42\n")` through slot 255 | None: the slot is empty, which the runtime turns into `Gone` |
| 2 | `connect("log")`, with slot 255 for the capability | 2, the number of the log server |
| 3 | `write("the answer is 42\n")` through slot 255 | Success, and `[7] the answer is 42` is on the serial port |

**A panic** prints its reason in the same way, and ends the program with 357. If printing the reason panics too, the handler does not print again, but ends the program at once.

## What a server keeps for its clients

`Clients<T, PLACES>` holds a `T` for each client, for at most `PLACES` clients. It follows [the rules about ended clients](../spec/protocol.md#when-somebody-ends), so that a server cannot forget one of them:

| Step | What happens |
|---|---|
| `new` | It calls `listen` with the Notification of the server |
| `find_or_add` for a new client | If no place is free: `LimitReached`. Then it calls `watch`. If the client has ended, that fails, and the answer is `Gone`. Only then does it keep something |
| `open_buffer` | It does the same, then maps Pages and shares them with this client. Asking again returns the same number |
| `buffer` | It returns the buffer of this client, or `NotAllowed` if there is none |
| `forget` | It frees the place of a client that still runs, and does not want to hear of its end any more. A client with a buffer keeps its place |
| `forget_ended`, after each signal | It asks `next_gone` until nobody is left. For each one, it hands out what was kept, and unmaps the buffer |

Every client gets new Pages, which are full of zeros. So no client sees what another one has written.

## The users of streams

`Users<V>` follows [the rules for streams](../spec/streams.md#numbers-and-users) for a server that has some: who uses which one, whom somebody has admitted, and when a stream ends. It sends nothing itself, so its random test compares it with the rules in their simplest form. The functions are not called `admit`, because [a check](../style.md#assumptions) looks for that word: proof tools use it for what they accept without a proof.

| Function | When the server calls it |
|---|---|
| `arrive` | For every request, before the server looks at it. If an admission waits for this client, it asks the root program who has created the client, and carries out only what the creator has said |
| `add`, `close`, `let_in`, `take_back` | For the requests `open`, `close`, `admit` and `take_back` |
| `let_into` | For an admission of the server's own, such as that to a folder. `V` holds it |
| `forget` | For each client that has ended |

Every function that can end a stream gets a closure. It is called once with the number of each stream that has no users any more, so that the server can throw it away.

## The heap

`Heap` keeps a list of free blocks, sorted by address. The list lies in the free blocks themselves. All sizes are multiples of 16 bytes.

1. **An allocation** takes the first block that is large enough. What is left of it before and after stays in the list.
2. **If there is none,** the heap asks for more Pages: at least 16, so that it does not ask for every small thing. If the root program refuses that, the heap asks for no more than it needs. If that fails too, it returns null.
3. **Freeing** puts the block back, and joins it with its neighbours if they are free too.

**Example:** a new heap gets a request for 100 bytes. It maps 16 Pages, which are 65,536 bytes, and hands out the first 112. One block of 65,424 bytes is left. After the 112 bytes are freed, there is one block of 65,536 bytes again.

A program puts it to use with the feature `heap` of the runtime, and `extern crate alloc`. The `static` for it is in the runtime. Cargo joins the features of all packages that it builds in one call, so a program can get the heap without asking for it. A heap that nobody uses maps nothing.

Tests give the heap memory of their own, through the trait `PageSource`.

## A larger stack

The root program gives each program 256 KiB of stack. Every program pays for that, so it is no more. A program that needs more calls `with_stack(root, pages, run)`. It maps new memory at the end of all addresses for `map`, and calls `run` with that as the stack. When `run` returns, the old stack is back.

The root program looks for free addresses from the other end. So below the new stack is nothing, unless the program itself has mapped something there. Using too much stack then ends the program, as with the usual one.

**Example:** `files` with a disk uses 1 MiB, because RedoxFS keeps whole blocks of 4 KiB in local variables. In a debug build, it needs up to 320 KiB.

## Testing a server

The stand-in runs the server in the real loop. Only the trait `ServerCalls` below it is different: it keeps lists of messages and Replies instead of calling the kernel. If no message is left, it returns the error `Cancelled`, and the loop ends until the test sends something else. So everything happens in one Thread, and in the same order each time.

```rust,ignore
#[test]
fn a_program_finds_its_number_again() {
    let stand_in = StandIn::new(ExampleServer::<4>::new());
    let client = stand_in.client(12);
    let name = Name::new("answer").unwrap();
    assert_eq!(client.ask(Request::Remember { name, number: 42 }), Ok(Answer::Remember));
    assert_eq!(client.ask(Request::Recall { name }), Ok(Answer::Recall { number: 42 }));
}
```

| To test | Use |
|---|---|
| A request that is answered later | `client.begin(request)`. Its `result()` is `None` while the client waits |
| Signals for the server | `stand_in.signal(bits)` |
| Capabilities | `stand_in.notification()` and `stand_in.capability()` return a number that goes into a request. `signals` and `held` say what the server does with it |
| A client that ends | `client.end()` |
| A client that takes its Notification back | `stand_in.revoke(notification)` |
| Faults | `stand_in.fault(fault)` |
| Messages that no correct client sends | `stand_in.message(badge, message)` |
| Few Replies | `StandIn::<_, 2>::with_replies(server)` |
| The root program | `StandIn::root()`. `Root::with_calls(root.client(7))` is what program 7 has in slot 1 |
| A program that ends | `root.end(number)`, and then `server.signal(1)` for the server that has asked to be told |
| A request to the root program that fails | `root.server().refuse_after(count, error)` |
| What the root program was asked | `root.server().requests()` |
| Which programs a server watches | `root.server().watched(number)` |
| Who has created a program, for a server that asks | `root.server().set_creator(program, creator)` |
| A processor without protection from untrusted programs | `root.server().lack_protection()` |
| A program that talks to several servers | `Network` |

`user/example/tests/server.rs` has a complete example. `user/log/tests/server.rs` shows how to test a server that drives a device: the device is behind a trait.

**A `Network`** joins the stand-in of the root program with those of other servers. `network.add(7, name, &server)` lets program 7 offer a service. `network.root(12)` is what program 12 has in slot 1: it can connect to `name`, and its requests then reach that server. `network.end(7)` ends a program, and all servers hear of it. A client that waits for a second one cannot be tested this way, because everything happens in one Thread.

**The stand-in for the root program is not the root program.** It gives out memory, shares it, takes limits out of those of the creator, and tells who has ended and in which order, as the pages say. Whoever still waits when it is stopped gets `Gone`. But it knows only the permissions that `init` alone has, `inspect`, those for device memory, and the names of programs that a test has limited with `allow_only`. It counts no PageTables, services or connections. A program that nobody has created has a limit of 3,000 Pages, may look at others, and may map all device memory. That memory is ordinary memory in the test. A family ends at once, and not in steps.

**What it cannot show:** priorities, rights, messages that wait while the server works, and whether the system calls are right. `ktest` tests the last one with a real server.

## Writing a program

A server consists of a library with the `struct`, and a small program that makes its objects and calls `Loop::run`. The `Cargo.toml` of a program needs:

- `build = "../runtime/link.rs"`, which passes on the linker script. A library cannot do that for the programs that use it.
- The features `program` and `panic-handler` of the runtime, for the functions for bytes and the end after a panic. On the host, both would exist twice. So a package with both parts gives its program `required-features`, and `cargo test` leaves it out.
- For the tests, the feature `stand-in` under `[dev-dependencies]`.

The program itself has one of three macros, which make the first instruction:

| Macro | For | `main` gets | When `main` returns |
|---|---|---|---|
| `runtime::main!(main)` | Every program that the root program starts | The argument of `begin` | The program ends, with the number that it returns as its code |
| `runtime::command!(main)` | A program with [a start page](../spec/start-page.md), such as a tool | A `Command` and the words | The same |
| `runtime::program!(main)` | The first program after the kernel, which is the root program or `ktest` | The boot information | It never returns |

The first program also needs a `#[panic_handler]` of its own, because it has nobody to ask for `exit`. Cargo joins the features of all packages that it builds in one call. So `ktest` or the root program must not be built in one call with programs that use the feature `panic-handler`.

**Unwinding:** the library `alloc` comes compiled, and names the function `_Unwind_Resume`. Our programs abort instead and never call it. The linker script gives it the address 0, where nothing can be executed.

## The buffer

`Buffer` never gives out a reference, because Rust assumes that memory behind a reference does not change on its own. It copies with one instruction, `rep movsb`, which the compiler cannot repeat or leave out. The copy can hold a mixture of old and new bytes if the other side writes at the same time. But it does not change afterwards, so a check of the copy stays true.
