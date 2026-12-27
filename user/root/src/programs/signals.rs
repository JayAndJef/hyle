//! Signals between programs, and the groups to which they go: `handle`, `send_signal`,
//! `next_signal`, `set_group` and `group_of`. `docs/spec/copies.md` specifies them.

use core::num::NonZeroU64;

use protocol::Error;
use protocol::programs::{Answer, Ending, Recipients, Signal, SignalSet};

use super::memory::MemoryServer;
use super::table::State;
use super::{Answers, Outside, Programs};
use crate::machine::Place;
use crate::program_machine::ProgramMachine;

/// Returns the signal by which a program ends that handles only these: the lowest one that waits
/// and is not handled. The one about ended programs is lost.
pub(super) fn fatal(pending: SignalSet, handled: SignalSet) -> Option<Signal> {
    pending.minus(handled).without(Signal::CHILD).lowest()
}

impl Programs<'_> {
    /// Carries out `handle`. The caller may have ended by it.
    ///
    /// # Errors
    /// Those that the specification lists.
    pub(super) fn handle_signals(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        signals: SignalSet,
        program: Option<NonZeroU64>,
    ) -> Result<Answer, Error> {
        self.needs_copies(caller)?;
        let place = match program {
            None => caller,
            // This also goes for a copy that is not complete.
            Some(number) => {
                let place = self.table.child(caller, number.get())?;
                if self.table.caller(place)?.state != State::New {
                    return Err(Error::NotAllowed);
                }
                place
            }
        };
        let program = self.table.caller_mut(place)?;
        let handled = signals.without(Signal::KILL);
        let before = core::mem::replace(&mut program.handled, handled);
        if program.state == State::Running {
            let waiting = program.pending;
            program.pending = waiting.common(handled);
            if let Some(signal) = fatal(waiting, handled) {
                self.end(outside, place, Ending::Signalled(signal));
                return Err(Error::Gone);
            }
        }
        Ok(Answer::Handle { before })
    }

    /// Returns whether a program may send signals to the one at `place`: they are in the same pot,
    /// or it has created the first one of that pot.
    fn may_signal(&self, caller: Place, place: Place) -> bool {
        let Some((own, other)) = self.table.get(caller).zip(self.table.get(place)) else {
            return false;
        };
        let first = self.table.get(other.first);
        own.first == other.first || first.is_some_and(|first| first.creator == Some(caller))
    }

    /// Finds a program, in any state, to which the caller may send signals.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is none with this number.
    fn receiver(&self, caller: Place, number: u64) -> Result<Place, Error> {
        let place = self.table.find(number);
        let place = place.filter(|place| self.may_signal(caller, *place));
        place.ok_or(Error::NotFound)
    }

    /// Carries out `send_signal`.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if there is nobody to whom the caller may send.
    /// - [`Error::Gone`] if the caller has ended itself with it.
    pub(super) fn send_signal(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        to: Recipients,
        signal: Option<Signal>,
    ) -> Result<Answer, Error> {
        let programs = match to {
            Recipients::Program(number) => {
                let place = self.receiver(caller, number)?;
                self.deliver(outside, place, signal);
                1
            }
            Recipients::Group(number) => {
                let member = self.table.find_group(number);
                let member = member.filter(|member| self.may_signal(caller, *member));
                self.send_to_all(outside, caller, member.ok_or(Error::NotFound)?, to, signal)
            }
            Recipients::Pot => self.send_to_all(outside, caller, caller, to, signal),
        };
        if self.table.caller(caller)?.state != State::Running {
            return Err(Error::Gone);
        }
        Ok(Answer::SendSignal { programs })
    }

    /// Sends a signal to all programs in the pot of `member`, or to those of one group there, but
    /// not to the caller. Returns how many these are.
    fn send_to_all(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        member: Place,
        to: Recipients,
        signal: Option<Signal>,
    ) -> u64 {
        let mut count: u64 = 0;
        let mut next = self.table.first_member(member);
        while let Some(place) = next {
            // An end only begins here, so nobody leaves the pot meanwhile.
            next = self.table.next_member(place);
            let group = self.table.group_at(place);
            let is_meant = match to {
                Recipients::Group(number) => group == number,
                // A program that is taking the place of another one is in no group.
                _ => group != 0,
            };
            if is_meant && place != caller {
                count = count.saturating_add(1);
                self.deliver(outside, place, signal);
            }
        }
        count
    }

    /// Gives one program a signal, if there is one: it waits there, or the program ends by it.
    fn deliver(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
        signal: Option<Signal>,
    ) {
        let Some((program, signal)) = self.table.get_mut(place).zip(signal) else {
            return;
        };
        let waits = match program.state {
            State::New => signal != Signal::KILL,
            State::Running => program.handled.has(signal),
            State::Free | State::Ending(_) | State::Ended => return,
        };
        if waits {
            program.pending = program.pending.with(signal);
            self.notify(outside.machine, place);
        } else if signal != Signal::CHILD {
            self.end(outside, place, Ending::Signalled(signal));
        }
    }

    /// Tells a program that one of its own has ended, with signal 17. If it does not handle that,
    /// its Notification is signalled all the same.
    pub(super) fn tell_creator(&mut self, machine: &mut impl ProgramMachine, creator: Place) {
        if let Some(program) = self.table.get_mut(creator)
            && program.handled.has(Signal::CHILD)
        {
            program.pending = program.pending.with(Signal::CHILD);
        }
        self.notify(machine, creator);
    }

    /// Signals the Notification of a program, if it runs and has given one. If the program has
    /// taken it back, it hears nothing more.
    pub(super) fn notify(&mut self, machine: &mut impl ProgramMachine, place: Place) {
        if let Some(program) = self.table.get_mut(place)
            && program.state == State::Running
            && program.listens
        {
            program.listens = machine.signal(place).is_ok();
        }
    }

    /// Carries out `next_signal`.
    ///
    /// # Errors
    /// [`Error::Gone`] if there is no such program.
    pub(super) fn next_signal(&mut self, caller: Place, of: SignalSet) -> Result<Answer, Error> {
        let program = self.table.caller_mut(caller)?;
        let signal = program.pending.common(of).lowest();
        if let Some(signal) = signal {
            program.pending = program.pending.without(signal);
        }
        Ok(Answer::NextSignal {
            signal,
            others: program.pending,
        })
    }

    /// Carries out `set_group`.
    ///
    /// # Errors
    /// Those that the specification lists.
    pub(super) fn set_group(
        &mut self,
        caller: Place,
        program: Option<NonZeroU64>,
        group: Option<NonZeroU64>,
    ) -> Result<Answer, Error> {
        self.needs_copies(caller)?;
        let own_number = self.table.caller(caller)?.number.get();
        let place = match program.map(NonZeroU64::get) {
            Some(number) if number != own_number => self.table.child(caller, number)?,
            _ => caller,
        };
        let program = self.table.caller(place)?;
        if !matches!(program.state, State::New | State::Running) {
            return Err(Error::NotFound);
        }
        let number = program.number.get();
        let group = group.map_or(number, NonZeroU64::get);
        let is_here = program.first == self.table.caller(caller)?.first;
        let is_known = group == number
            || (program.first != place && self.table.has_other_in_group(place, group));
        if !is_here || !is_known {
            return Err(Error::NotAllowed);
        }
        self.table.set_group(place, group);
        Ok(Answer::SetGroup)
    }

    /// Carries out `group_of`.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is no such program for the caller.
    pub(super) fn group_of(
        &self,
        caller: Place,
        program: Option<NonZeroU64>,
    ) -> Result<Answer, Error> {
        let place = match program {
            Some(number) => self.receiver(caller, number.get())?,
            None => caller,
        };
        let first = self.table.caller(self.table.caller(place)?.first)?;
        let group = protocol::ProgramNumber::new(self.table.group_at(place));
        Ok(Answer::GroupOf {
            group: group.ok_or(Error::NotFound)?,
            first: first.number,
        })
    }
}
