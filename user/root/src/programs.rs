//! The process server: starts programs, ends them, and connects them with each other.
//!
//! `docs/spec/process-server.md` specifies it, and `docs/design/root.md` explains how it
//! works. [`Programs`] gets every message of the root program. It decides, and a
//! [`ProgramMachine`] carries it out.
//!
//! **How long a message takes:** nothing depends on what is known about all programs
//! together. A request passes once over the list of all numbers, which is at most 32 KiB, and
//! finds everything else through links and sorted lists. It also looks at the short lists of
//! the program that asks. Apart from the work of the memory server, it takes at most 4 actions
//! of the machine, with these exceptions:
//!
//! - `connect` to a server to which the program is connected already takes back the old
//!   capability, and all copies of it. That is one action, but the kernel removes each copy.
//!   Programs that work together can have as many as fit into their slots, which are 255 for
//!   each program.
//! - `offer` also answers up to 64 of those that wait for the service, with 1 action each.
//! - `give_memory` looks at all programs that may use device memory. Only `init` can use it, and
//!   only `init` can make that list longer.
//!
//! - `send_signal` looks at up to 64 programs in a pot, and destroys the Threads of those that end
//!   by the signal.
//!
//! `exit`, `stop`, `become` and a crash only destroy one Thread. Everything else that an end costs is
//! left to [`Programs::step`], which does it in small steps between the messages.
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::missing_docs_in_private_items
    )
)]

#[cfg(test)]
mod check;
mod cleaning;
mod copies;
mod endings;
mod looking;
pub mod memory;
mod services;
mod signals;
mod table;
#[cfg(test)]
mod tests;
mod time;

use protocol::memory::{Access, Limit, PAGE_SIZE, STACK_END};
use protocol::programs::{
    Answer, Crash, Ending, INIT_NAME, INIT_TIME, Priority, Request, StartAddress, VERSION,
};
use protocol::{Badge, Error, Label, Message, Name, ProgramNumber, TypedAnswer, TypedRequest};

use crate::chain::Chain;
use crate::machine::Place;
use crate::program_machine::{Capability, NewThread, ProgramMachine, ShareNumber};
use cleaning::Priorities;
use copies::Contents;
pub use looking::Computer;
use memory::{Fill, MemoryServer, Outcome};
use signals::fatal;
pub use table::{Program, Sizes, Storage};
use table::{State, Table};
use time::Shares;

/// The number in the badge of the root program's own Thread, which only asks for
/// [`Programs::step`]. No program gets this number.
pub const CLEANER: ProgramNumber = ProgramNumber::new(ProgramNumber::MAX).unwrap();

/// What the loop of the root program does with its Replies.
pub trait Answers {
    /// Answers the request of this program: the one that is being handled, or one that was
    /// kept earlier. A program has at most one request, so its number is enough.
    ///
    /// The message itself names no slot. If there is a capability, the program gets a copy
    /// of it. If nobody waits for the answer any more, nothing happens.
    fn answer(&mut self, program: ProgramNumber, answer: Message, capability: Option<Capability>);

    /// Hears that the request that is being handled gets its answer later. The program is at
    /// this place until then. A loop that has a list by places can use that.
    fn keep(&mut self, place: Place, program: ProgramNumber) {
        let _ = (place, program);
    }

    /// Answers a request that was kept earlier. This is [`answer`](Self::answer), but also
    /// says at which place the program is.
    fn answer_kept(
        &mut self,
        place: Place,
        program: ProgramNumber,
        answer: Message,
        capability: Option<Capability>,
    ) {
        let _ = place;
        self.answer(program, answer, capability);
    }

    /// Lets the Thread that has caused the fault that is being handled continue.
    fn resume(&mut self, program: ProgramNumber);
}

/// What [`Programs`] acts on.
#[derive(Debug)]
pub struct Outside<'a, M, K, A> {
    /// The memory server.
    pub memory: &'a mut M,
    /// The kernel objects.
    pub machine: &'a mut K,
    /// The Replies.
    pub answers: &'a mut A,
}

/// The answer to a request.
struct Reply {
    /// Its label and words.
    message: Message,
    /// The capability that comes with it.
    capability: Option<Capability>,
}

impl Reply {
    /// Makes an answer that reports success, with this word 1 and a capability.
    const fn with(word: u64, capability: Capability) -> Self {
        Self {
            message: Message::success([word, 0, 0, 0]),
            capability: Some(capability),
        }
    }

    /// Passes the answer to the loop.
    fn send(self, answers: &mut impl Answers, program: ProgramNumber) {
        answers.answer(program, self.message, self.capability);
    }

    /// Passes the answer to a kept request to the loop.
    fn send_kept(self, answers: &mut impl Answers, place: Place, program: ProgramNumber) {
        answers.answer_kept(place, program, self.message, self.capability);
    }
}

impl From<Answer> for Reply {
    /// For all answers without a capability.
    fn from(answer: Answer) -> Self {
        Self {
            message: answer.encode(),
            capability: None,
        }
    }
}

impl From<Error> for Reply {
    fn from(error: Error) -> Self {
        Self {
            message: error.encode(),
            capability: None,
        }
    }
}

/// The answer to a request, or `None` if it comes later.
type Now = Option<Reply>;

/// Everything that the process server knows.
#[derive(Debug)]
pub struct Programs<'a> {
    /// All programs.
    table: Table<'a>,
    /// The number of the next program.
    next_number: u64,
    /// The programs whose own programs have to be stopped.
    stopping: Chain,
    /// The programs of which something has to be taken back.
    cleaning: Chain,
    /// The servers for whose services somebody may still wait.
    announcing: Chain,
    /// Who waits for the work in these three lists.
    priorities: Priorities,
    /// The shares of the processor's time that programs have got.
    shares: Shares,
    /// How `init` has ended.
    init_ending: Option<Ending>,
    /// What the kernel has said about the computer.
    computer: Computer,
}

/// Returns what a program has tried to do, from the processor's code for a page fault.
const fn wanted_access(code: u64) -> Access {
    if code & 1 << 4 != 0 {
        Access::ReadExecute
    } else if code & 1 << 1 != 0 {
        Access::ReadWrite
    } else {
        Access::Read
    }
}

impl<'a> Programs<'a> {
    /// Starts without programs. Returns `None` if the storage does not have the sizes that
    /// [`Sizes`] says.
    #[must_use]
    pub fn new(storage: Storage<'a>) -> Option<Self> {
        Some(Self {
            table: Table::new(storage)?,
            next_number: ProgramNumber::INIT.get(),
            stopping: Chain::EMPTY,
            cleaning: Chain::EMPTY,
            announcing: Chain::EMPTY,
            priorities: Priorities::NONE,
            shares: Shares::NONE,
            init_ending: None,
            computer: Computer::UNKNOWN,
        })
    }

    /// Returns where the program with this number is, if it runs. Only then can it have a
    /// request that is kept.
    #[must_use]
    pub fn place(&self, program: ProgramNumber) -> Option<Place> {
        self.table.running(program.get())
    }

    /// Makes the program `init`, with the archive in its memory, and returns its place. This
    /// comes before everything else, and only once.
    ///
    /// `limit` is the size of all RAM that the root program has got. Its own file is not
    /// copied yet. After that, [`begin_init`](Self::begin_init) starts
    /// it.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if there is a program already.
    /// - [`Error::OutOfMemory`] or [`Error::LimitReached`] if there is not enough RAM.
    pub fn create_init(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        limit: Limit,
        archive_size: u64,
    ) -> Result<Place, Error> {
        if self.next_number != ProgramNumber::INIT.get() {
            return Err(Error::AlreadyExists);
        }
        let pages = u32::try_from(archive_size.div_ceil(PAGE_SIZE));
        let pages = pages.map_err(|_| Error::LimitReached)?;
        let number = self.create(outside, None, limit, Priority::INIT, false)?;
        let place = self.table.find(number.get()).ok_or(Error::NotFound)?;
        let init = self.table.caller_mut(place)?;
        init.name = Name::new(INIT_NAME);
        init.may_inspect = true;
        init.may_copy = true;
        init.share = Some(ShareNumber::INIT);
        outside.machine.set_share(ShareNumber::INIT, INIT_TIME);
        let added = outside.memory.add_archive(outside.machine, place, pages);
        if let Err(error) = added {
            // There is no other program yet, so this ends soon.
            self.end(outside, place, Ending::Stopped);
            while self.step(outside) {}
            self.init_ending = None;
            return Err(error);
        }
        Ok(place)
    }

    /// Starts `init`, after its file has been copied.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if there is no `init`, or if it has begun already.
    pub fn begin_init(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        start: StartAddress,
        archive_size: u64,
    ) -> Result<(), Error> {
        let init = self.table.find(ProgramNumber::INIT.get());
        match init.and_then(|place| self.table.get(place)) {
            Some(program) if program.state == State::New => {}
            _ => return Err(Error::NotAllowed),
        }
        let place = init.ok_or(Error::NotAllowed)?;
        self.begin(outside, place, start, archive_size)
    }

    /// Returns whether `init` has ended. Then all other programs end too. The root program
    /// can stop at once, because nobody is left who needs the RAM. If it goes on with
    /// [`step`](Self::step), nothing is left of any program at the end.
    #[must_use]
    pub const fn is_over(&self) -> bool {
        self.init_ending.is_some()
    }

    /// Returns how `init` has ended, as soon as [`is_over`](Self::is_over) is true. The root
    /// program writes that to the serial port.
    #[must_use]
    pub const fn init_ending(&self) -> Option<Ending> {
        self.init_ending
    }

    /// Handles one message, which can also be a page fault or another fault.
    ///
    /// A request gets one answer through `outside`, now or in a later call. If none has come
    /// when this function returns, the loop keeps the request. Before the loop passes on a
    /// request, it answers the kept one of the same program with [`Error::Gone`]. Here, that
    /// one is then forgotten too. A fault does not end a kept request.
    ///
    /// Afterwards, there can be work for [`step`](Self::step).
    ///
    /// A fault gets [`Answers::resume`], or nothing if the Thread has been destroyed.
    ///
    /// If a capability has arrived, its slot is empty afterwards. A badge that
    /// [`Badge::from_raw`] refuses does not get here: the loop answers
    /// [`Error::NotAllowed`], like that of every other server.
    pub fn handle(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        badge: Badge,
        message: &Message,
    ) {
        match badge {
            Badge::Request(number) => {
                let reply = match self.request(outside, number, message) {
                    Ok(None) => return,
                    Ok(Some(reply)) => reply,
                    Err(error) => error.into(),
                };
                reply.send(outside.answers, number);
            }
            // The kernel sends no capability with a fault.
            Badge::Fault { program, .. } => self.fault(outside, program, message),
        }
    }

    /// Returns where the program with this number is, if it runs and nothing is about to take its
    /// place. Only then does the root program do something in its name.
    fn running(&self, number: ProgramNumber) -> Option<Place> {
        let place = self.table.running(number.get())?;
        let is_replaced = self.table.get(place)?.replacement.is_some();
        (!is_replaced).then_some(place)
    }

    /// Handles a fault. Its words are the number of the fault, the address, the code of the
    /// processor, and the address of the instruction.
    fn fault(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        number: ProgramNumber,
        message: &Message,
    ) {
        let Some(place) = self.running(number) else {
            return;
        };
        let [fault, address, code, instruction] = message.words;
        // Processors number their faults with 8 bits.
        let fault = u8::try_from(fault).unwrap_or(u8::MAX);
        let address = if fault == Crash::FORBIDDEN_ACCESS {
            let access = wanted_access(code);
            let outcome = outside
                .memory
                .fault(outside.machine, place, address, access);
            if outcome == Outcome::Continue {
                outside.answers.resume(number);
                return;
            }
            address
        } else {
            0
        };
        // With these addresses, it is never `None`.
        let crash = Crash::new(fault, address, instruction);
        let ending = crash.map_or(Ending::Stopped, Ending::Crashed);
        self.end(outside, place, ending);
    }

    /// Carries out one request.
    ///
    /// # Errors
    /// The one that is the answer.
    fn request(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        number: ProgramNumber,
        message: &Message,
    ) -> Result<Now, Error> {
        let caller = self.running(number);
        // The loop has ended the kept request of this program.
        if let Some(place) = caller {
            self.table.drop_kept(place);
        }
        let decoded = Request::decode(message);
        // Only `listen` wants a capability.
        let is_wanted = caller.is_some() && matches!(decoded, Ok(Request::Listen { .. }));
        if message.capability.is_some() && !is_wanted {
            outside.machine.discard_arrived();
        }
        let caller = caller.ok_or(Error::Gone)?;
        let label = Label::from_raw(message.label);
        if label.is_some_and(|label| label.protocol == protocol::memory::NUMBER) {
            let request = protocol::memory::Request::decode(message)?;
            let Outside {
                memory, machine, ..
            } = outside;
            let answer = memory.request(*machine, caller, request, &self.table)?;
            return Ok(Some(Reply {
                message: answer.encode(),
                capability: None,
            }));
        }
        let now = self.carry_out(outside, caller, decoded?)?;
        if now.is_none() {
            outside.answers.keep(caller, number);
        }
        Ok(now)
    }

    /// Carries out one request of protocol 2.
    ///
    /// # Errors
    /// The one that is the answer.
    fn carry_out(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        request: Request,
    ) -> Result<Now, Error> {
        let answer = match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Create {
                limit,
                priority,
                avx512,
            } => {
                let own = self.table.caller(caller)?;
                if priority > own.priority {
                    return Err(Error::NotAllowed);
                }
                if avx512 && !outside.machine.has_avx512() {
                    return Err(Error::NotFound);
                }
                let program = self.create(outside, Some(caller), limit, priority, avx512)?;
                Answer::Create { program }
            }
            Request::Fill {
                program,
                target,
                source,
                access,
            } => {
                let place = self.table.new_child(caller, program)?;
                let fill = Fill {
                    target,
                    source,
                    access,
                };
                outside.memory.fill(outside.machine, place, caller, fill)?;
                Answer::Fill
            }
            Request::Allow {
                program,
                permission,
                name,
            } => {
                let program = program.ok_or(Error::NotFound)?;
                let place = self.table.new_child(caller, program.get())?;
                if !self.table.caller(caller)?.may_pass_on(permission, &name) {
                    return Err(Error::NotAllowed);
                }
                self.table.caller_mut(place)?.allow(permission, name)?;
                Answer::Allow
            }
            Request::Begin {
                program,
                start,
                argument,
            } => {
                let place = self.table.new_child(caller, program)?;
                self.begin(outside, place, start, argument)?;
                Answer::Begin
            }
            Request::Exit { code } => {
                self.end(outside, caller, Ending::Exited { code });
                // Only another program can still wait for this, with a borrowed capability.
                return Err(Error::Gone);
            }
            Request::Stop { program } => {
                let place = self.table.child(caller, program)?;
                self.end(outside, place, Ending::Stopped);
                Answer::Stop
            }
            Request::Wait { program } => return self.wait(outside.memory, caller, program),
            Request::Make { kind } => return self.make(outside, caller, kind).map(Some),
            Request::Offer { name } => return self.offer(outside, caller, name).map(Some),
            Request::Connect { name } => {
                return self.connect(outside.machine, caller, &name).map(Some);
            }
            Request::ConnectLater { name } => {
                return self.connect_later(outside.machine, caller, name);
            }
            Request::Listen { .. } => {
                self.listen(outside.machine, caller)?;
                Answer::Listen
            }
            Request::Watch { program } => {
                self.watch(caller, program)?;
                Answer::Watch
            }
            Request::NextGone => Answer::NextGone {
                program: self.table.next_news(caller),
            },
            Request::GivePorts { program, ports } => {
                let place = self.table.new_child(caller, program)?;
                self.table.needs_init(caller)?;
                let program = self.table.caller_mut(place)?;
                if program.has_ports {
                    return Err(Error::AlreadyExists);
                }
                program.has_ports = true;
                outside.machine.give_ports(place, ports);
                Answer::GivePorts
            }
            Request::GiveMorePorts { program, ports } => {
                let place = self.table.new_child(caller, program)?;
                self.table.needs_init(caller)?;
                let index = self.table.caller_mut(place)?.add_ports()?;
                outside.machine.give_more_ports(place, index, ports);
                Answer::GiveMorePorts
            }
            Request::Unwatch { program } => {
                self.unwatch(caller, program);
                Answer::Unwatch
            }
            Request::GiveInterrupt { program, interrupt } => {
                let place = self.table.new_child(caller, program)?;
                self.table.needs_init(caller)?;
                let index = self.table.caller_mut(place)?.add_interrupt(interrupt)?;
                outside.machine.give_interrupt(place, index, interrupt);
                Answer::GiveInterrupt
            }
            Request::GiveMemory { program, range } => {
                let place = self.table.new_child(caller, program)?;
                self.table.needs_init(caller)?;
                if !outside.memory.has_device_memory(range) {
                    return Err(Error::NotFound);
                }
                self.table.add_grant(place, range)?;
                Answer::GiveMemory
            }
            Request::Screen => {
                self.table.needs_init(caller)?;
                Answer::Screen {
                    screen: self.computer.screen,
                }
            }
            Request::SetName { program, name } => {
                let place = self.table.new_child(caller, program)?;
                self.table.caller_mut(place)?.name = Some(name);
                Answer::SetName
            }
            Request::AllowInspect { program } => {
                let place = self.table.new_child(caller, program)?;
                self.needs_inspect(caller)?;
                self.table.caller_mut(place)?.may_inspect = true;
                Answer::AllowInspect
            }
            Request::NextProgram { after } => Answer::NextProgram {
                program: self.next_program(outside.memory, caller, after)?,
            },
            Request::NameOf { program } => {
                self.needs_inspect(caller)?;
                let place = self.table.find(program).ok_or(Error::NotFound)?;
                Answer::NameOf {
                    name: self.table.get(place).and_then(|program| program.name),
                }
            }
            Request::Memory => Answer::Memory(self.overview(outside.memory, caller)?),
            Request::ClockRate => Answer::ClockRate(self.computer.clock),
            Request::Creator { program } => Answer::Creator {
                creator: self.creator_of(caller, program)?,
            },
            Request::MayConnect { program, name } => Answer::MayConnect {
                is_allowed: self.client_may_connect(caller, program, &name)?,
            },
            Request::PciArea => {
                self.table.needs_init(caller)?;
                Answer::PciArea {
                    area: self.computer.pci,
                }
            }
            Request::PowerOff => {
                self.table.needs_init(caller)?;
                Answer::PowerOff(self.computer.power_off)
            }
            Request::BootDisk => {
                self.table.needs_init(caller)?;
                Answer::BootDisk {
                    id: self.computer.boot_disk,
                }
            }
            Request::KernelText { place } => {
                self.table.needs_init(caller)?;
                self.computer.text_from(place)
            }
            Request::DeviceIsOff { program } => {
                self.table.needs_init(caller)?;
                // Its memory is free a little before it has ended.
                if self.table.is_ending(program) && outside.memory.has_driver(program) {
                    return Err(Error::NotAllowed);
                }
                Answer::DeviceIsOff {
                    pages: outside.memory.device_is_off(outside.machine, program)?,
                }
            }
            Request::GiveShare { program, amount } => {
                let place = self.table.new_child(caller, program)?;
                self.table.needs_init(caller)?;
                self.give_share(outside.machine, place, amount)?;
                Answer::GiveShare
            }
            Request::TimeOf { program } => Answer::TimeOf {
                time: self.time_of(outside.machine, caller, program)?,
            },
            Request::GiveDevice {
                program,
                place: device,
            } => {
                let place = self.table.new_child(caller, program)?;
                self.table.needs_init(caller)?;
                let number = self.table.caller(place)?.number;
                let is_ending = |number| self.table.is_ending(number);
                let (memory, machine) = (&mut *outside.memory, &mut *outside.machine);
                Answer::GiveDevice {
                    is_limited: memory.give_device(machine, place, number, device, is_ending)?,
                }
            }
            Request::InterruptMessage { interrupt } => {
                let device = outside.memory.device(caller).ok_or(Error::NotAllowed)?;
                if !self.table.caller(caller)?.has_interrupt(interrupt.get()) {
                    return Err(Error::NotAllowed);
                }
                let (address, value) = outside.machine.interrupt_message(interrupt, device);
                Answer::InterruptMessage { address, value }
            }
            Request::MarkUntrusted { program } => {
                let place = self.table.new_child(caller, program)?;
                if !outside.machine.can_protect() {
                    return Err(Error::NotFound);
                }
                let program = self.table.caller_mut(place)?;
                if !program.is_untrusted {
                    program.is_untrusted = true;
                    outside.machine.distrust(place);
                }
                Answer::MarkUntrusted
            }
            Request::IsUntrusted { program } => Answer::IsUntrusted {
                is_untrusted: self.is_untrusted(caller, program)?,
            },
            Request::AllowCopies { program } => {
                let place = self.table.new_child(caller, program)?;
                self.needs_copies(caller)?;
                self.table.caller_mut(place)?.may_copy = true;
                Answer::AllowCopies
            }
            Request::CreateHere { priority, avx512 } => {
                self.can_copy(outside.memory, caller)?;
                if priority > self.table.caller(caller)?.priority {
                    return Err(Error::NotAllowed);
                }
                if avx512 && !outside.machine.has_avx512() {
                    return Err(Error::NotFound);
                }
                Answer::CreateHere {
                    program: self.create_here(outside, caller, priority, avx512)?,
                }
            }
            Request::Copy { begun } => self.copy(outside, caller, begun)?,
            Request::Become {
                program,
                start,
                argument,
                signals,
            } => {
                let contents = Contents {
                    program,
                    start,
                    argument,
                    signals,
                };
                self.replace(outside, caller, contents)?;
                // As for `exit`.
                return Err(Error::Gone);
            }
            Request::WaitNow { program, keep } => {
                self.wait_now(outside.memory, caller, program, keep)?
            }
            Request::Handle { signals, program } => {
                self.handle_signals(outside, caller, signals, program)?
            }
            Request::SendSignal { to, signal } => self.send_signal(outside, caller, to, signal)?,
            Request::NextSignal { of } => self.next_signal(caller, of)?,
            Request::SetGroup { program, group } => self.set_group(caller, program, group)?,
            Request::GroupOf { program } => self.group_of(caller, program)?,
        };
        Ok(Some(answer.into()))
    }

    /// Makes a new program. The caller has checked who may do that.
    ///
    /// If its creator is untrusted, so is the new one. Its Thread gets the mark here, and not
    /// only when it starts. So no way to start it can forget that.
    ///
    /// # Errors
    /// - [`Error::LimitReached`] if there is no free place, or if the creator has less left
    ///   of its own limit.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    fn create(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        creator: Option<Place>,
        limit: Limit,
        priority: Priority,
        avx512: bool,
    ) -> Result<ProgramNumber, Error> {
        let (place, number) = self.next_free()?;
        let memory = &mut *outside.memory;
        memory.create(outside.machine, place, limit, creator)?;
        let thread = NewThread {
            number,
            priority,
            avx512,
        };
        self.make_objects(outside, place, creator, Some(limit), thread)
    }

    /// Returns the place and the number of the next program.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if there is no free place, or no number any more.
    fn next_free(&self) -> Result<(Place, ProgramNumber), Error> {
        let place = self.table.free().ok_or(Error::LimitReached)?;
        // The numbers are enough for 89 years with 100,000 new programs per second.
        let number = ProgramNumber::new(self.next_number).filter(|number| *number != CLEANER);
        Ok((place, number.ok_or(Error::LimitReached)?))
    }

    /// Makes the objects of a new program whose memory is ready, and notes the program. Without a
    /// limit, it has joined the pot of its creator.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`] if it has no memory, which does not happen.
    fn make_objects(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
        creator: Option<Place>,
        limit: Option<Limit>,
        thread: NewThread,
    ) -> Result<ProgramNumber, Error> {
        let NewThread {
            number, priority, ..
        } = thread;
        let frames = outside.memory.object_frames(place);
        let frames = frames.ok_or(Error::OutOfMemory)?;
        let added = match (limit, creator) {
            (None, Some(creator)) => self.table.add_here(number, creator, priority),
            (limit, _) => limit.and_then(|limit| self.table.add(number, creator, limit, priority)),
        };
        debug_assert_eq!(added, Some(()), "{place:?} is not free");
        outside.machine.make_thread(frames.thread, place, thread);
        outside.machine.make_endpoint(frames.objects, place);
        outside.machine.give_root(place, number);
        if let Some(program) = self.table.get_mut(place) {
            program.avx512 = thread.avx512;
            if program.is_untrusted {
                outside.machine.distrust(place);
            }
        }
        self.next_number = self.next_number.saturating_add(1);
        Ok(number)
    }

    /// Starts a program. The caller has checked that it is new. If a signal waits that it does not
    /// handle, it ends at once instead.
    ///
    /// It gets the mark as untrusted if its creator has it by now. That one could have prepared it
    /// before, and filled it afterwards.
    ///
    /// # Errors
    /// [`Error::Gone`] if there is no program at this place, or if it has no share.
    fn begin(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
        start: StartAddress,
        argument: u64,
    ) -> Result<(), Error> {
        let program = self.table.caller_mut(place)?;
        // It has one from the moment when it was made.
        let share = program.share.ok_or(Error::Gone)?;
        if let Some(signal) = fatal(program.pending, program.handled) {
            self.end(outside, place, Ending::Signalled(signal));
            return Ok(());
        }
        program.pending = program.pending.common(program.handled);
        program.state = State::Running;
        let creator = program.creator;
        let creator = creator.and_then(|creator| self.table.get_mut(creator));
        let is_untrusted = creator.is_some_and(|creator| {
            creator.begun = creator.begun.saturating_add(1);
            creator.is_untrusted
        });
        let program = self.table.caller_mut(place)?;
        #[cfg(test)]
        {
            program.has_begun_in_trust = !is_untrusted;
        }
        if is_untrusted && !program.is_untrusted {
            program.is_untrusted = true;
            outside.machine.distrust(place);
        }
        outside.machine.use_share(place, share);
        outside.machine.start(place, start, STACK_END, argument);
        Ok(())
    }
}
