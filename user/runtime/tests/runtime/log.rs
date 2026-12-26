//! Printing: how text is split, and what happens without a log server.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;

use abi::SlotName;
use protocol::log::{Answer, Request, VERSION};
use protocol::programs::{self, ROOT_SLOT};
use protocol::{Error, Failure, Message, Name, TypedRequest};
use runtime::calls::{ClientCalls, SlotCalls};
use runtime::kernel::Received;
use runtime::log::{LOG_SLOT, Log, Printer};
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

/// The number of the program that prints.
const PROGRAM: u64 = 12;

/// The number of the log server.
const SERVER: u64 = 2;

/// A log server that only collects.
#[derive(Default)]
struct Collector {
    /// The text of each request.
    texts: Vec<String>,
    /// How many requests are still carried out before all others are refused, if any are.
    refusal: Option<(usize, Error)>,
}

impl Server for Collector {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        _call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        match &mut self.refusal {
            Some((0, error)) => return Err(*error),
            Some((count, _)) => *count -= 1,
            None => {}
        }
        Ok(Outcome::Answer(match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Write { text } => {
                self.texts.push(text.as_str().to_owned());
                Answer::Write
            }
            Request::Buffer | Request::Read { .. } => return Err(Error::UnknownOperation),
        }))
    }
}

/// The root program and the log server, as a program reaches them through two slots.
struct World {
    root: StandIn<RootStandIn>,
    /// `None` if it has ended.
    log: RefCell<Option<StandIn<Collector>>>,
    /// Whether the program has a capability for the log server.
    is_connected: Cell<bool>,
    /// Whether the program may connect.
    is_allowed: bool,
    /// How often it has tried.
    attempts: Cell<usize>,
}

impl World {
    /// There is no log server yet.
    fn new() -> Self {
        Self {
            root: StandIn::root(),
            log: RefCell::new(None),
            is_connected: Cell::new(false),
            is_allowed: true,
            attempts: Cell::new(0),
        }
    }

    /// Starts a log server with this number.
    fn start(&self, number: u64, server: Collector) {
        let name = Name::new("log").unwrap();
        let offer = programs::Request::Offer { name };
        self.root.client(number).ask(offer).unwrap();
        *self.log.borrow_mut() = Some(StandIn::new(server));
    }

    /// Ends it.
    fn end(&self, number: u64) {
        self.root.end(number);
        *self.log.borrow_mut() = None;
        self.is_connected.set(false);
    }

    /// Returns what it has got.
    fn texts(&self) -> Vec<String> {
        let log = self.log.borrow();
        log.as_ref().unwrap().server().texts.clone()
    }

    /// Returns what the program prints with.
    const fn log(&self) -> Log<&Self> {
        Log::with_calls(self)
    }
}

impl SlotCalls for &World {
    fn is_empty(&mut self, slot: SlotName) -> bool {
        assert_eq!(slot, LOG_SLOT);
        !self.is_connected.get()
    }

    fn delete(&mut self, slot: SlotName) {
        assert_eq!(slot, LOG_SLOT, "no other slot belongs to printing");
        self.is_connected.set(false);
    }
}

impl ClientCalls for &World {
    fn call(
        &mut self,
        endpoint: SlotName,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        if endpoint == LOG_SLOT {
            let log = self.log.borrow();
            let log = log.as_ref().filter(|_| self.is_connected.get());
            let mut client = log.ok_or(abi::Error::EmptySlot)?.client(PROGRAM);
            return client.call(endpoint, request, target);
        }
        assert_eq!((endpoint, target), (ROOT_SLOT, Some(LOG_SLOT)));
        assert!(!self.is_connected.get(), "the slot must be empty");
        // `connect_later` would wait.
        assert!(matches!(
            programs::Request::decode(&request),
            Ok(programs::Request::Connect { name }) if name.as_str() == "log"
        ));
        self.attempts.set(self.attempts.get() + 1);
        if !self.is_allowed {
            let answer = Error::NotAllowed.encode();
            return Ok(Received {
                badge: 0,
                label: answer.label,
                words: answer.words,
                has_capability: false,
                is_signal: false,
            });
        }
        let received = self.root.client(PROGRAM).call(endpoint, request, target)?;
        // The stand-in would keep the slot full after the server has ended.
        SlotCalls::delete(&mut self.root.client(PROGRAM), LOG_SLOT);
        self.is_connected.set(received.has_capability);
        Ok(received)
    }
}

const fn failure(error: Error) -> Result<(), Failure> {
    Err(Failure::Error(error))
}

#[test]
fn text_is_split_at_32_characters_and_at_the_end_of_a_line() {
    let world = World::new();
    world.start(SERVER, Collector::default());
    let log = world.log();
    log.print("one\ntwo").unwrap();
    let long = "abcdefghijklmnopqrstuvwxyz0123456789\n";
    log.print(long).unwrap();
    log.print("").unwrap();
    log.print("\n\n").unwrap();
    log.print("a\tb\0\u{e9}\u{20ac}").unwrap();
    let (first, second) = long.split_at(32);
    let expected = ["one\n", "two", first, second, "\n", "\n", "a?b???"];
    assert_eq!(world.texts(), expected);
    assert_eq!(world.attempts.get(), 1);
}

#[test]
fn a_printer_joins_small_pieces() {
    let world = World::new();
    world.start(SERVER, Collector::default());
    let mut printer = Printer::new(world.log());
    write!(printer, "{} + {} = {}", 20, 22, 42).unwrap();
    // It has not even connected.
    assert_eq!((world.texts(), world.attempts.get()), (vec![], 0));
    drop(printer);
    assert_eq!(world.texts(), ["20 + 22 = 42"]);
}

#[test]
fn printing_stops_at_the_first_error() {
    let world = World::new();
    let refusal = Some((1, Error::LimitReached));
    let texts = Vec::new();
    world.start(SERVER, Collector { texts, refusal });
    let result = world.log().print(&"x".repeat(100));
    assert_eq!(result, failure(Error::LimitReached));
    assert_eq!(world.texts(), ["x".repeat(32)]);
    assert_eq!(world.attempts.get(), 1);
}

#[test]
fn without_permission_nothing_happens() {
    let world = World {
        is_allowed: false,
        ..World::new()
    };
    world.start(SERVER, Collector::default());
    let result = world.log().print(&"x".repeat(100));
    assert_eq!(result, failure(Error::NotAllowed));
    // It asks once for each text, and not once for each part of it.
    assert_eq!((world.texts(), world.attempts.get()), (vec![], 1));
}

/// The log server can panic too, and must not wait for itself then.
#[test]
fn the_log_server_does_not_print_through_itself() {
    let world = World::new();
    world.start(PROGRAM, Collector::default());
    assert_eq!(world.log().print("lost\n"), failure(Error::NotAllowed));
    assert_eq!(world.log().connect().map(drop), failure(Error::NotAllowed));
    assert_eq!(world.texts(), Vec::<String>::new());
    assert_eq!(world.attempts.get(), 2);
}

#[test]
fn a_program_prints_as_soon_as_there_is_a_server() {
    let world = World::new();
    let log = world.log();
    assert_eq!(log.print("lost\n"), failure(Error::NotFound));
    assert_eq!(log.connect().map(drop), failure(Error::NotFound));
    world.start(SERVER, Collector::default());
    assert_eq!(log.connect().unwrap().get(), SERVER);
    log.print("here\n").unwrap();
    assert_eq!(world.texts(), ["here\n"]);
    // Again, although there is a connection.
    assert_eq!(log.connect().unwrap().get(), SERVER);
    log.print("again\n").unwrap();
    assert_eq!(world.texts(), ["here\n", "again\n"]);
}

#[test]
fn a_program_finds_the_next_server() {
    let world = World::new();
    let log = world.log();
    world.start(SERVER, Collector::default());
    log.print("first\n").unwrap();
    world.end(SERVER);
    assert_eq!(log.print("lost\n"), failure(Error::NotFound));
    world.start(SERVER + 1, Collector::default());
    log.print("second\n").unwrap();
    assert_eq!(world.texts(), ["second\n"]);
}

/// A server that answers `Gone` each time must not keep the program busy for ever.
#[test]
fn it_connects_only_once_for_each_text() {
    let world = World::new();
    let refusal = Some((0, Error::Gone));
    let texts = Vec::new();
    world.start(SERVER, Collector { texts, refusal });
    for attempts in [1, 2] {
        assert_eq!(world.log().print("text\n"), failure(Error::Gone));
        assert_eq!(world.attempts.get(), attempts);
    }
}
