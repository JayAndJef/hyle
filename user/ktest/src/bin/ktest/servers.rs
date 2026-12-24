//! Servers and clients that are built on the runtime, in real Threads.
//!
//! The runtime's own tests check the rules, with a kernel on paper. These check that its
//! loop and its clients make the right system calls.

use core::num::NonZeroU16;
use core::sync::atomic::{AtomicU64, Ordering};

use abi::{SlotName, object, rights};
use ktest::kernel;
use ktest::say;
use protocol::{
    Argument, Error, Failure, Message, Name, ProgramNumber, TypedAnswer, TypedRequest, example,
};
use runtime::calls::{SlotCalls, SystemCalls};
use runtime::client::Connection;
use runtime::either::Either;
use runtime::example::ExampleServer;
use runtime::server::{AnswerTo, Call, Context, Kept, Loop, Outcome, Server, Slots};

use crate::kit::{HIGHEST, Kit};

/// What the server can do besides the protocol of the example server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    /// Waits for the next signal at the server. The answer is its bits.
    Wait,
    /// Signals this Notification from now on, whenever the server gets a signal.
    Listen(SlotName),
    /// Returns the capability for that Notification.
    Fetch,
}

/// The answers to [`Request`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Those of the signal.
    Bits(u64),
    /// The server listens.
    Listen,
    /// The capability has arrived in this slot.
    Fetch(SlotName),
}

/// The number of this protocol, the highest one.
const NUMBER: NonZeroU16 = NonZeroU16::MAX;

/// The request has no capability, or a wrong one.
const NO_CAPABILITY: Error = Error::InvalidArgument(Argument::Capability);

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let message = |operation| Message::request(NUMBER, operation, [0; 4]);
        match *self {
            Self::Wait => message(16),
            Self::Listen(slot) => message(17).with_capability(slot),
            Self::Fetch => message(18),
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let operation = message.operation(NUMBER)?;
        let [] = message.arguments()?;
        match operation {
            16 => Ok(Self::Wait),
            17 => message.capability.map(Self::Listen).ok_or(NO_CAPABILITY),
            18 => Ok(Self::Fetch),
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match *self {
            Self::Bits(bits) => Message::success([bits, 0, 0, 0]),
            Self::Listen => Message::success([0; 4]),
            Self::Fetch(slot) => Message::success([0; 4]).with_capability(slot),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        let [bits] = message.results()?;
        match request {
            Request::Wait => Ok(Self::Bits(bits)),
            Request::Listen(_) => Ok(Self::Listen),
            Request::Fetch => {
                let slot = message.capability;
                slot.map(Self::Fetch).ok_or(Failure::Malformed)
            }
        }
    }
}

/// Both protocols of the server.
type Requests = Either<example::Request, Request>;

/// The example server, which can also wait and signal.
struct TestServer {
    /// Answers its own protocol.
    example: ExampleServer<4>,
    /// Who waits for the next signal. There is a place for each Reply, so it is the runtime
    /// that refuses the last one.
    waiting: [Option<(ProgramNumber, Kept)>; 3],
    /// The slot for the Notification of a client.
    listener: SlotName,
    /// Whether there is one.
    listens: bool,
}

/// How many requests the server has kept so far.
static KEPT: AtomicU64 = AtomicU64::new(0);

impl Server for TestServer {
    type Request = Requests;

    fn request(
        &mut self,
        request: Requests,
        call: &mut Call<'_, Requests>,
    ) -> Result<Outcome<AnswerTo<Requests>>, Error> {
        let answer = match request {
            Either::First(request) => Either::First(self.example.answer(call.client(), request)?),
            Either::Second(Request::Wait) => {
                let mut places = self.waiting.iter_mut();
                let place = places.find(|place| place.is_none());
                let place = place.ok_or(Error::LimitReached)?;
                *place = Some((call.client(), call.keep()?));
                KEPT.fetch_add(1, Ordering::SeqCst);
                return Ok(Outcome::Kept);
            }
            Either::Second(Request::Listen(_)) => {
                call.take_notification(self.listener)?;
                self.listens = true;
                Either::Second(Answer::Listen)
            }
            Either::Second(Request::Fetch) => Either::Second(Answer::Fetch(self.listener)),
        };
        Ok(Outcome::Answer(answer))
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Requests>) {
        for (_, kept) in self.waiting.iter_mut().filter_map(Option::take) {
            context.answer(kept, Ok(Either::Second(Answer::Bits(bits))));
        }
        self.listens = self.listens && context.signal(self.listener);
    }

    fn given_up(&mut self, client: ProgramNumber) {
        for place in &mut self.waiting {
            if place.as_ref().is_some_and(|(waits, _)| *waits == client) {
                *place = None;
            }
        }
    }
}

/// Why the loop of the server has ended, or 0.
static ENDED: AtomicU64 = AtomicU64::new(0);

/// Runs the server. `first` is the slot of its Endpoint. Those of three Replies and of its
/// Notification follow, and two empty ones.
extern "C" fn serve(first: u64) -> ! {
    let slot = |position| SlotName::from_raw(first + position);
    let slots = Slots {
        endpoint: slot(0),
        replies: [slot(1), slot(2), slot(3)],
        notification: Some(slot(4)),
        target: Some(slot(5)),
    };
    let mut server = TestServer {
        example: ExampleServer::new(),
        waiting: [None, None, None],
        listener: slot(6),
        listens: false,
    };
    let error = Loop::new(slots).run(&mut server, &mut SystemCalls);
    ENDED.store(error.number(), Ordering::SeqCst);
    give_up_turns()
}

/// Has nothing more to do.
fn give_up_turns() -> ! {
    loop {
        kernel::yield_now();
    }
}

/// Lets other Threads run until a number is at least `least`.
fn wait_for(number: &AtomicU64, least: u64) {
    while number.load(Ordering::SeqCst) < least {
        kernel::yield_now();
    }
}

/// Returns the name that both clients use.
fn name() -> Name {
    Name::new("answer").unwrap_or_else(|| panic!("the name is valid"))
}

/// The bits for the first client, once it has them.
static HEARD: AtomicU64 = AtomicU64::new(0);
/// Whether the first client may wait again.
static AGAIN: AtomicU64 = AtomicU64::new(0);
/// Whether the first client has seen the end of the server.
static SEEN_END: AtomicU64 = AtomicU64::new(0);

/// The client that uses the example, and then waits twice: for a signal, and until the
/// server ends. `endpoint` is the slot of its capability.
extern "C" fn patient_client(endpoint: u64) -> ! {
    use example::{Answer as Known, Request as Ask};

    let server = Connection::new(SlotName::from_raw(endpoint));
    let version = example::VERSION;
    let name = name();
    for (request, answer) in [
        (Ask::Describe, Known::Describe { version }),
        (
            Ask::Add {
                left: 20,
                right: 22,
            },
            Known::Add { sum: 42 },
        ),
        (Ask::Remember { name, number: 42 }, Known::Remember),
        (Ask::Recall { name }, Known::Recall { number: 42 }),
    ] {
        assert_eq!(server.ask(&request), Ok(answer));
    }
    let too_large = Ask::Add {
        left: u64::MAX,
        right: 1,
    };
    let refused = Err(Failure::Error(example::SUM_TOO_LARGE));
    assert_eq!(server.ask(&too_large), refused);

    match server.ask(&Request::Wait) {
        Ok(Answer::Bits(bits)) => HEARD.store(bits, Ordering::SeqCst),
        other => panic!("not the bits of a signal: {other:?}"),
    }
    wait_for(&AGAIN, 1);
    assert_eq!(server.ask(&Request::Wait), Err(Failure::Error(Error::Gone)));
    SEEN_END.store(1, Ordering::SeqCst);
    give_up_turns()
}

/// The client that is destroyed while it waits. It does not see the numbers of the other.
extern "C" fn short_client(endpoint: u64) -> ! {
    let server = Connection::new(SlotName::from_raw(endpoint));
    let recall = example::Request::Recall { name: name() };
    let refused = Err(Failure::Error(Error::NotFound));
    assert_eq!(server.ask(&recall), refused);
    let answer = server.ask(&Request::Wait);
    panic!("this Thread should be gone, but has {answer:?}")
}

/// Runs the test of this module: one server, clients that wait, disappear and send
/// capabilities, and the end of the server.
pub fn run() {
    let mut kit = Kit::new();
    // Everything of the server is made from one Untyped, so that it can be taken back.
    let service = kit.object(object::UNTYPED, 12);
    let endpoint = kit.object_from(service, object::ENDPOINT, 0);
    for _ in 0..3 {
        kit.object_from(service, object::REPLY, 0);
    }
    let notification = kit.object_from(service, object::NOTIFICATION, 0);
    let _target = kit.slot();
    let _listener = kit.slot();
    let server = kit.thread(HIGHEST, serve, endpoint.raw());
    assert_eq!(kernel::start(server), Ok(()));

    let source = kit.slot();
    let copy = kernel::copy(notification, source, rights::WRITE, 0x50);
    assert_eq!(copy, Ok(()));
    let connections = [12, 13, 14, 15, 16].map(|program| {
        let slot = kit.slot();
        let sender = rights::WRITE | rights::EXTRA;
        assert_eq!(kernel::copy(endpoint, slot, sender, program), Ok(()));
        slot
    });
    let [patient, short, own, others @ ..] = connections;

    // Two clients wait, and one of them disappears.
    let thread = kit.thread(HIGHEST, patient_client, patient.raw());
    assert_eq!(kernel::start(thread), Ok(()));
    wait_for(&KEPT, 1);
    let thread = kit.thread(HIGHEST, short_client, short.raw());
    assert_eq!(kernel::start(thread), Ok(()));
    wait_for(&KEPT, 2);
    assert_eq!(HEARD.load(Ordering::SeqCst), 0, "it did not wait");
    assert_eq!(kernel::delete(thread), Ok(()));
    assert_eq!(kernel::signal(source), Ok(()));
    wait_for(&HEARD, 1);
    assert_eq!(HEARD.load(Ordering::SeqCst), 0x50);

    no_reply_is_lost(own, others, source);
    capabilities(&mut kit, own, source);

    // The server ends while a client waits.
    AGAIN.store(1, Ordering::SeqCst);
    wait_for(&KEPT, 5);
    assert_eq!(kernel::revoke(service), Ok(()));
    wait_for(&SEEN_END, 1);
    wait_for(&ENDED, 1);
    let own = Connection::new(own);
    assert_eq!(own.ask(&Request::Fetch), Err(Failure::Error(Error::Gone)));
    // The capability to send is there, so it is the server that is missing.
    let valid = kit.object(object::NOTIFICATION, 0);
    let gone = own.ask(&Request::Listen(valid));
    assert_eq!(gone, Err(Failure::Error(Error::Gone)));
    assert!(!SystemCalls.is_empty(valid));
    SlotCalls::delete(&mut SystemCalls, valid);
    assert!(SystemCalls.is_empty(valid));
    kit.finish();
    say!("ktest: a server kept requests, and outlived one of its clients");
}

/// The server can keep two requests again, and refuses a third one. `others` belong to
/// programs that do not wait for their answers.
fn no_reply_is_lost(own: SlotName, others: [SlotName; 2], source: SlotName) {
    let request = Request::Wait.encode();
    for other in others {
        let message = kernel::Message::new(request.label, &request.words);
        assert_eq!(kernel::send(other, message), Ok(()));
    }
    let refused = Connection::new(own).ask(&Request::Wait);
    assert_eq!(refused, Err(Failure::Error(Error::LimitReached)));
    assert_eq!(KEPT.load(Ordering::SeqCst), 4);
    // Nobody waits for these two answers.
    assert_eq!(kernel::signal(source), Ok(()));
}

/// Capabilities pass in both directions, and wrong ones do no harm.
fn capabilities(kit: &mut Kit, own: SlotName, source: SlotName) {
    let server = Connection::new(own);
    let heard = kit.object(object::NOTIFICATION, 0);
    let [listener, empty, mine] = [(); 3].map(|()| kit.slot());
    assert_eq!(kernel::copy(heard, listener, rights::WRITE, 4), Ok(()));

    // The slot is empty, and the runtime does not take that for the end of the server. An
    // Endpoint arrives, but cannot be signalled.
    for wrong in [empty, own] {
        let refused = server.ask(&Request::Listen(wrong));
        assert_eq!(refused, Err(Failure::Error(NO_CAPABILITY)));
    }
    // The second one replaces the first. Each time, there is a signal at the start.
    for _ in 0..2 {
        let answer = server.ask(&Request::Listen(listener));
        assert_eq!(answer, Ok(Answer::Listen));
        assert_eq!(kernel::wait(heard), Ok(4));
    }
    assert_eq!(kernel::signal(source), Ok(()));
    assert_eq!(kernel::wait(heard), Ok(4));

    let answer = server.ask_for_capability(&Request::Fetch, mine);
    assert_eq!(answer, Ok(Answer::Fetch(mine)));
    assert_eq!(kernel::signal(mine), Ok(()));
    assert_eq!(kernel::wait(heard), Ok(4));

    // Without its capability, the answer is an error, and the server goes on.
    assert_eq!(kernel::revoke(listener), Ok(()));
    let answer = server.ask_for_capability(&Request::Fetch, mine);
    assert_eq!(answer, Err(Failure::Error(Error::Gone)));
    let sum = server.ask(&example::Request::Add { left: 1, right: 2 });
    assert_eq!(sum, Ok(example::Answer::Add { sum: 3 }));
}
