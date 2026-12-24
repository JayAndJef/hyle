//! Connects the library with the loop of the runtime.

use protocol::programs::Ending;
use protocol::{Badge, Error, Failure, Message, ProgramNumber, TypedAnswer, TypedRequest};
use root::machine::PLACES;
use root::memory::Memory;
use root::program_machine::Capability;
use root::programs::{Answers, Outside, Programs};
use runtime::kernel;
use runtime::server::{AfterFault, Call, Context, Fault, Kept, Outcome, Server};

use crate::real::{Real, slot_of};
use crate::serial::say;

/// A request or an answer as it is. The library decodes requests itself, because it wants to
/// know about wrong ones too.
pub struct Raw(Message);

impl TypedRequest for Raw {
    type Answer = Self;

    fn encode(&self) -> Message {
        self.0
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        Ok(Self(*message))
    }
}

impl TypedAnswer for Raw {
    type Request = Self;

    fn encode(&self) -> Message {
        self.0
    }

    fn decode(_: &Self, message: &Message) -> Result<Self, Failure> {
        Ok(Self(*message))
    }
}

/// The requests that are answered later, with the programs that wait.
type Waiting = [Option<(ProgramNumber, Kept)>; PLACES];

/// The whole root program.
pub struct Service {
    /// The process server.
    pub programs: &'static mut Programs,
    /// The memory server.
    pub memory: Memory<'static>,
    /// The kernel.
    pub machine: Real,
    /// Who waits for an answer.
    waiting: Waiting,
}

/// The answers that the library gives while it handles one message.
struct Replies<'a, 'b> {
    /// The loop.
    context: &'a mut Context<'b, Raw>,
    /// Who waits.
    waiting: &'a mut Waiting,
    /// The program whose request is being handled, until it has its answer.
    asking: Option<ProgramNumber>,
    /// The answer for that program.
    answer: Option<Message>,
    /// Whether the Thread with the fault continues.
    continues: bool,
}

/// Takes the request of a program out of the list.
fn take(waiting: &mut Waiting, program: ProgramNumber) -> Option<Kept> {
    let is_wanted = |entry: &&mut Option<(ProgramNumber, Kept)>| {
        entry.as_ref().is_some_and(|(number, _)| *number == program)
    };
    let entry = waiting.iter_mut().find(is_wanted)?;
    entry.take().map(|(_, kept)| kept)
}

impl Answers for Replies<'_, '_> {
    fn answer(&mut self, program: ProgramNumber, answer: Message, capability: Option<Capability>) {
        let answer = Message {
            capability: capability.map(slot_of),
            ..answer
        };
        if self.asking == Some(program) {
            self.asking = None;
            self.answer = Some(answer);
        } else if let Some(kept) = take(self.waiting, program) {
            self.context.answer(kept, Ok(Raw(answer)));
        }
    }

    fn resume(&mut self, _: ProgramNumber) {
        self.continues = true;
    }
}

impl Service {
    /// Puts the parts together.
    pub fn new(programs: &'static mut Programs, memory: Memory<'static>, machine: Real) -> Self {
        Self {
            programs,
            memory,
            machine,
            waiting: [const { None }; PLACES],
        }
    }

    /// Lets the library handle a message. Returns the answer for the program that asks, if
    /// there is one now, and whether the Thread with a fault continues.
    fn handle(
        &mut self,
        context: &mut Context<'_, Raw>,
        badge: Badge,
        message: &Message,
    ) -> (Option<Message>, bool) {
        let mut replies = Replies {
            context,
            waiting: &mut self.waiting,
            asking: match badge {
                Badge::Request(program) => Some(program),
                Badge::Fault { .. } => None,
            },
            answer: None,
            continues: false,
        };
        let mut outside = Outside {
            memory: &mut self.memory,
            machine: &mut self.machine,
            answers: &mut replies,
        };
        self.programs.handle(&mut outside, badge, message);
        let result = (replies.answer, replies.continues);
        if let Some(ending) = self.programs.init_ending() {
            finish(ending);
        }
        result
    }
}

/// Says how `init` has ended. Nothing is left to do then.
fn finish(ending: Ending) -> ! {
    match ending {
        Ending::Exited { code } => say!("root: init ended with code {code}"),
        Ending::Stopped => say!("root: init ended: it was stopped"),
        Ending::Crashed(crash) => {
            let (fault, instruction) = (crash.fault(), crash.instruction());
            let address = crash.address().unwrap_or(0);
            say!("root: init ended: fault {fault} at {instruction:#x}, address {address:#x}");
        }
    }
    kernel::debug_exit(ending == Ending::Exited { code: 0 })
}

impl Server for Service {
    type Request = Raw;

    fn request(&mut self, request: Raw, call: &mut Call<'_, Raw>) -> Result<Outcome<Raw>, Error> {
        let client = call.client();
        let (answer, _) = self.handle(call, Badge::Request(client), &request.0);
        if let Some(answer) = answer {
            return Ok(Outcome::Answer(Raw(answer)));
        }
        // There is one more Reply than programs, so this cannot fail.
        let kept = call.keep()?;
        // The loop has given up the last request of this program, so there is a free place.
        let free = self.waiting.iter_mut().find(|entry| entry.is_none());
        *free.ok_or(Error::LimitReached)? = Some((client, kept));
        Ok(Outcome::Kept)
    }

    fn given_up(&mut self, client: ProgramNumber) {
        take(&mut self.waiting, client);
    }

    fn fault(&mut self, fault: Fault, context: &mut Context<'_, Raw>) -> AfterFault {
        let badge = Badge::Fault {
            program: fault.program,
            thread: fault.thread,
        };
        let message = Message {
            label: abi::FAULT,
            words: [fault.number, fault.address, fault.code, fault.instruction],
            capability: None,
        };
        match self.handle(context, badge, &message) {
            (_, true) => AfterFault::Continue,
            (_, false) => AfterFault::NoAnswer,
        }
    }
}
