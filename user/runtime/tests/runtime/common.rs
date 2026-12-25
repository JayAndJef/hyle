//! A protocol and a server that use everything the loop offers.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use core::num::NonZeroU16;

use abi::SlotName;
use protocol::common::FIRST_OWN;
use protocol::{Argument, Error, Failure, Message, Name, ProgramNumber, TypedAnswer, TypedRequest};
use runtime::server::{AfterFault, Call, Context, Fault, Kept, Outcome, Server};

/// The highest number that a protocol can have.
const NUMBER: NonZeroU16 = NonZeroU16::new(u16::MAX).unwrap();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// The answer is the same number.
    Echo(u64),
    /// Waits. The answer is this number after a `Finish`, and the bits after a signal.
    Wait(u64),
    /// Answers everybody who waits. The answer is how many there were.
    Finish,
    /// Asks for signals at this Notification.
    Listen(SlotName),
    /// Gives a capability to the server.
    Store(SlotName),
    /// The answer brings the capability that the server has in [`GIFT`].
    Fetch,
    /// The answer brings the same capability back.
    Reflect(SlotName),
    /// The server does something unusual.
    Odd(Odd),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Odd {
    /// Expects that nobody waits for the answer.
    NoAnswer = 1,
    /// Says that the request is kept, but it is not.
    OnlySaysKept,
    /// Keeps the request and answers at once with 5.
    KeepAndAnswer,
    /// Keeps the request and refuses it with `NotFound`.
    KeepAndRefuse,
    /// Keeps the request, answers with 6 while it still handles it, and says that it is
    /// kept.
    KeepAndFinish,
    /// Answers with 7 while it still handles the request, and notes in `arrived` whether somebody
    /// has got that.
    AnswerNow,
}

impl Odd {
    pub const ALL: [Self; 6] = [
        Self::NoAnswer,
        Self::OnlySaysKept,
        Self::KeepAndAnswer,
        Self::KeepAndRefuse,
        Self::KeepAndFinish,
        Self::AnswerNow,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Number(u64),
    Capability(SlotName),
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, word, capability) = match *self {
            Self::Echo(number) => (0, number, None),
            Self::Wait(number) => (1, number, None),
            Self::Finish => (2, 0, None),
            Self::Listen(slot) => (3, 0, Some(slot)),
            Self::Store(slot) => (4, 0, Some(slot)),
            Self::Fetch => (5, 0, None),
            Self::Reflect(slot) => (6, 0, Some(slot)),
            Self::Odd(odd) => (7, odd as u64, None),
        };
        let message = Message::request(NUMBER, FIRST_OWN + operation, [word, 0, 0, 0]);
        Message {
            capability,
            ..message
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let operation = message.operation(NUMBER)?;
        let capability = message
            .capability
            .ok_or(Error::InvalidArgument(Argument::Capability));
        let number = message.arguments().map(|[number]| number);
        let nothing = message.arguments().map(|[]| ());
        match operation.checked_sub(FIRST_OWN) {
            Some(0) => number.map(Self::Echo),
            Some(1) => number.map(Self::Wait),
            Some(2) => nothing.map(|()| Self::Finish),
            Some(3) => nothing.and(capability).map(Self::Listen),
            Some(4) => nothing.and(capability).map(Self::Store),
            Some(5) => nothing.map(|()| Self::Fetch),
            Some(6) => nothing.and(capability).map(Self::Reflect),
            Some(7) => {
                let number = number?;
                let mut all = Odd::ALL.into_iter();
                let odd = all.find(|odd| *odd as u64 == number);
                odd.map(Self::Odd)
                    .ok_or(Error::InvalidArgument(Argument::Word1))
            }
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match *self {
            Self::Number(number) => Message::success([number, 0, 0, 0]),
            Self::Capability(slot) => Message::success([0; 4]).with_capability(slot),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        if let Request::Fetch | Request::Reflect(_) = request {
            let [] = message.results()?;
            let capability = message.capability.map(Self::Capability);
            capability.ok_or(Failure::Malformed)
        } else {
            message.results().map(|[number]| Self::Number(number))
        }
    }
}

/// The slot of the server for [`Request::Store`] and [`Request::Fetch`].
pub const GIFT: SlotName = SlotName::own(50);

/// The slot for the Notification of a client.
pub fn listener(client: ProgramNumber) -> SlotName {
    SlotName::from_raw(100 + client.get())
}

#[derive(Debug)]
pub struct Tester {
    /// The requests that it has kept.
    pub waiting: Vec<(ProgramNumber, u64, Kept)>,
    /// Whether it ignores that the loop has given up a request, and goes on with its `Kept`.
    pub ignores_given_up: bool,
    /// For which clients the loop has given up a request.
    pub given_up: Vec<u64>,
    /// The bits of all signals.
    pub signals: Vec<u64>,
    /// The clients that want signals.
    pub listeners: Vec<ProgramNumber>,
    /// All faults.
    pub faults: Vec<Fault>,
    /// What it decides after a fault.
    pub after_fault: AfterFault,
    /// Whether somebody has got its answers to [`Odd::AnswerNow`].
    pub arrived: Vec<bool>,
}

impl Tester {
    pub const fn new() -> Self {
        Self {
            waiting: Vec::new(),
            ignores_given_up: false,
            given_up: Vec::new(),
            signals: Vec::new(),
            listeners: Vec::new(),
            faults: Vec::new(),
            after_fault: AfterFault::Stop,
            arrived: Vec::new(),
        }
    }
}

impl Server for Tester {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        let answer = match request {
            Request::Echo(number) => Answer::Number(number),
            Request::Wait(number) => {
                let kept = call.keep()?;
                self.waiting.push((client, number, kept));
                return Ok(Outcome::Kept);
            }
            Request::Finish => {
                let count = self.waiting.len() as u64;
                for (_, number, kept) in self.waiting.drain(..) {
                    call.answer(kept, Ok(Answer::Number(number)));
                }
                Answer::Number(count)
            }
            Request::Listen(_) => {
                call.take_notification(listener(client))?;
                self.listeners.push(client);
                Answer::Number(0)
            }
            Request::Store(_) => {
                call.take_capability(GIFT)?;
                Answer::Number(0)
            }
            Request::Fetch => Answer::Capability(GIFT),
            Request::Reflect(slot) => Answer::Capability(slot),
            Request::Odd(Odd::NoAnswer) => return Ok(Outcome::NoAnswer),
            Request::Odd(Odd::OnlySaysKept) => return Ok(Outcome::Kept),
            Request::Odd(Odd::KeepAndAnswer) => {
                let kept = call.keep()?;
                self.waiting.push((client, 0, kept));
                Answer::Number(5)
            }
            Request::Odd(Odd::KeepAndRefuse) => {
                let kept = call.keep()?;
                self.waiting.push((client, 0, kept));
                return Err(Error::NotFound);
            }
            Request::Odd(Odd::KeepAndFinish) => {
                let kept = call.keep()?;
                call.answer(kept, Ok(Answer::Number(6)));
                return Ok(Outcome::Kept);
            }
            Request::Odd(Odd::AnswerNow) => {
                self.arrived.push(call.answer_now(Ok(Answer::Number(7))));
                return Ok(Outcome::NoAnswer);
            }
        };
        Ok(Outcome::Answer(answer))
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Request>) {
        self.signals.push(bits);
        for (_, _, kept) in self.waiting.drain(..) {
            context.answer(kept, Ok(Answer::Number(bits)));
        }
        self.listeners
            .retain(|client| context.signal(listener(*client)));
    }

    fn given_up(&mut self, client: ProgramNumber) {
        self.given_up.push(client.get());
        if !self.ignores_given_up {
            self.waiting.retain(|(waiting, ..)| *waiting != client);
        }
    }

    fn fault(&mut self, fault: Fault, _context: &mut Context<'_, Request>) -> AfterFault {
        self.faults.push(fault);
        self.after_fault
    }
}

/// Returns the program with this number.
pub fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

/// Returns the name of a service.
pub fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}
