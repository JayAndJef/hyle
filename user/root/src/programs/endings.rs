//! How programs end, and who hears of it.

use core::num::NonZeroU64;

use protocol::programs::{Answer, Ending};
use protocol::{Argument, Error, ProgramNumber};

use super::memory::{MemoryServer, Others};
use super::table::{Kept, Program, State, all_places};
use super::{Answers, Now, Outside, Programs, Reply};
use crate::machine::Place;
use crate::program_machine::{Connection, ProgramMachine};

impl Programs {
    /// Ends a program. If it has ended already, nothing changes.
    ///
    /// Everything that the program had is gone before anybody hears of its end.
    pub(super) fn end(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
        ending: Ending,
    ) {
        let Some(program) = self.table.get(place) else {
            return;
        };
        if matches!(program.state, State::Ended { .. }) {
            return;
        }
        let (number, creator) = (program.number, program.creator);
        let (limit, priority) = (program.limit, program.priority);
        self.endings = self.endings.saturating_add(1);
        if number == ProgramNumber::INIT {
            // Nobody is left who could hear of an end, so all programs only disappear.
            for other in all_places() {
                self.remove(outside, other);
            }
            self.init_ending = Some(ending);
            return;
        }

        self.release(outside, place);
        let mut ended = Program::new(number, creator, limit, priority);
        ended.state = State::Ended {
            ending,
            order: self.endings,
        };
        self.table.set(place, Some(ended));

        let init = self.table.find(ProgramNumber::INIT.get());
        self.hand_over_children(outside, place, init);
        self.tell_watchers(outside.machine, place, number);
        for waiting in [creator, init].into_iter().flatten() {
            self.answer_wait(outside.answers, waiting);
        }
    }

    /// Takes back everything that a program has, in the order of the specification, and
    /// answers its kept request with [`Error::Gone`]. The program stays in the table, but is
    /// no server of anybody any more. Does nothing for one that has ended.
    ///
    /// That takes at most 36 actions: 2 frames, the Endpoint of the root program, the
    /// Notification, and 32 connections.
    fn release(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
    ) {
        let Some(program) = self.table.get_mut(place) else {
            return;
        };
        if matches!(program.state, State::Ended { .. }) {
            return;
        }
        let machine = &mut *outside.machine;
        let frames = outside.memory.object_frames(place);

        // 1. The Thread, and all capabilities that it has got.
        if let Some(frames) = frames {
            machine.clear(frames.thread);
        }
        machine.take_root(place);
        for (index, server) in program.servers.iter_mut().enumerate() {
            if server.take().is_some() {
                machine.disconnect(Connection {
                    client: place,
                    index,
                });
            }
        }
        if core::mem::take(&mut program.listens) {
            machine.drop_notification(place);
        }
        let kept = program.kept.take();
        let number = program.number;

        // 2. Its Endpoint, with the connections of its clients, and its objects.
        if let Some(frames) = frames {
            machine.clear(frames.objects);
        }
        for (_, other) in self.table.iter_mut() {
            for server in &mut other.servers {
                if *server == Some(place) {
                    *server = None;
                }
            }
        }

        // 3. Its memory.
        outside.memory.end(machine, place);

        if kept.is_some() {
            Reply::from(Error::Gone).send(outside.answers, number);
        }
    }

    /// Releases a program and empties its place. Nobody hears of that.
    pub(super) fn remove(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
    ) {
        self.release(outside, place);
        self.table.set(place, None);
    }

    /// Removes the new programs that `creator` has created, and gives the others to `init`.
    fn hand_over_children(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        creator: Place,
        init: Option<Place>,
    ) {
        for place in all_places() {
            match self.table.get_mut(place) {
                Some(child) if child.creator == Some(creator) => {
                    if child.state == State::New {
                        self.remove(outside, place);
                    } else {
                        child.creator = init;
                    }
                }
                _ => {}
            }
        }
    }

    /// Notes the end of a program for everybody who has watched it, and signals them.
    fn tell_watchers(
        &mut self,
        machine: &mut impl ProgramMachine,
        place: Place,
        number: ProgramNumber,
    ) {
        for (watcher, program) in self.table.iter_mut() {
            if program.hear_of(place, number) && program.listens {
                // If the program has taken its Notification back, it hears nothing more.
                program.listens = machine.signal(watcher).is_ok();
            }
        }
    }

    /// Answers the kept `wait` of a program, if there is a result for it now.
    fn answer_wait(&mut self, answers: &mut impl Answers, creator: Place) {
        let Some(program) = self.table.get(creator) else {
            return;
        };
        let (number, Some(Kept::Wait(wanted))) = (program.number, program.kept) else {
            return;
        };
        if let Some(answer) = self.take_result(creator, wanted) {
            if let Some(program) = self.table.get_mut(creator) {
                program.kept = None;
            }
            Reply::from(answer).send(answers, number);
        }
    }

    /// Takes out the result of the program at `wanted`, or for `None` of the one that has
    /// ended first among those of `creator`. Its place is free afterwards.
    fn take_result(&mut self, creator: Place, wanted: Option<Place>) -> Option<Answer> {
        let ended = self.table.iter().filter_map(|(place, program)| {
            let is_right =
                program.creator == Some(creator) && wanted.is_none_or(|wanted| wanted == place);
            match program.state {
                State::Ended { ending, order } if is_right => {
                    Some((order, place, program.number, ending))
                }
                _ => None,
            }
        });
        let (_, place, program, ending) = ended.min_by_key(|(order, ..)| *order)?;
        self.table.set(place, None);
        Some(Answer::Wait { program, ending })
    }

    /// Carries out `wait`.
    ///
    /// # Errors
    /// Those that the specification lists.
    pub(super) fn wait(
        &mut self,
        caller: Place,
        program: Option<NonZeroU64>,
    ) -> Result<Now, Error> {
        let wanted = match program {
            Some(number) => {
                let place = self.table.child(caller, number.get())?;
                if self.table.new_child(caller, number.get()).is_ok() {
                    return Err(Error::NotAllowed);
                }
                Some(place)
            }
            None => {
                let mut programs = self.table.iter();
                let has_begun = |program: &Program| {
                    program.creator == Some(caller) && program.state != State::New
                };
                if !programs.any(|(_, program)| has_begun(program)) {
                    return Err(Error::NotFound);
                }
                None
            }
        };
        if let Some(answer) = self.take_result(caller, wanted) {
            return Ok(Some(answer.into()));
        }
        self.table.caller_mut(caller)?.kept = Some(Kept::Wait(wanted));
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
        let own = self.table.caller_mut(caller)?;
        let has_room = own.has_room_to_watch();
        let watched = own.watched.get_mut(place.index()).ok_or(Error::NotFound)?;
        if !*watched && !has_room {
            return Err(Error::LimitReached);
        }
        *watched = true;
        Ok(())
    }
}
