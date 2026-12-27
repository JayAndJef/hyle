//! Programs that copy and replace themselves: `create_here`, `copy` and `become`.
//!
//! `docs/spec/copies.md` specifies them. A copy is made by the requests of its original, one part
//! after the other. A replacement takes a few steps between the messages, like an end:
//!
//! 1. `become` destroys the Thread of the program and hides the new one, which loses its number.
//! 2. The program loses its capabilities and its memory, but it keeps its place, and with it
//!    everything that others know about it.
//! 3. The memory and the objects of the new one move to this place, and the new contents begin.
//!
//! Until then, the hidden program is an ordinary new one of its creator. So if the creator ends in
//! between, it goes in the usual way.

use core::num::NonZeroU64;

use protocol::memory::PAGE_SIZE;
use protocol::programs::{Answer, Ending, Priority, Signal, SignalSet, StartAddress};
use protocol::{Argument, Error, ProgramNumber};

use super::cleaning::SHORT_PIECES;
use super::memory::MemoryServer;
use super::signals::fatal;
use super::table::{Phase, Replacement, State};
use super::{Answers, Outside, Programs};
use crate::machine::Place;
use crate::program_machine::{NewThread, ProgramMachine};

/// How a new program begins that `become` puts in the place of its caller.
#[derive(Clone, Copy, Debug)]
pub(super) struct Contents {
    /// The number of the new program.
    pub(super) program: u64,
    /// Where its first instruction is.
    pub(super) start: StartAddress,
    /// What `rdi` holds at the start.
    pub(super) argument: u64,
    /// Which signals it handles.
    pub(super) signals: SignalSet,
}

impl Programs<'_> {
    /// Checks that a program has the permission `copies`.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if it does not.
    pub(super) fn needs_copies(&self, caller: Place) -> Result<(), Error> {
        if self.table.caller(caller)?.may_copy {
            Ok(())
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Checks that a program can be copied and replaced: it has the permission, and nothing that
    /// only one program can have.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if it cannot.
    pub(super) fn can_copy(&self, memory: &impl MemoryServer, caller: Place) -> Result<(), Error> {
        self.needs_copies(caller)?;
        let is_fixed = self.table.caller(caller)?.is_fixed()
            || self.own_share(caller).is_some()
            || memory.device(caller).is_some();
        if is_fixed {
            Err(Error::NotAllowed)
        } else {
            Ok(())
        }
    }

    /// Makes a new program in the pot of the caller, who may do that.
    ///
    /// # Errors
    /// - [`Error::LimitReached`] if there is no free place, or if the pot has 64 programs.
    /// - [`Error::OutOfMemory`] if the pot or the free RAM has no room for it.
    pub(super) fn create_here(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        priority: Priority,
        avx512: bool,
    ) -> Result<ProgramNumber, Error> {
        let (place, number) = self.next_free()?;
        if self.table.pot_is_full(caller) {
            return Err(Error::LimitReached);
        }
        let memory = &mut *outside.memory;
        memory.create_here(outside.machine, place, caller)?;
        let thread = NewThread {
            number,
            priority,
            avx512,
        };
        self.make_objects(outside, place, Some(caller), None, thread)
    }

    /// Carries out `copy`.
    ///
    /// # Errors
    /// Those that the specification lists, from number 2 on.
    pub(super) fn copy(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        begun: Option<(NonZeroU64, u64)>,
    ) -> Result<Answer, Error> {
        let (place, next) = match begun {
            None => self.begin_copy(outside, caller)?,
            Some((number, address)) => {
                let place = self.table.child(caller, number.get())?;
                let program = self.table.caller(place)?;
                let page = program.copying.filter(|_| program.state == State::New);
                let page = page.ok_or(Error::NotAllowed)?;
                if page.checked_mul(PAGE_SIZE) != Some(address) {
                    return Err(Error::InvalidArgument(Argument::Word2));
                }
                self.can_copy(outside.memory, caller)?;
                let memory = &mut *outside.memory;
                (place, memory.copy(outside.machine, place, caller, page)?)
            }
        };
        let copy = self.table.caller_mut(place)?;
        copy.copying = next;
        Ok(Answer::Copy {
            program: copy.number,
            next: next.and_then(|page| NonZeroU64::new(page.saturating_mul(PAGE_SIZE))),
        })
    }

    /// Makes a copy with nothing in its memory yet. Returns its place, and the first Page to copy.
    ///
    /// # Errors
    /// Those that the specification lists, from number 4 on.
    fn begin_copy(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
    ) -> Result<(Place, Option<u64>), Error> {
        self.can_copy(outside.memory, caller)?;
        let own = self.table.caller(caller)?;
        let (priority, avx512) = (own.priority, own.avx512);
        let (names, name, handled) = (own.names, own.name, own.handled);
        let number = self.create_here(outside, caller, priority, avx512)?;
        let place = self.table.find(number.get()).ok_or(Error::Gone)?;
        let copy = self.table.caller_mut(place)?;
        copy.names = names;
        copy.name = name;
        copy.handled = handled;
        copy.may_copy = true;
        self.table.set_group(place, self.table.group_at(caller));
        Ok((place, outside.memory.first_to_copy(caller)))
    }

    /// Carries out `become`: stops the caller, and leaves the rest to
    /// [`step`](Programs::step). If a signal waits that the new contents do not handle, the caller
    /// ends instead.
    ///
    /// # Errors
    /// Those that the specification lists, from number 2 on. Nothing has changed then.
    pub(super) fn replace(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        contents: Contents,
    ) -> Result<(), Error> {
        let new = self.table.new_child(caller, contents.program)?;
        let (own, theirs) = (self.table.caller(caller)?, self.table.caller(new)?);
        if own.first != theirs.first {
            return Err(Error::NotAllowed);
        }
        self.can_copy(outside.memory, caller)?;
        let handled = contents.signals.without(Signal::KILL);
        let deadly = fatal(own.pending, handled);
        let (name, is_untrusted) = (theirs.name.or(own.name), theirs.is_untrusted);
        self.table.hide(new);
        if let Some(signal) = deadly {
            // The new program goes with the family of the caller.
            self.end(outside, caller, Ending::Signalled(signal));
            return Ok(());
        }
        if let Some(frames) = outside.memory.object_frames(caller) {
            outside.machine.clear(frames.thread);
        }
        let own = self.table.caller_mut(caller)?;
        own.handled = handled;
        own.pending = own.pending.common(handled);
        own.name = name;
        // Nothing takes the mark away again.
        own.is_untrusted |= is_untrusted;
        own.replacement = Some(Replacement {
            new,
            start: contents.start,
            argument: contents.argument,
            phase: Phase::Capabilities,
        });
        self.priorities.add(own.priority);
        self.cleaning.push(&mut self.table.queue(), caller.number());
        Ok(())
    }

    /// Does the next part of replacing a program.
    pub(super) fn go_on_replacing(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
        replacement: Replacement,
    ) {
        let next = match replacement.phase {
            Phase::Capabilities => {
                self.take_capabilities(outside.machine, place);
                if let Some(frames) = outside.memory.object_frames(place) {
                    outside.machine.clear(frames.objects);
                }
                if let Some(program) = self.table.get_mut(place) {
                    program.has_endpoint = false;
                    program.objects = 0;
                }
                Phase::Memory
            }
            Phase::Memory => {
                if !outside.memory.strip(outside.machine, place) {
                    return;
                }
                Phase::Watchers
            }
            // The number of the new program names nothing any more.
            _ => {
                for _ in 0..SHORT_PIECES {
                    self.tell_watcher(outside.machine, replacement.new);
                }
                let new = self.table.get(replacement.new);
                if new.is_some_and(|new| new.watchers.is_empty()) {
                    self.finish_replacing(outside, place, replacement);
                }
                return;
            }
        };
        if let Some(program) = self.table.get_mut(place) {
            program.replacement = Some(Replacement {
                phase: next,
                ..replacement
            });
        }
    }

    /// Moves the new program to the place of the one that it replaces, and starts it.
    fn finish_replacing(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
        Replacement {
            new,
            start,
            argument,
            ..
        }: Replacement,
    ) {
        let Some(theirs) = self.table.get(new) else {
            debug_assert!(false, "{new:?} is gone");
            return;
        };
        let (avx512, has_mark) = (theirs.avx512, theirs.is_untrusted);
        self.cleaning
            .remove(&mut self.table.queue(), place.number());
        outside.machine.take_root(new);
        let moved = outside.memory.adopt(outside.machine, place, new);
        debug_assert_eq!(moved, Some(()), "{place:?} or {new:?} has no memory");
        self.table.forget(new);
        let Some(own) = self.table.get_mut(place) else {
            return;
        };
        own.replacement = None;
        own.avx512 = avx512;
        own.has_endpoint = true;
        own.has_root = true;
        self.priorities.remove(own.priority);
        let machine = &mut *outside.machine;
        machine.rename_thread(place, own.number, own.priority);
        machine.give_root(place, own.number);
        if own.is_untrusted && !has_mark {
            machine.distrust(place);
        }
        if let Some(share) = own.share {
            machine.use_share(place, share);
        }
        machine.start(place, start, protocol::memory::STACK_END, argument);
    }
}
