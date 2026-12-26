# Write your first server

This page leads from an empty folder to a tested server with a client. The server counts: every program has a counter of its own, and can add to it.

You need to know what an [Endpoint, a Reply and a Notification](../spec/messages.md) are, and to have read [the protocol for servers](../spec/protocol.md).

**Not done:** nothing starts your server by itself. Step 6 starts it from `user/system-test`, the test of the root program. To make it a part of locOS, add it to the table in `user/init/src/plan.rs`. [`system.conf`](../spec/settings.md#settings-of-the-system) says how much memory it may use, and how much of the processor's time. All of the time is given away already, so another program has to get less.

**What we copy from:** `user/example` is a complete server with a client, a buffer and tests. This page builds a smaller one in the same form. If something is missing here, look there.

## 1. Write the page

Every protocol has a page in `docs/spec` with its number, its operations and its errors. Write it first, because it is what the client and the tests rely on. Take the next free number from [the table of protocols](../spec/protocol.md#a-request), and add yours there. We take 5.

**`docs/spec/counter.md`**

```markdown
# The counter

The counter server keeps one number for each program. It speaks protocol 5, version 1.

**Not done:** the numbers are gone when the server ends.

| Number | Label | Operation | Request | Answer |
|---|---|---|---|---|
| 0 | `0x5_0000` | `describe` | | The same for every protocol |
| 16 | `0x5_0010` | `add` | Word 1: how much to add | Word 1: the new number of the caller |

Before its first `add`, a program has the number 0.

Errors of `add`, in order: a word that is not used is not 0: `InvalidArgument` with 0. The server has no room for another program: `LimitReached`. The caller has ended: `Gone`. The sum does not fit into 64 bits: `SumTooLarge`, which has the number 100.

**Example:** program 12 calls `add(40)` and gets 40. Then it calls `add(2)` and gets 42. Program 13 calls `add(1)` and gets 1.
```

List the page in `docs/SUMMARY.md`, or `cargo xtask gate docs` refuses it:

```markdown
- [The counter](spec/counter.md)
```

## 2. Write the protocol

The crate `protocol` has one module for each protocol. It turns requests and answers into messages and back, and both sides use it. Add `pub mod counter;` to `crates/protocol/src/lib.rs`.

**`crates/protocol/src/counter.rs`**

```rust,ignore
//! Protocol 5, one number for each program. `docs/spec/counter.md` specifies it.

use core::num::{NonZeroU16, NonZeroU64};

use crate::common::{DESCRIBE, Description, FIRST_OWN};
use crate::error::{Error, ErrorNumber, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(5).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(1).unwrap();

/// The number of [`Request::Add`].
pub const ADD: u16 = FIRST_OWN;

/// The sum does not fit into 64 bits.
pub const SUM_TOO_LARGE: Error = Error::Other(ErrorNumber::new(100).unwrap());

/// Everything that a client can ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Adds to the number of the caller.
    Add {
        /// How much.
        count: u64,
    },
}

/// What the server answers on success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version.
        version: NonZeroU64,
    },
    /// The number is higher now.
    Add {
        /// The new number.
        number: u64,
    },
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, word) = match *self {
            Self::Describe => (DESCRIBE, 0),
            Self::Add { count } => (ADD, count),
        };
        Message::request(NUMBER, operation, [word, 0, 0, 0])
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        // `arguments` refuses words that are not named here, unless they are 0.
        match message.operation(NUMBER)? {
            DESCRIBE => message.arguments().map(|[]| Self::Describe),
            ADD => message.arguments().map(|[count]| Self::Add { count }),
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match *self {
            Self::Describe { version } => Description {
                protocol: NUMBER,
                version,
            }
            .encode(),
            Self::Add { number } => Message::success([number, 0, 0, 0]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Add { .. } => message.results().map(|[number]| Self::Add { number }),
        }
    }
}
```

Check that it compiles:

```sh
cargo check -p protocol
```

## 3. Make the folder

A server is a package in `user` with three parts: a library with the server as a `struct`, tests of it, and the programs. Add `"user/counter"` to `members` in the `Cargo.toml` of the repository.

**`user/counter/Cargo.toml`**

```toml
[package]
name = "counter"
version.workspace = true
edition.workspace = true
license.workspace = true
publish.workspace = true
# Tells the linker how to build a program for locOS.
build = "../runtime/link.rs"

[features]
# For the programs. Without it, there is only the library, and its tests run on any system.
program = ["runtime/program", "runtime/panic-handler"]

[[bin]]
name = "counter-server"
path = "src/bin/server.rs"
required-features = ["program"]
test = false

[[bin]]
name = "counter-client"
path = "src/bin/client.rs"
required-features = ["program"]
test = false

[dependencies]
protocol = { path = "../../crates/protocol" }
runtime = { path = "../runtime" }

[dev-dependencies]
runtime = { path = "../runtime", features = ["stand-in"] }

[lints]
workspace = true
```

## 4. Write the server

The server is a `struct` that makes no system call. It gets a request, and returns an answer or an error. [The loop of the runtime](../design/runtime.md#the-loop) does the rest.

`Clients` keeps something for each client. `find_or_add` asks the root program to say when a new client ends, *before* it keeps anything. `forget_ended` drops what was kept. So a server that uses it cannot fill up with programs that are long gone.

**`user/counter/src/lib.rs`**

```rust,ignore
//! The counter server, as `docs/spec/counter.md` specifies it.
#![no_std]
#![forbid(unsafe_code)]

use protocol::Error;
use protocol::counter::{Answer, Request, SUM_TOO_LARGE, VERSION};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::RootCalls;
use runtime::server::{Call, Context, Outcome, Server};

/// The name under which clients find the server.
pub const SERVICE: &str = "counter";

/// For how many clients there is room.
pub const CLIENTS: usize = 100;

/// The server. `C` is the kernel, or its stand-in in a test.
#[derive(Debug)]
pub struct Counter<C = SystemCalls> {
    /// The number of each client.
    numbers: Clients<u64, CLIENTS, C>,
}

impl<C: RootCalls> Counter<C> {
    /// Every client starts with 0.
    #[must_use]
    pub const fn new(numbers: Clients<u64, CLIENTS, C>) -> Self {
        Self { numbers }
    }
}

impl<C: RootCalls> Server for Counter<C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let answer = match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Add { count } => {
                let number = self.numbers.find_or_add(call.client())?;
                *number = number.checked_add(count).ok_or(SUM_TOO_LARGE)?;
                Answer::Add { number: *number }
            }
        };
        Ok(Outcome::Answer(answer))
    }

    /// The root program signals when a client has ended.
    fn signal(&mut self, _bits: u64, _context: &mut Context<'_, Request>) {
        self.numbers.forget_ended(|_client, _number| {});
    }
}
```

## 5. Test it

The tests run on your computer, without locOS. Two stand-ins take the place of the kernel and of the root program, and the server runs in its real loop.

**`user/counter/tests/server.rs`**

```rust,ignore
//! Tests of the counter server on any system.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use counter::{CLIENTS, Counter};
use protocol::counter::{Answer, Request, SUM_TOO_LARGE};
use protocol::{Error, Failure};
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

/// The number of the server as a program.
const SERVER: u64 = 7;

/// Starts the server as a client of the root program.
fn start(root: &StandIn<RootStandIn>) -> StandIn<Counter<impl RootCalls + '_>> {
    let clients = Clients::new(Root::with_calls(root.client(SERVER)), root.notification());
    StandIn::new(Counter::new(clients.unwrap()))
}

/// The example on the page.
#[test]
fn every_program_has_a_number_of_its_own() {
    let root = StandIn::root();
    let server = start(&root);
    let add = |client, count| server.client(client).ask(Request::Add { count });
    assert_eq!(add(12, 40), Ok(Answer::Add { number: 40 }));
    assert_eq!(add(12, 2), Ok(Answer::Add { number: 42 }));
    assert_eq!(add(13, 1), Ok(Answer::Add { number: 1 }));
}

#[test]
fn a_sum_that_is_too_large_changes_nothing() {
    let root = StandIn::root();
    let server = start(&root);
    let add = |count| server.client(12).ask(Request::Add { count });
    assert_eq!(add(5), Ok(Answer::Add { number: 5 }));
    assert_eq!(add(u64::MAX), Err(Failure::Error(SUM_TOO_LARGE)));
    assert_eq!(add(1), Ok(Answer::Add { number: 6 }));
}

#[test]
fn a_client_that_ends_makes_room() {
    let root = StandIn::root();
    let server = start(&root);
    let add = |client| server.client(client).ask(Request::Add { count: 1 });
    let last = 100 + CLIENTS as u64;
    for client in 100..last {
        assert_eq!(add(client), Ok(Answer::Add { number: 1 }));
    }
    assert_eq!(add(last), Err(Failure::Error(Error::LimitReached)));

    root.end(100);
    server.signal(1);
    assert_eq!(add(last), Ok(Answer::Add { number: 1 }));
    // A request of the old client that arrives late does not bring it back.
    root.end(101);
    server.signal(1);
    assert_eq!(add(101), Err(Failure::Error(Error::Gone)));
}
```

Run them:

```sh
cargo test -p counter
```

## 6. Make programs of it

The first program makes the kernel objects, offers the service, and starts the loop. **`offer` comes last,** because clients can send requests from then on.

**`user/counter/src/bin/server.rs`**

```rust,ignore
//! The program around the counter server. It needs the permission to offer `counter`.
#![no_std]
#![no_main]

use counter::{Counter, SERVICE};
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::main!(main);

/// Serves, and returns 1 if that is not possible any more.
fn main(_argument: u64) -> u64 {
    let failure = serve();
    runtime::println!("ERROR counter-server: {failure:?}");
    1
}

/// Receives requests until it fails. Returns the reason.
fn serve() -> Result<core::convert::Infallible, Failure> {
    let root = Root::new();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let reply = root.make_reply(&mut slots)?;
    let mut server = Counter::new(Clients::new(root, notification)?);
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let slots = Slots {
        endpoint: root.offer(name, &mut slots)?,
        // One is enough for a server that answers every request at once.
        replies: [reply],
        notification: Some(notification),
        // An empty slot, for a server whose requests bring capabilities.
        target: None,
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    Err(Error::Gone.into())
}
```

The client finds the server by name. `connect_later` waits if the server is not there yet, so nobody has to start them in the right order.

**`user/counter/src/bin/client.rs`**

```rust,ignore
//! A client of the counter server. It needs the permission to connect to `counter`, and
//! ends with 0 if the server counts as it should.
#![no_std]
#![no_main]

use counter::SERVICE;
use protocol::counter::{Answer, Request};
use protocol::{Error, Failure, Name};
use runtime::root::Root;
use runtime::slots::FreeSlots;

runtime::main!(main);

/// Counts to 42.
fn main(_argument: u64) -> u64 {
    match count() {
        Ok(Answer::Add { number: 42 }) => 0,
        other => {
            runtime::println!("ERROR counter-client: {other:?}");
            1
        }
    }
}

/// Returns the last answer.
fn count() -> Result<Answer, Failure> {
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let server = Root::new().connect_later(name, &mut FreeSlots::new())?;
    server.ask(&Request::Add { count: 40 })?;
    server.ask(&Request::Add { count: 2 })
}
```

**`println!` goes to [the log server](../spec/log-server.md),** which writes `[7] ERROR …` if the program has the number 7. A program can only print if its creator lets it connect to `log`. Without that, or without a log server, `println!` does nothing. The code that `main` returns reaches the creator in any case.

Compile both:

```sh
RUSTFLAGS="-C relocation-model=static" cargo build -p counter --features program --target x86_64-unknown-linux-gnu
```

The target has the name of Linux, but [nothing of Linux gets in](../design/boot.md).

**To run them,** they must be in [the archive](../spec/archive.md), and the first program has to start them. Until `init` knows them, `user/system-test` can take its place:

1. In `xtask/src/run.rs`, add `"-p"`, `"counter"`, `"--features"` and `"counter/program"` to `PROGRAM_PACKAGES`, and make the number in its type higher by 4.
2. In `xtask/src/qemu.rs`, add `("counter-server", "counter-server")` and the same for `counter-client` to `TEST_FILES`, and make the number in its type higher by 2.
3. Add this function to the `impl Init` in `user/system-test/src/bin/system_test/services.rs`, and call it in `main` with `init.count();`, next to `init.exchange();`:

```rust,ignore
    /// Runs the counter server with a client.
    pub fn count(&self) {
        let file = |name| self.archive.file(name).unwrap();
        // It has a higher priority than the client, and may offer this name.
        let server = self.start_server(file("counter-server"), 0, "counter");
        let services = [(name("counter"), Permission::Connect)];
        let client = self.load(file("counter-client"), LIMIT, HELPER, &services);
        let client = client.unwrap();
        self.root.begin(client.program, client.start, 0).unwrap();
        self.expect(client.program, 0);
        self.stop(server);
        passed!("counter-server and counter-client work");
    }
```

`load` and `start_server` also let the program connect to `log`, so both can print.

4. Boot it with `cargo xtask qemu --os`. Run only one virtual machine at a time. The line of `passed!` starts with `[1]`, because `init` has the number 1.

At the end, run `cargo fmt` and then `cargo xtask check`. It shows whether anything is missing, such as a comment or a page in the list.

## What every new server needs

| What | Where |
|---|---|
| A page with every operation, its errors in order, and an example | `docs/spec`, and a line in `docs/SUMMARY.md` |
| A number | The table in [`docs/spec/protocol.md`](../spec/protocol.md#a-request) |
| A module with its requests and answers | `crates/protocol/src` |
| A folder with the library, its programs and its tests | `user`, and a line in `Cargo.toml` |
| Tests for each operation and each error, and for a client that ends | `tests` in that folder |
| A test in the real system | `user/system-test`, which takes the place of `init` |

## Rules that the compiler does not check

- **Trust nothing that a client sends.** The types refuse words that can never be right. Whether a length fits into the buffer, only the server can say.
- **Check everything before you change anything.** Then an error means that nothing has happened.
- **Have a limit for each client,** and one for all of them. Otherwise one client can use up the memory of the server. `LimitReached` is the answer for both.
- **Copy out of the buffer before you look at it.** The client can change it at any time. `Mapping::read` makes the copy.
- **Answer soon, or keep the request.** While the server works, all other clients wait. `Call::keep` keeps a request for later and needs a second Reply.
- **The priority of a server is higher than that of its clients.**

## Where to go on

| To add | Look at |
|---|---|
| A buffer for more than 32 bytes | `user/example/src/capitals.rs` for the protocol, and `Clients::open_buffer` |
| Two protocols in one server | `Either` in `user/example/src/lib.rs` |
| A device, behind a trait so that tests can take its place | `user/log`: `src/output.rs`, `src/bin/server.rs` and `tests/server.rs` |
| Requests that are answered later | `user/system-test/src/bin/helper/post_server.rs`, and [keeping a request](../design/runtime.md#keeping-a-request) |
| `Vec` and `String` | The feature `heap` of the runtime |
| What the stand-ins can do | [Testing a server](../design/runtime.md#testing-a-server) |
