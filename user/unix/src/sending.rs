//! The requests about signals: `sigaction`, `sigprocmask`, `kill` and their relatives.

use protocol::Failure;
use protocol::programs::{Recipients, Signal, SignalSet};
use runtime::root::RootCalls;

use crate::caller::Caller;
use crate::errno::{About, Answer, Errno};
use crate::layer::{HandlerStack, Layer, Machine, Progress, Step};
use crate::numbers::request;
use crate::signals::{Action, FIXED, Info, STOPPING};
use crate::time::Timespec;

/// `SS_ONSTACK`: a handler uses the stack at the moment.
const IN_USE: u32 = 1;
/// `SS_DISABLE`.
pub(crate) const NO_STACK: u32 = 2;
/// `MINSIGSTKSZ`.
const SMALLEST_STACK: u64 = 2_048;

/// Reads the number of a signal.
fn signal(number: u64) -> Result<Signal, Errno> {
    Signal::new(number & 0xffff_ffff).ok_or(Errno::EINVAL)
}

impl<C: RootCalls, M: Machine> Layer<C, M> {
    /// `sigaction`.
    fn set_action(&mut self, caller: Caller, [number, new, old]: [u64; 3]) -> Answer {
        let signal = signal(number)?;
        let new = caller.read_some::<Action>(new);
        if new.is_some() && FIXED.has(signal) {
            return Err(Errno::EINVAL);
        }
        caller.write_some(old, self.signals.action(signal));
        let Some(new) = new else {
            return Ok(0);
        };
        self.signals.set_action(signal, new);
        if self.signals.drops(signal) {
            // POSIX: one that waits is forgotten.
            self.own_signals = self.own_signals.without(signal);
            let _ = self.root.next_signal(SignalSet::of(signal));
        }
        self.tell_root();
        self.must_look = true;
        Ok(0)
    }

    /// `sigprocmask`.
    fn set_blocked(&mut self, caller: Caller, [how, new, old]: [u64; 3]) -> Answer {
        let before = self.signals.blocked();
        // Both can be the same place.
        let new = caller.read_some::<u64>(new).map(SignalSet);
        caller.write_some(old, before.0);
        let Some(new) = new else {
            return Ok(0);
        };
        let set = match how & 0xffff_ffff {
            0 => SignalSet(before.0 | new.0),
            1 => before.minus(new),
            2 => new,
            _ => return Err(Errno::EINVAL),
        };
        self.block(set);
        Ok(0)
    }

    /// Blocks other signals for the time of one request, if the program has given a set.
    pub(crate) fn change_blocked(&mut self, caller: Caller, set: u64, progress: &mut Progress) {
        if progress.blocked.is_none()
            && let Some(set) = caller.read_some::<u64>(set)
        {
            progress.blocked = Some(self.block(SignalSet(set)));
        }
    }

    /// Returns all signals that wait.
    fn waiting(&self) -> Result<SignalSet, Errno> {
        let waiting = self.root.next_signal(SignalSet::EMPTY);
        let (_, waiting) = waiting.map_err(|failure| About::Program.errno(failure))?;
        Ok(SignalSet(waiting.0 | self.own_signals.0))
    }

    /// `sigtimedwait`.
    fn wait_for_signal(
        &mut self,
        caller: Caller,
        [set, info, pause]: [u64; 3],
        progress: &mut Progress,
    ) -> Result<Step, Errno> {
        let set = SignalSet(caller.read(set)).minus(FIXED);
        // The alarm is one of the signals.
        self.note_alarm();
        let signal = match self.own_signals.common(set).lowest() {
            Some(signal) => {
                self.own_signals = self.own_signals.without(signal);
                Some(signal)
            }
            None => {
                let next = self.root.next_signal(set);
                next.map_err(|failure| About::Program.errno(failure))?.0
            }
        };
        if let Some(signal) = signal {
            caller.write_some(info, self.info(signal));
            return Ok(Step::Done(Ok(signal.get())));
        }
        if !progress.has_begun {
            if let Some(pause) = caller.read_some::<Timespec>(pause) {
                progress.deadline = Some(self.now()?.saturating_add(pause.whole()?));
            }
            progress.has_begun = true;
        }
        match progress.deadline {
            Some(deadline) if self.now()? >= deadline => Err(Errno::EAGAIN),
            deadline => Ok(Step::Wait(deadline)),
        }
    }

    /// Returns what a program learns about a signal. For the end of a child, that is one that has
    /// ended.
    pub(crate) fn info(&self, signal: Signal) -> Info {
        if signal == Signal::CHILD
            && let Ok(Some((program, ending))) = self.root.wait_now(None, true)
        {
            return Info::of_child(program.get(), crate::programs::status_of(ending));
        }
        Info::of(signal)
    }

    /// Returns whether the program uses the stack for handlers at the moment.
    pub(crate) fn is_on_handler_stack(&self) -> bool {
        let HandlerStack { start, size, flags } = self.handler_stack;
        let place = self.machine.stack_pointer();
        flags & NO_STACK == 0 && place > start && place <= start.saturating_add(size)
    }

    /// `sigaltstack`.
    fn set_handler_stack(&mut self, caller: Caller, [new, old]: [u64; 2]) -> Answer {
        let is_in_use = self.is_on_handler_stack();
        let new = caller.read_some::<HandlerStack>(new);
        let mut before = self.handler_stack;
        if is_in_use {
            before.flags |= IN_USE;
        }
        caller.write_some(old, before);
        let Some(new) = new else {
            return Ok(0);
        };
        if is_in_use {
            return Err(Errno::EPERM);
        }
        self.handler_stack = match new.flags {
            NO_STACK => HandlerStack {
                flags: NO_STACK,
                ..HandlerStack::default()
            },
            0 | IN_USE if new.size < SMALLEST_STACK => return Err(Errno::ENOMEM),
            0 | IN_USE => HandlerStack { flags: 0, ..new },
            _ => return Err(Errno::EINVAL),
        };
        Ok(0)
    }

    /// `kill`.
    fn send(&mut self, to: u64, number: u64) -> Answer {
        let signal = match number & 0xffff_ffff {
            0 => None,
            number => Some(signal(number)?),
        };
        if signal.is_some_and(|signal| STOPPING.has(signal)) {
            return Err(Errno::EINVAL);
        }
        let to = ((to & 0xffff_ffff) << 32).cast_signed() >> 32;
        let own = self.program.get();
        let group = match to {
            // To itself, the signal comes before `kill` returns.
            1.. => return self.send_to(Recipients::Program(to.unsigned_abs()), signal),
            -1 => return self.send_to(Recipients::Pot, signal),
            0 => self.own_group()?,
            _ => to.unsigned_abs(),
        };
        // The root program leaves the sender out.
        let is_own = self.own_group()? == group;
        let others = self.send_to(Recipients::Group(group), signal);
        if !is_own {
            return others;
        }
        self.send_to(Recipients::Program(own), signal)
    }

    /// Sends a signal.
    fn send_to(&mut self, recipients: Recipients, signal: Option<Signal>) -> Answer {
        self.must_look = true;
        match self.root.send_signal(recipients, signal) {
            Ok(_) => Ok(0),
            Err(Failure::Error(_)) => Err(Errno::ESRCH),
            Err(failure) => Err(About::Program.errno(failure)),
        }
    }

    /// Carries out the requests of this part. `None` if the number belongs to another one.
    pub(crate) fn attempt_signals(
        &mut self,
        caller: Caller,
        number: u64,
        [a, b, c, ..]: [u64; 6],
        progress: &mut Progress,
    ) -> Option<Step> {
        Some(Step::Done(match number {
            request::RT_SIGACTION => self.set_action(caller, [a, b, c]),
            request::RT_SIGPROCMASK => self.set_blocked(caller, [a, b, c]),
            request::RT_SIGPENDING => self.waiting().map(|waiting| {
                caller.write(a, waiting.common(self.signals.blocked()).0);
                0
            }),
            request::RT_SIGSUSPEND => {
                self.change_blocked(caller, a, progress);
                return Some(Step::Wait(None));
            }
            request::PAUSE => return Some(Step::Wait(None)),
            request::RT_SIGTIMEDWAIT => {
                let step = self.wait_for_signal(caller, [a, b, c], progress);
                return Some(step.unwrap_or_else(|errno| Step::Done(Err(errno))));
            }
            request::SIGALTSTACK => self.set_handler_stack(caller, [a, b]),
            request::KILL => self.send(a, b),
            // A program has one Thread, whose number is that of the program.
            request::TKILL if a & 0xffff_ffff == self.program.get() => self.send(a, b),
            request::TKILL => Err(Errno::ESRCH),
            _ => return None,
        }))
    }
}
