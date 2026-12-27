//! Connects the library with the loop of the runtime.

use protocol::programs::{Ending, Priority};
use protocol::{Badge, Error, Failure, Message, ProgramNumber, TypedAnswer, TypedRequest};
use root::machine::Place;
use root::memory::Memory;
use root::program_machine::Capability;
use root::programs::{Answers, CLEANER, Outside, Programs};
use root::reason::Reason;
use runtime::server::{AfterFault, Call, Context, Fault, Kept, Outcome, Server};

use crate::cleaner;
use crate::real::{Real, slot_of};
use crate::serial::say;
use crate::stopping::stop_with;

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

/// The requests that are answered later, by the places of the programs that wait.
type Waiting = [Option<Kept>];

/// The whole root program.
pub struct Service {
    /// The process server.
    pub programs: Programs<'static>,
    /// The memory server.
    pub memory: Memory<'static>,
    /// The kernel.
    pub machine: Real,
    /// Who waits for an answer.
    waiting: &'static mut Waiting,
    /// The request of the cleaner, if it waits for work.
    cleaner: Option<Kept>,
    /// The priority of the cleaner.
    priority: Priority,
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
    /// Where that program is, if it gets its answer later.
    kept_at: Option<Place>,
    /// Whether the Thread with the fault continues.
    continues: bool,
}

/// Adds the capability that comes with an answer.
fn with_capability(answer: Message, capability: Option<Capability>) -> Message {
    Message {
        capability: capability.map(slot_of),
        ..answer
    }
}

/// Takes the kept request of the program at a place out of the list.
fn take(waiting: &mut Waiting, place: Place) -> Option<Kept> {
    waiting.get_mut(place.index())?.take()
}

impl Answers for Replies<'_, '_> {
    fn answer(&mut self, program: ProgramNumber, answer: Message, capability: Option<Capability>) {
        if self.asking == Some(program) {
            self.asking = None;
            self.answer = Some(with_capability(answer, capability));
        }
    }

    fn keep(&mut self, place: Place, _: ProgramNumber) {
        self.kept_at = Some(place);
    }

    fn answer_kept(
        &mut self,
        place: Place,
        _: ProgramNumber,
        answer: Message,
        capability: Option<Capability>,
    ) {
        if let Some(kept) = take(self.waiting, place) {
            let answer = with_capability(answer, capability);
            self.context.answer(kept, Ok(Raw(answer)));
        }
    }

    fn resume(&mut self, _: ProgramNumber) {
        self.continues = true;
    }
}

/// What the library has decided about one message.
struct Decision {
    /// The answer for the program that asks, if there is one now.
    answer: Option<Message>,
    /// Where that program is, if it gets its answer later.
    kept_at: Option<Place>,
    /// Whether the Thread with a fault continues.
    continues: bool,
}

impl Service {
    /// Puts the parts together. `waiting` has an entry for each place, and all are empty.
    pub fn new(
        programs: Programs<'static>,
        memory: Memory<'static>,
        machine: Real,
        waiting: &'static mut Waiting,
    ) -> Self {
        Self {
            programs,
            memory,
            machine,
            waiting,
            cleaner: None,
            priority: Priority::INIT,
        }
    }

    /// Lets the library do something, with everything around it. `asking` is the program
    /// whose request is being handled.
    fn with_library(
        &mut self,
        context: &mut Context<'_, Raw>,
        asking: Option<ProgramNumber>,
        action: impl FnOnce(
            &mut Programs<'static>,
            &mut Outside<'_, Memory<'static>, Real, Replies<'_, '_>>,
        ),
    ) -> Decision {
        let mut replies = Replies {
            context,
            waiting: self.waiting,
            asking,
            answer: None,
            kept_at: None,
            continues: false,
        };
        let mut outside = Outside {
            memory: &mut self.memory,
            machine: &mut self.machine,
            answers: &mut replies,
        };
        action(&mut self.programs, &mut outside);
        if let Some(ending) = self.programs.end_all(&mut outside) {
            finish(ending);
        }
        let decision = Decision {
            answer: replies.answer,
            kept_at: replies.kept_at,
            continues: replies.continues,
        };
        // The cleaner is only as urgent as whoever waits for its work.
        if let Some(priority) = self.programs.work_priority() {
            if priority != self.priority {
                cleaner::set_priority(priority);
                self.priority = priority;
            }
            if let Some(kept) = self.cleaner.take() {
                context.answer(kept, Ok(Raw(NOTHING)));
            }
        }
        decision
    }

    /// Lets the library handle a message.
    fn handle(
        &mut self,
        context: &mut Context<'_, Raw>,
        badge: Badge,
        message: &Message,
    ) -> Decision {
        let asking = match badge {
            Badge::Request(program) => Some(program),
            Badge::Fault { .. } => None,
        };
        self.with_library(context, asking, |programs, outside| {
            programs.handle(outside, badge, message);
        })
    }

    /// Does one step of the work that is left. If there is more, the cleaner gets its answer
    /// at once, and asks again behind everybody who waits already.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if the request cannot be kept, which never happens.
    fn clean(&mut self, call: &mut Call<'_, Raw>) -> Result<Outcome<Raw>, Error> {
        self.with_library(call, None, |programs, outside| {
            programs.step(outside);
        });
        if self.programs.work_priority().is_some() {
            return Ok(Outcome::Answer(Raw(NOTHING)));
        }
        self.cleaner = Some(call.keep()?);
        Ok(Outcome::Kept)
    }
}

/// The answer for the cleaner, which does not look at it.
const NOTHING: Message = Message::success([0; 4]);

/// Says how `init` has ended. All other programs are gone, so nothing is left to do.
fn finish(ending: Ending) -> ! {
    let reason = match ending {
        Ending::Exited { code } => Reason::new(format_args!("init ended with code {code}")),
        Ending::Stopped => Reason::new(format_args!("init ended: it was stopped")),
        Ending::Signalled(signal) => {
            Reason::new(format_args!("init ended by the signal {}", signal.get()))
        }
        Ending::Crashed(crash) => {
            let (fault, instruction) = (crash.fault(), crash.instruction());
            let address = crash.address().unwrap_or(0);
            Reason::new(format_args!(
                "init ended: fault {fault} at {instruction:#x}, address {address:#x}"
            ))
        }
    };
    say!("root: {reason}");
    stop_with(ending == Ending::Exited { code: 0 }, &reason)
}

impl Server for Service {
    type Request = Raw;

    fn request(&mut self, request: Raw, call: &mut Call<'_, Raw>) -> Result<Outcome<Raw>, Error> {
        let client = call.client();
        if client == CLEANER {
            return self.clean(call);
        }
        let decision = self.handle(call, Badge::Request(client), &request.0);
        if let Some(answer) = decision.answer {
            return Ok(Outcome::Answer(Raw(answer)));
        }
        // The library always says where the program is if it gives no answer. And there are two
        // more Replies than places: one for the cleaner, and one that is always free. So both
        // of these cannot fail.
        let place = decision.kept_at.ok_or(Error::Gone)?;
        let entry = self.waiting.get_mut(place.index()).ok_or(Error::Gone)?;
        *entry = Some(call.keep()?);
        Ok(Outcome::Kept)
    }

    fn given_up(&mut self, client: ProgramNumber) {
        if client == CLEANER {
            self.cleaner = None;
        } else if let Some(place) = self.programs.place(client) {
            take(self.waiting, place);
        }
    }

    fn fault(&mut self, fault: Fault, context: &mut Context<'_, Raw>) -> AfterFault {
        assert!(
            fault.program != CLEANER,
            "the cleaner has crashed: {fault:?}"
        );
        let badge = Badge::Fault {
            program: fault.program,
            thread: fault.thread,
        };
        let message = Message {
            label: abi::FAULT,
            words: [fault.number, fault.address, fault.code, fault.instruction],
            capability: None,
        };
        if self.handle(context, badge, &message).continues {
            AfterFault::Continue
        } else {
            AfterFault::NoAnswer
        }
    }
}
