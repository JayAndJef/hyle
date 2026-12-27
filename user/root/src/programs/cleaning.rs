//! Ends families of programs in small steps.
//!
//! If a program ends, all programs that it has created end too, and those that they have
//! created, and so on. `docs/design/root.md`, "Ending a family", explains the way: first all
//! of them stop, from the top down. Then what they had is taken back, one after the other.
//!
//! Two lists hold the work, and each program that is ending is in at most one of them:
//!
//! - **`stopping`:** programs without a Thread, whose own programs may still run.
//! - **`cleaning`:** programs of which something is left, but whose own programs are all gone.
//!   Whoever had no programs of its own joins at the end. A creator whose last program is
//!   gone takes the place of that one, at the front. Otherwise it would have to wait
//!   behind all others again at each level of a family.
//!
//! A program that [replaces itself](super::copies) is in the second list too, although it counts as
//! running.
//!
//! A program between the two lists waits for its last own program. So a program is always gone
//! before its creator, and every program has a creator as long as it is there.
//!
//! Nothing here says which programs belong to one family. A program further down can also have
//! ended earlier by itself. Then it is in a list already, and its creator waits for it too.

use protocol::Error;
use protocol::ProgramNumber;
use protocol::memory::PROGRAM_PAGES;
use protocol::programs::{Ending, Priority};

use super::memory::MemoryServer;
use super::table::{Phase, State};
use super::{Answers, Outside, Programs, Reply};
use crate::machine::Place;
use crate::program_machine::ProgramMachine;

/// How many short pieces of work one step does: how many programs it looks at, or how many
/// clients or watchers hear of something.
pub(super) const SHORT_PIECES: usize = 64;

/// How many programs of each priority wait for work of the root program.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Priorities([u32; 64]);

impl Priorities {
    /// Starts with nobody.
    pub(super) const NONE: Self = Self([0; 64]);

    /// Returns the entry for a priority. All are below 64.
    fn entry(&mut self, priority: Priority) -> Option<&mut u32> {
        self.0.get_mut(usize::try_from(priority.get()).ok()?)
    }

    /// Adds somebody who waits.
    pub(super) fn add(&mut self, priority: Priority) {
        if let Some(count) = self.entry(priority) {
            *count = count.saturating_add(1);
        }
    }

    /// Takes away somebody who has waited.
    pub(super) fn remove(&mut self, priority: Priority) {
        if let Some(count) = self.entry(priority) {
            debug_assert!(*count > 0, "nobody with {priority:?} has waited");
            *count = count.saturating_sub(1);
        }
    }

    /// Returns the highest priority of somebody who waits.
    fn highest(&self) -> Option<Priority> {
        let index = self.0.iter().rposition(|count| *count > 0)?;
        Priority::new(u64::try_from(index).ok()?)
    }
}

impl Programs<'_> {
    /// Does the next piece of the work that is left after an answer: stops one program, does
    /// a part of the cleaning for one, or answers some of those that have waited for a
    /// service. Returns whether there was something to do.
    ///
    /// The root program calls this between two messages, until it returns `false`. After
    /// [`handle`](Self::handle), there can be work again.
    ///
    /// One step does at most one of these:
    ///
    /// - It answers 64 programs that have waited for a service.
    /// - It looks at 64 programs of one creator, and stops the first one that is not stopped.
    /// - It takes back what one program has: its up to 32 connections, the Endpoint of the
    ///   root program, its up to 4 ranges of ports, its interrupts and its Notification.
    /// - It ends the services of one program, and destroys its Endpoint and its objects.
    /// - It forgets 64 connections of clients.
    /// - It does one step of [`MemoryServer::end`], which is at most 256 Pages. With the last one, it
    ///   also ends the share of the processor's time.
    /// - It signals 64 programs that have watched one, and gives its creator the result.
    /// - It does one of the last four for a program that replaces itself. At the end, it moves the new
    ///   contents to the place of the old, which frees at most 80 Pages.
    pub fn step(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
    ) -> bool {
        // `stopping` comes before `cleaning`. So nobody is forgotten while its creator still has
        // to look at it: `next_child` always names a program that is there.
        if let Some(server) = self.announcing.first().and_then(Place::from_number) {
            self.announce(outside, server);
        } else if let Some(place) = self.stopping.first().and_then(Place::from_number) {
            self.stop_children(outside, place);
        } else if let Some(place) = self.cleaning.first().and_then(Place::from_number) {
            self.clean(outside, place);
        } else {
            return false;
        }
        true
    }

    /// Ends all other programs at once if `init` has ended, and returns how that was. The
    /// root program calls this after each message. Then it writes the result to the serial
    /// port and stops.
    ///
    /// Without this, the other programs would go on without anybody who supplies them with
    /// memory or ends them, because they do not need the root program to run. Nobody is left
    /// who could be held up, so all steps come at once.
    pub fn end_all(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
    ) -> Option<Ending> {
        let ending = self.init_ending()?;
        while self.step(outside) {}
        Some(ending)
    }

    /// Returns which priority the work for [`step`](Self::step) has, or `None` if there is
    /// none. It is that of the creator that waits for the memory, of the server whose clients
    /// wait, or of the program that replaces itself. If there are several, it is the highest one.
    #[must_use]
    pub fn work_priority(&self) -> Option<Priority> {
        self.priorities.highest()
    }

    /// Ends a program, and with it its whole family. The program is stopped at once, and
    /// [`step`](Self::step) does the rest. If it is ending or has ended already, nothing
    /// changes.
    pub(super) fn end(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
        ending: Ending,
    ) {
        let Some(program) = self.table.get(place) else {
            return;
        };
        let (creator, was_new) = (program.creator, program.state == State::New);
        if !was_new && program.state != State::Running {
            return;
        }
        if program.number == ProgramNumber::INIT {
            self.init_ending = Some(ending);
        }
        let creator = creator.and_then(|creator| self.table.get_mut(creator));
        let priority = creator.map_or(Priority::INIT, |creator| {
            // It leaves a result, even if it never ran.
            creator.begun = creator.begun.saturating_add(usize::from(was_new));
            creator.priority
        });
        self.priorities.add(priority);
        if let Some(program) = self.table.get_mut(place) {
            program.ending = ending;
            program.is_first = true;
        }
        self.stop(outside, place);
    }

    /// Destroys the Thread of a program that is new or runs. Its own programs are the next
    /// ones.
    fn stop(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
    ) {
        if let Some(program) = self.table.get_mut(place)
            && program.replacement.take().is_some()
        {
            // What should have replaced it is one of its own programs, and ends like all others.
            let priority = program.priority;
            self.priorities.remove(priority);
            self.cleaning
                .remove(&mut self.table.queue(), place.number());
        }
        if let Some(frames) = outside.memory.object_frames(place) {
            outside.machine.clear(frames.thread);
        }
        // From here on, nobody can add a program to this list.
        if let Some(program) = self.table.get_mut(place) {
            program.state = State::Ending(Phase::Children);
            program.next_child = program.children.first().and_then(Place::from_number);
        }
        self.stopping.push(&mut self.table.queue(), place.number());
        let number = self.table.get(place).map(|program| program.number);
        if let Some(number) = number
            && self.table.drop_kept(place)
        {
            let reply = Reply::from(Error::Gone);
            reply.send_kept(outside.answers, place, number);
        }
    }

    /// Stops the next own program of one that is in the first list. If there is none left,
    /// the program leaves the list.
    fn stop_children(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
    ) {
        for _ in 0..SHORT_PIECES {
            let Some(program) = self.table.get(place) else {
                return;
            };
            if let Some(child) = program.next_child {
                let next = self.table.next_sibling(child);
                if let Some(program) = self.table.get_mut(place) {
                    program.next_child = next;
                }
                let state = self.table.get(child).map(|child| child.state);
                if matches!(state, Some(State::New | State::Running)) {
                    self.stop(outside, child);
                    return;
                }
                // It has ended earlier, and is in one of the lists.
            } else if let Some(child) = program.results.first().and_then(Place::from_number) {
                // Nobody will ask for this result any more.
                self.forget(outside.memory, child, place, PROGRAM_PAGES);
            } else {
                self.stopping
                    .remove(&mut self.table.queue(), place.number());
                if let Some(program) = self.table.get_mut(place) {
                    program.state = State::Ending(Phase::Waiting);
                }
                if self.can_be_cleaned(place) {
                    self.cleaning.push(&mut self.table.queue(), place.number());
                }
                return;
            }
        }
    }

    /// Returns whether a program has only waited for its last own program, and that one is
    /// gone. The caller then adds it to the second list.
    fn can_be_cleaned(&mut self, place: Place) -> bool {
        if let Some(program) = self.table.get_mut(place)
            && program.is_in(Phase::Waiting)
            && program.children.is_empty()
        {
            program.state = State::Ending(Phase::Capabilities);
            return true;
        }
        false
    }

    /// Does the next part of the cleaning for a program of the second list. The order of the
    /// parts is that of the specification.
    fn clean(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
    ) {
        let Some(program) = self.table.get(place) else {
            return;
        };
        if let Some(replacement) = program.replacement {
            self.go_on_replacing(outside, place, replacement);
            return;
        }
        let State::Ending(phase) = program.state else {
            debug_assert!(false, "{place:?} is not ending");
            return;
        };
        let next = match phase {
            // Programs in these phases are not in this list.
            Phase::Children | Phase::Waiting => return,
            Phase::Capabilities => {
                self.take_capabilities(outside.machine, place);
                Phase::Objects
            }
            Phase::Objects => {
                self.end_services(place);
                if let Some(frames) = outside.memory.object_frames(place) {
                    outside.machine.clear(frames.objects);
                }
                if let Some(program) = self.table.get_mut(place) {
                    program.has_endpoint = false;
                }
                Phase::Clients
            }
            Phase::Clients => {
                for _ in 0..SHORT_PIECES {
                    // The capability has disappeared with the Endpoint.
                    let client = self.table.first_client(place);
                    client.and_then(|client| self.table.remove_connection(client));
                }
                if self.table.first_client(place).is_some() {
                    return;
                }
                Phase::Memory
            }
            Phase::Memory => {
                if !outside.memory.end(outside.machine, place) {
                    return;
                }
                // From here on, `init` can permit others to use it, and give others the time.
                self.table.remove_grants(place);
                self.end_share(outside, place);
                Phase::Watchers
            }
            Phase::Watchers => {
                for _ in 0..SHORT_PIECES {
                    self.tell_watcher(outside.machine, place);
                }
                let program = self.table.get(place);
                if program.is_some_and(|program| program.watchers.is_empty()) {
                    self.finish(outside, place);
                }
                return;
            }
        };
        if let Some(program) = self.table.get_mut(place) {
            program.state = State::Ending(next);
        }
    }

    /// Notes the end of a program for one of those that have watched it, and signals that
    /// one. Does nothing if everybody knows.
    pub(super) fn tell_watcher(&mut self, machine: &mut impl ProgramMachine, place: Place) {
        if let Some(watcher) = self.table.tell_first(place) {
            self.notify(machine, watcher);
        }
    }

    /// Forgets a program of which nothing is left but its result, or not even that. For `creator`,
    /// so many Pages count less then. If it has shared the pot of `creator`, only the pot changes.
    pub(super) fn forget(
        &mut self,
        memory: &mut impl MemoryServer,
        place: Place,
        creator: Place,
        pages: u64,
    ) {
        let first = self.table.get(place).map(|program| program.first);
        self.table.forget(place);
        match first {
            Some(first) if first != place => memory.leave_pot(first),
            _ => memory.count_less(creator, pages),
        }
    }

    /// Forgets a program of which nothing is left. If its creator still runs, it gets the
    /// result.
    fn finish(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
    ) {
        self.cleaning
            .remove(&mut self.table.queue(), place.number());
        let Some(program) = self.table.get(place) else {
            return;
        };
        let (creator, limit, is_first) = (program.creator, program.limit.get(), program.is_first);
        let has_pot = program.first == place;
        let above = creator.and_then(|creator| self.table.get(creator));
        let creator_runs = above.is_some_and(|above| above.state == State::Running);
        let priority = above.map_or(Priority::INIT, |above| above.priority);
        if is_first {
            self.priorities.remove(priority);
        }
        let Some(creator) = creator else {
            self.table.forget(place);
            return;
        };
        if creator_runs {
            self.table.add_result(place);
            if has_pot {
                let rest = limit.saturating_sub(PROGRAM_PAGES);
                outside.memory.count_less(creator, rest);
            }
            self.tell_creator(outside.machine, creator);
            self.answer_wait(outside, creator);
        } else {
            self.forget(outside.memory, place, creator, limit);
            if self.can_be_cleaned(creator) {
                // At the front, where `place` was.
                self.cleaning
                    .push_front(&mut self.table.queue(), creator.number());
            }
        }
    }
}
