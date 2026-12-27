//! Who hears of the end of a program: `wait`, `wait_now`, `listen`, `watch` and `unwatch`.

use core::num::NonZeroU64;

use protocol::memory::PROGRAM_PAGES;
use protocol::programs::{Answer, Ending};
use protocol::{Argument, Error, ProgramNumber};

use super::memory::MemoryServer;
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
        let (place, program, ending) = self.find_result(creator, wanted)?;
        self.drop_result(memory, creator, place);
        Some(Answer::Wait { program, ending })
    }

    /// Returns where the result is that [`take_result`](Self::take_result) takes out, and what it
    /// says.
    fn find_result(
        &self,
        creator: Place,
        wanted: Option<Place>,
    ) -> Option<(Place, ProgramNumber, Ending)> {
        let own = self.table.get(creator)?;
        let place = wanted.or_else(|| Place::from_number(own.results.first()?))?;
        let ended = self.table.get(place)?;
        (ended.state == State::Ended).then_some((place, ended.number, ended.ending))
    }

    /// Forgets the result of a program of `creator`.
    fn drop_result(&mut self, memory: &mut impl MemoryServer, creator: Place, place: Place) {
        self.forget(memory, place, creator, PROGRAM_PAGES);
        if let Some(own) = self.table.get_mut(creator) {
            own.begun = own.begun.saturating_sub(1);
        }
    }

    /// Returns where the program is for which `wait` or `wait_now` asks, or `None` for whichever
    /// ends first.
    ///
    /// # Errors
    /// Those that the specification lists for `wait`.
    fn wanted(&self, caller: Place, program: Option<NonZeroU64>) -> Result<Option<Place>, Error> {
        match program {
            Some(number) => {
                let place = self.table.child(caller, number.get())?;
                if self.table.caller(place)?.state == State::New {
                    return Err(Error::NotAllowed);
                }
                Ok(Some(place))
            }
            None if self.table.caller(caller)?.begun == 0 => Err(Error::NotFound),
            None => Ok(None),
        }
    }

    /// Carries out `wait_now`.
    ///
    /// # Errors
    /// Those of `wait`, and [`Error::NotYet`] if there is no result yet.
    pub(super) fn wait_now(
        &mut self,
        memory: &mut impl MemoryServer,
        caller: Place,
        program: Option<NonZeroU64>,
        keep: bool,
    ) -> Result<Answer, Error> {
        let wanted = self.wanted(caller, program)?;
        let result = self.find_result(caller, wanted);
        let (place, program, ending) = result.ok_or(Error::NotYet)?;
        if !keep {
            self.drop_result(memory, caller, place);
        }
        Ok(Answer::WaitNow { program, ending })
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
        let wanted = self.wanted(caller, program)?;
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
        let place = self.table.find_to_watch(caller, program);
        let place = place.ok_or(Error::NotFound)?;
        self.table.add_watch(caller, place)
    }

    /// Carries out `unwatch`.
    pub(super) fn unwatch(&mut self, caller: Place, program: u64) {
        if let Some(index) = self.table.watch_of(caller, program) {
            self.table.remove_watch(caller, index);
        }
    }
}
