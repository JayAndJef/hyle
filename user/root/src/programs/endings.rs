//! Who hears of the end of a program: `wait`, `listen`, `watch` and `unwatch`.

use core::num::NonZeroU64;

use protocol::memory::PROGRAM_PAGES;
use protocol::programs::Answer;
use protocol::{Argument, Error};

use super::memory::{MemoryServer, Others};
use super::table::{Kept, State};
use super::{Answers, Now, Outside, Programs, Reply};
use crate::machine::Place;
use crate::program_machine::ProgramMachine;

impl Programs<'_> {
    /// Answers the kept `wait` of a program, if there is a result for it now.
    pub(super) fn answer_wait(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        creator: Place,
    ) {
        let Some(program) = self.table.get(creator) else {
            return;
        };
        let (number, Some(Kept::Wait(wanted))) = (program.number, program.kept) else {
            return;
        };
        if let Some(answer) = self.take_result(outside.memory, creator, wanted) {
            self.table.drop_kept(creator);
            Reply::from(answer).send_kept(outside.answers, creator, number);
        }
    }

    /// Takes out the result of the program at `wanted`, or for `None` of the one that has
    /// ended first among those of `creator`. Its place is free afterwards, and it does not
    /// count for `creator` any more.
    fn take_result(
        &mut self,
        memory: &mut impl MemoryServer,
        creator: Place,
        wanted: Option<Place>,
    ) -> Option<Answer> {
        let own = self.table.get_mut(creator)?;
        let place = wanted.or_else(|| Place::from_number(own.results.first()?))?;
        let ended = self.table.get(place)?;
        let (program, ending) = (ended.number, ended.ending);
        if ended.state != State::Ended {
            return None;
        }
        self.table.forget(place);
        let own = self.table.get_mut(creator)?;
        own.begun = own.begun.saturating_sub(1);
        memory.count_less(creator, PROGRAM_PAGES);
        Some(Answer::Wait { program, ending })
    }

    /// Carries out `wait`.
    ///
    /// # Errors
    /// Those that the specification lists.
    pub(super) fn wait(
        &mut self,
        memory: &mut impl MemoryServer,
        caller: Place,
        program: Option<NonZeroU64>,
    ) -> Result<Now, Error> {
        let wanted = match program {
            Some(number) => {
                let place = self.table.child(caller, number.get())?;
                if self.table.caller(place)?.state == State::New {
                    return Err(Error::NotAllowed);
                }
                Some(place)
            }
            None if self.table.caller(caller)?.begun == 0 => return Err(Error::NotFound),
            None => None,
        };
        if let Some(answer) = self.take_result(memory, caller, wanted) {
            return Ok(Some(answer.into()));
        }
        self.table.keep(caller, Kept::Wait(wanted))?;
        Ok(None)
    }

    /// Carries out `listen`.
    ///
    /// # Errors
    /// [`Error::InvalidArgument`] with the capability if it cannot be signalled. The one
    /// from before then stays.
    pub(super) fn listen(
        &mut self,
        machine: &mut impl ProgramMachine,
        caller: Place,
    ) -> Result<(), Error> {
        let program = self.table.caller_mut(caller)?;
        if machine.keep_arrived(caller).is_err() {
            machine.discard_arrived();
            return Err(Error::InvalidArgument(Argument::Capability));
        }
        program.listens = true;
        Ok(())
    }

    /// Carries out `watch`.
    ///
    /// # Errors
    /// Those that the specification lists.
    pub(super) fn watch(&mut self, caller: Place, program: u64) -> Result<(), Error> {
        let place = Others::find(&self.table, caller, program).ok_or(Error::NotFound)?;
        self.table.add_watch(caller, place)
    }

    /// Carries out `unwatch`.
    pub(super) fn unwatch(&mut self, caller: Place, program: u64) {
        if let Some(index) = self.table.watch_of(caller, program) {
            self.table.remove_watch(caller, index);
        }
    }
}
