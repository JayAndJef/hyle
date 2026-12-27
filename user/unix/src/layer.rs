//! What the layer knows, and the loop that carries out each request of the library.
//!
//! # Waiting
//! The layer never uses a request that waits, because the program could not hear a signal then.
//! Each request here is a function that tries, and returns a [`Step`]: done, or not yet. In the
//! second case, [`call`] waits for the one Notification of the program, and tries again.
//!
//! **No signal may get lost between the two.** Before [`call`] waits, it looks for signals to
//! handle, and that uses up what the Notification has got, also from a server. Then it tries again
//! instead of waiting ([`Layer::was_signalled`]).
//!
//! # Handlers
//! A handler for a signal can use the library itself, and can jump out of it with `longjmp`. So
//! [`call`] runs it only at places where nobody uses the [`Layer`], and where nothing that must
//! be given back is on the stack.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use abi::SlotName;
use protocol::programs::{Recipients, Signal, SignalSet, StartAddress};
use protocol::start_page::UnixStart;
use protocol::{Error, Failure, Name, ProgramNumber};
use runtime::links::{Link, Links};
use runtime::root::{Root, RootCalls};
use runtime::slots::FreeSlots;

use crate::caller::Caller;
use crate::errno::{About, Answer, Errno, word};
use crate::memory::Ranges;
use crate::numbers::request;
use crate::programs::{self, Ended, Forked};
use crate::sending::NO_STACK;
use crate::signals::{self, Info, Next, RESTART, Signals};
use crate::table::{Open, Table};
use crate::time::Clock;

/// What the layer needs of the computer, apart from requests to servers.
pub trait Machine: Copy {
    /// Puts a second capability for the Notification into a free slot. The program can tell its
    /// signals from those of others.
    fn make_mark(&self, notification: SlotName, mark: SlotName);

    /// Waits until somebody signals the Notification. Returns at once if that has happened since
    /// the last time.
    fn wait(&self, notification: SlotName);

    /// Returns whether somebody else has signalled the Notification since the last time.
    fn has_signal(&self, notification: SlotName, mark: SlotName) -> bool;

    /// Returns the counter of the processor.
    fn counter(&self) -> u64;

    /// Calls a handler of the program, on another stack if there is one.
    fn run_handler(&self, call: &HandlerCall);

    /// Lets other programs run.
    fn pass_time(&self);

    /// Returns about where the stack of the program is at the moment.
    fn stack_pointer(&self) -> u64;

    /// Ends the program.
    fn exit(&self, code: u64) -> !;

    /// Carries out `work`, which copies the memory of the program. It returns twice: in the
    /// original after the work, and in the copy when that begins.
    fn fork(&self, work: &mut dyn FnMut() -> i64) -> Forked;

    /// Returns where a copy begins. `None` if there is no such place.
    fn start_of_copies(&self) -> Option<StartAddress>;
}

/// How a handler is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandlerCall {
    /// Its address.
    pub handler: u64,
    /// The signal.
    pub signal: Signal,
    /// The end of the stack to use, or `None` for the one that is in use.
    pub stack: Option<u64>,
    /// What is blocked outside of the handler.
    pub blocked: SignalSet,
    /// What it learns about the signal.
    pub info: Info,
}

/// How far a request has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// It is done, with this answer.
    Done(Answer),
    /// It has to wait, at most until this time in nanoseconds since the start of the computer.
    Wait(Option<u64>),
}

impl From<Answer> for Step {
    fn from(answer: Answer) -> Self {
        Self::Done(answer)
    }
}

/// What a request keeps from one try to the next. It has nothing that must be given back.
#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    /// How many bytes have been read or written.
    pub count: u64,
    /// When the request gives up, in nanoseconds since the start of the computer.
    pub deadline: Option<u64>,
    /// Whether [`deadline`](Self::deadline) has been worked out.
    pub has_begun: bool,
    /// What was blocked before the request has changed that for its own time.
    pub blocked: Option<SignalSet>,
}

/// A stack for handlers, as `sigaltstack` has set it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HandlerStack {
    /// Its first address.
    pub start: u64,
    /// 2 if it is switched off.
    pub flags: u32,
    /// Its size in bytes.
    pub size: u64,
}

/// Everything that the layer knows about its program.
#[derive(Debug)]
pub struct Layer<C: 'static, M> {
    /// The root program.
    pub root: Root<C>,
    /// The servers.
    pub links: Links<C>,
    /// The computer.
    pub machine: M,
    /// The free slots.
    pub slots: FreeSlots,
    /// The only thing for which the program waits.
    pub notification: SlotName,
    /// The same Notification, for looking without waiting.
    pub mark: SlotName,
    /// The servers that signal the Notification when a stream is ready. The next server with the
    /// same name does not know it yet.
    pub listening: Vec<(Name, ProgramNumber)>,
    /// The number of the program.
    pub program: ProgramNumber,
    /// The number of its creator.
    pub creator: ProgramNumber,
    /// The programs that it has started, and whose end it has not asked for.
    pub children: Vec<ProgramNumber>,
    /// Whether it can have others, which it has started before `exec`.
    pub has_unknown: bool,
    /// Those that have ended, if the layer had to fetch their results early.
    pub ended: Vec<Ended>,
    /// The folder of the program that `posix_spawn` prepares, if an action has changed it.
    pub elsewhere: Option<String>,
    /// What was opened for that program.
    pub opened: Vec<Open>,
    /// The terminal of the session.
    pub terminal: Option<Name>,
    /// The descriptors.
    pub table: Table,
    /// The settings for signals.
    pub signals: Signals,
    /// Signals that the layer itself has made: that of the alarm, and `SIGPIPE`.
    pub own_signals: SignalSet,
    /// Whether a signal can wait at the root program.
    pub must_look: bool,
    /// Whether something has happened since the last try of a request for which nobody signals the
    /// Notification again: [`Machine::has_signal`] has used up a signal, which can have been that
    /// of a server, or the alarm has come.
    pub was_signalled: bool,
    /// What the root program thinks that this program handles.
    pub told: SignalSet,
    /// The stack for handlers.
    pub handler_stack: HandlerStack,
    /// The time, and the alarm.
    pub clock: Clock,
    /// The addresses of `mmap`.
    pub ranges: Ranges,
    /// What `umask` was set to.
    pub umask: u32,
    /// The size of the stack in bytes.
    pub stack_size: u64,
}

/// What has happened while the layer looked for signals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ran {
    /// No handler has run.
    None,
    /// All that have run want the request to go on.
    Restart,
    /// One wants it to end.
    Interrupt,
}

impl<C: RootCalls, M: Machine> Layer<C, M> {
    /// Begins with what the program has got, without descriptors.
    ///
    /// # Errors
    /// Those of the root program.
    pub fn new(root: Root<C>, machine: M, start: &UnixStart) -> Result<Self, Failure> {
        let mut slots = FreeSlots::new();
        let (notification, mark) = Self::make_notification(root, machine, &mut slots)?;
        let signals = Signals::new(start.ignored, start.blocked);
        let told = signals.known_to_root();
        root.handle(told, None)?;
        Ok(Self {
            root,
            links: Links::new(root),
            machine,
            slots,
            notification,
            mark,
            listening: Vec::new(),
            program: start.program,
            creator: start.creator,
            children: Vec::new(),
            has_unknown: true,
            ended: Vec::new(),
            elsewhere: None,
            opened: Vec::new(),
            terminal: start.terminal,
            table: Table::new(),
            signals,
            own_signals: SignalSet::EMPTY,
            must_look: true,
            was_signalled: false,
            told,
            handler_stack: HandlerStack {
                flags: NO_STACK,
                ..HandlerStack::default()
            },
            clock: Clock::new(start.alarm, start.interval),
            ranges: Ranges::new(),
            umask: start.umask,
            stack_size: 0,
        })
    }

    /// Makes the Notification of the program, with its second capability.
    fn make_notification(
        root: Root<C>,
        machine: M,
        slots: &mut FreeSlots,
    ) -> Result<(SlotName, SlotName), Failure> {
        let notification = root.make_notification(slots)?;
        let mark = slots.take().ok_or(Error::LimitReached)?;
        machine.make_mark(notification, mark);
        root.listen(notification)?;
        Ok((notification, mark))
    }

    /// Makes the layer of a copy usable: it has a number of its own, and neither connections nor
    /// slots.
    ///
    /// # Errors
    /// Those of the root program.
    pub fn begin_copy(&mut self, program: ProgramNumber) -> Result<(), Failure> {
        self.links = Links::new(self.root);
        self.slots = FreeSlots::new();
        (self.notification, self.mark) =
            Self::make_notification(self.root, self.machine, &mut self.slots)?;
        self.listening.clear();
        self.creator = self.program;
        self.program = program;
        self.children.clear();
        self.has_unknown = false;
        self.ended.clear();
        self.own_signals = SignalSet::EMPTY;
        self.must_look = true;
        // POSIX: a copy has no alarm.
        self.clock.forget_alarm();
        Ok(())
    }

    /// Tries to carry out one request.
    fn attempt(
        &mut self,
        caller: Caller,
        number: u64,
        arguments: [u64; 6],
        progress: &mut Progress,
    ) -> Step {
        if let Some(step) = self.attempt_io(caller, number, arguments, progress) {
            return step;
        }
        if let Some(answer) = self.attempt_files(caller, number, arguments) {
            return answer.into();
        }
        if let Some(answer) = self.attempt_memory(caller, number, arguments) {
            return answer.into();
        }
        if let Some(step) = self.attempt_signals(caller, number, arguments, progress) {
            return step;
        }
        if let Some(step) = self.attempt_time(caller, number, arguments, progress) {
            return step;
        }
        if let Some(step) = self.attempt_programs(caller, number, arguments, progress) {
            return step;
        }
        if let Some(answer) = self.attempt_terminal(caller, number, arguments) {
            return answer.into();
        }
        let step = self.attempt_system(caller, number, arguments, progress);
        step.unwrap_or(Step::Done(Err(Errno::ENOSYS)))
    }

    /// Returns the link to a service.
    ///
    /// # Errors
    /// `EIO` if there are too many, which cannot be with the few that the layer knows.
    pub fn link(&self, service: Name) -> Result<&Link<C>, Errno> {
        self.links.get(service).map_err(|_| Errno::EIO)
    }

    /// Makes sure that a server signals when a stream is ready.
    ///
    /// # Errors
    /// Those of the server.
    pub fn listen_to(&mut self, service: Name) -> Result<(), Errno> {
        let link = self.link(service)?;
        let is_known = |server| self.listening.contains(&(service, server));
        if link.server().is_some_and(is_known) {
            return Ok(());
        }
        let listen = link.listen_to_streams(self.notification);
        listen.map_err(|failure| About::Other.errno(failure))?;
        let server = link.server().ok_or(Errno::EIO)?;
        self.listening.retain(|(one, _)| *one != service);
        self.listening.push((service, server));
        Ok(())
    }

    /// Looks whether a server has ended. If so, everything that was open there is lost, and the
    /// next request goes to the next server with this name.
    pub(crate) fn note_end(&mut self, service: Name) -> bool {
        let has_ended = self.links.get(service).is_ok_and(Link::has_ended);
        if has_ended {
            self.links.reset(service);
            self.table.lose(service);
        }
        has_ended
    }

    /// Tells the root program which signals must not end this program, if that has changed.
    pub fn tell_root(&mut self) {
        let known = self.signals.known_to_root();
        if known == self.told {
            return;
        }
        // If a signal waits that is not among them any more, the program ends here. That is
        // what it wants.
        if self.root.handle(known, None).is_ok() {
            self.told = known;
        }
    }

    /// Changes the blocked signals, and returns those from before.
    pub fn block(&mut self, set: SignalSet) -> SignalSet {
        // A default signal that waits would end the program in `tell_root`, before one with a
        // handler that waits too can run. Their order is open in POSIX.
        let before = self.signals.block(set);
        self.must_look = true;
        self.tell_root();
        before
    }

    /// Makes the signal of the alarm if its time has come.
    pub(crate) fn note_alarm(&mut self) {
        if self.take_alarm()
            && let Some(alarm) = Signal::new(signals::ALARM)
        {
            self.own_signals = self.own_signals.with(alarm);
            // A request can wait for this signal although it is blocked.
            self.was_signalled = true;
        }
    }

    /// Takes the next signal that is not blocked, and decides what happens. `None` if there is
    /// none.
    fn next_signal(&mut self) -> Option<Next> {
        self.note_alarm();
        let open = self.signals.open();
        if let Some(signal) = self.own_signals.common(open).lowest() {
            self.own_signals = self.own_signals.without(signal);
            return Some(self.signals.take(signal));
        }
        if self.machine.has_signal(self.notification, self.mark) {
            self.must_look = true;
            self.was_signalled = true;
        }
        if !self.must_look {
            return None;
        }
        let (signal, _) = self.root.next_signal(open).unwrap_or_default();
        if signal.is_none() {
            self.must_look = false;
        }
        signal.map(|signal| self.signals.take(signal))
    }

    /// Ends the program by a signal.
    pub fn end_by(&mut self, signal: Signal) {
        let known = self.told.without(signal);
        // Signal 17 and others that end nobody never come here.
        let _ = self.root.handle(known, None);
        let program = Recipients::Program(self.program.get());
        let _ = self.root.send_signal(program, Some(signal));
    }

    /// Returns the stack for a handler, if the program wants one of its own for it.
    fn stack_for(&self, flags: u64) -> Option<u64> {
        /// `SA_ONSTACK`.
        const ON_STACK: u64 = 0x0800_0000;
        let has_one = self.handler_stack.flags & NO_STACK == 0;
        let is_on = flags & ON_STACK != 0 && has_one && !self.is_on_handler_stack();
        let end = self
            .handler_stack
            .start
            .saturating_add(self.handler_stack.size);
        is_on.then_some(end & !15)
    }
}

/// Carries out one request of the library, and returns the word for it.
///
/// `layer` is not borrowed while the program waits or a handler runs.
pub fn call<C: RootCalls, M: Machine>(
    layer: &RefCell<Layer<C, M>>,
    caller: Caller,
    number: u64,
    arguments: [u64; 6],
) -> i64 {
    if number == request::FORK {
        let answer = programs::fork(layer);
        run_handlers(layer);
        return answer;
    }
    // As if the signal had come before the request, so it does not interrupt it.
    if fetches_children(number) {
        run_handlers(layer);
    }
    let mut progress = Progress::default();
    let answer = loop {
        let step = {
            let mut layer = layer.borrow_mut();
            // The try looks at everything, so older signals do not matter.
            layer.was_signalled = false;
            layer.attempt(caller, number, arguments, &mut progress)
        };
        let deadline = match step {
            Step::Done(answer) => break answer,
            Step::Wait(deadline) => deadline,
        };
        match run_handlers(layer) {
            Ran::None => {}
            Ran::Restart if goes_on(number) => continue,
            Ran::Restart | Ran::Interrupt => break interrupted(&progress),
        }
        let (machine, notification) = {
            let mut layer = layer.borrow_mut();
            if layer.was_signalled {
                continue;
            }
            if !layer.set_alarm(deadline) {
                // Without the clock, nobody would wake this program up.
                layer.machine.pass_time();
                continue;
            }
            (layer.machine, layer.notification)
        };
        machine.wait(notification);
        // What has signalled is not known, so everything is looked at again.
        layer.borrow_mut().must_look = true;
        if fetches_children(number) {
            match run_handlers(layer) {
                Ran::Interrupt => break interrupted(&progress),
                Ran::None | Ran::Restart => {}
            }
        }
    };
    if looks(number) {
        run_handlers(layer);
    }
    if let Some(before) = progress.blocked {
        { layer.borrow_mut() }.block(before);
        run_handlers(layer);
    }
    word(answer)
}

/// Returns the answer of a request that a signal has interrupted.
fn interrupted(progress: &Progress) -> Answer {
    if progress.count > 0 {
        return Ok(progress.count);
    }
    Err(Errno::EINTR)
}

/// Returns whether a request goes on after a handler with `SA_RESTART`. All others end, because
/// Linux does so, and POSIX demands it for some of them.
const fn goes_on(number: u64) -> bool {
    matches!(
        number,
        request::READ
            | request::READV
            | request::WRITE
            | request::WRITEV
            | request::WAIT4
            | request::WAITID
            | request::OPEN
            | request::OPENAT
            | request::IOCTL
    )
}

/// Returns whether a request fetches the results of children.
///
/// For these, handlers run before the first try, and not at the end. **A handler that jumps away
/// at the end would lose the result for good,** because nobody can ask for it again. `bash` does
/// that in `wait`, and then waits for ever. Linux has the same gap, but there it is far smaller.
const fn fetches_children(number: u64) -> bool {
    matches!(number, request::WAIT4 | request::WAITID)
}

/// Returns whether handlers can run at the end of a request. The others are so short that
/// looking would take longer than the request, or the library does not expect it there.
const fn looks(number: u64) -> bool {
    !fetches_children(number)
        && !matches!(
            number,
            request::GETPID
                | request::GETTID
                | request::GETUID
                | request::GETEUID
                | request::GETGID
                | request::GETEGID
                | request::UMASK
                | request::MMAP
                | request::MUNMAP
                | request::MPROTECT
                | request::MADVISE
                | request::MREMAP
                | request::BRK
                | request::FUTEX
                | request::SET_TID_ADDRESS
                | request::HYLE_ZONE
        )
}

/// Runs the handlers of all signals that have come and are not blocked. Ends the program if one
/// of them has none.
fn run_handlers<C: RootCalls, M: Machine>(layer: &RefCell<Layer<C, M>>) -> Ran {
    let mut ran = Ran::None;
    loop {
        // The value must be gone before the handler runs, which can use the layer.
        let next = { layer.borrow_mut().next_signal() };
        match next {
            None => return ran,
            Some(Next::Drop) => {}
            Some(Next::End(signal)) => { layer.borrow_mut() }.end_by(signal),
            Some(Next::Run {
                signal,
                action,
                before,
            }) => {
                let (machine, stack, info) = {
                    let mut layer = layer.borrow_mut();
                    layer.tell_root();
                    let stack = layer.stack_for(action.flags);
                    (layer.machine, stack, layer.info(signal))
                };
                machine.run_handler(&HandlerCall {
                    handler: action.handler,
                    signal,
                    stack,
                    blocked: before,
                    info,
                });
                { layer.borrow_mut() }.block(before);
                let restarts = action.flags & RESTART != 0;
                ran = match ran {
                    Ran::None | Ran::Restart if restarts => Ran::Restart,
                    _ => Ran::Interrupt,
                };
            }
        }
    }
}
