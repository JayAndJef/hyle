//! What `docs/spec/copies.md` describes: pots, copies, `become` and signals.

use core::num::NonZeroU64;
use std::vec;
use std::vec::Vec;

use protocol::memory::{PAGE_SIZE, PROGRAM_PAGES};
use protocol::programs::{
    self, Ending, MAX_COPY_PAGES, MAX_POT, Recipients, Signal, SignalSet, StartAddress,
};
use protocol::{Argument, Error, ProgramNumber};

use super::{
    AREA_PAGES, FIRST_CREATED, PAGE, Page, Program, Request, RootStandIn, count, listener, write,
};
use crate::server::Call;

impl RootStandIn {
    /// Returns whether a program has the permission `copies`.
    #[must_use]
    pub fn has_copies(&self, program: ProgramNumber) -> bool {
        self.programs
            .get(&program)
            .is_some_and(|program| program.copies)
    }

    /// Takes the permission `copies` from a program that runs.
    pub fn forbid_copies(&mut self, program: ProgramNumber) {
        if let Ok(program) = self.running(program) {
            program.copies = false;
        }
    }

    /// Makes a program that runs one that cannot be copied or replaced, as if `init` had given
    /// it ports.
    pub fn fix(&mut self, program: ProgramNumber) {
        if let Ok(program) = self.running(program) {
            program.is_fixed = true;
        }
    }

    /// Returns the group of a program.
    #[must_use]
    pub fn group(&self, program: ProgramNumber) -> Option<ProgramNumber> {
        self.programs.get(&program).map(|program| program.group)
    }

    /// Returns which signals a program handles.
    #[must_use]
    pub fn handled_signals(&self, program: ProgramNumber) -> SignalSet {
        let program = self.programs.get(&program);
        program.map_or(SignalSet::EMPTY, |program| program.handled)
    }

    /// Returns which signals wait for a program.
    #[must_use]
    pub fn waiting_signals(&self, program: ProgramNumber) -> SignalSet {
        let program = self.programs.get(&program);
        program.map_or(SignalSet::EMPTY, |program| program.waiting)
    }

    /// Returns where a program has begun last and with which argument, with `begin` or
    /// `become`.
    #[must_use]
    pub fn start_of(&self, program: ProgramNumber) -> Option<(StartAddress, u64)> {
        self.programs.get(&program)?.start
    }

    /// Returns the number for the next program that is made.
    pub(super) fn next_number(&mut self) -> Result<ProgramNumber, Error> {
        let number = FIRST_CREATED.saturating_add(self.created);
        self.created += 1;
        ProgramNumber::new(number).ok_or(Error::LimitReached)
    }

    /// Returns the first program of the pot of a program.
    pub(super) fn pot_of(&self, number: ProgramNumber) -> ProgramNumber {
        self.programs.get(&number).map_or(number, |own| own.pot)
    }

    /// Returns the programs of a pot that are still listed.
    fn pot_members(&self, pot: ProgramNumber) -> impl Iterator<Item = (ProgramNumber, &Program)> {
        let programs = self.programs.iter();
        let members = programs.filter(move |(_, own)| own.pot == pot && Self::is_listed(own));
        members.map(|(number, own)| (*number, own))
    }

    /// Returns how many Pages count for a pot.
    pub(super) fn pot_used(&self, pot: ProgramNumber) -> u64 {
        self.pot_members(pot).fold(0, |sum, (number, own)| {
            let counts = match own.ending {
                Some(_) => PROGRAM_PAGES,
                None => own.own().saturating_add(self.given(number)),
            };
            sum.saturating_add(counts)
        })
    }

    /// Returns how many of these count for programs from `create`.
    pub(super) fn pot_given(&self, pot: ProgramNumber) -> u64 {
        self.pot_members(pot)
            .fold(0, |sum, (number, _)| sum.saturating_add(self.given(number)))
    }

    /// Returns how many Pages a pot may have.
    pub(super) fn pot_limit(&self, pot: ProgramNumber) -> u64 {
        self.programs.get(&pot).map_or(0, |first| first.limit)
    }

    /// Returns what counts for the pot of a program besides its own Pages, and the limit of
    /// the pot.
    pub(super) fn pot_room(&self, number: ProgramNumber) -> (u64, u64) {
        let pot = self.pot_of(number);
        let own = self.programs.get(&number).map_or(0, Program::own);
        (self.pot_used(pot).saturating_sub(own), self.pot_limit(pot))
    }

    /// Returns whether a program cannot be copied or replaced, even with `copies`.
    fn is_fixed(&self, number: ProgramNumber) -> bool {
        number == ProgramNumber::INIT
            || self.programs.get(&number).is_some_and(|own| {
                own.is_fixed
                    || own.ports.is_some()
                    || !own.interrupts.is_empty()
                    || own
                        .devices
                        .as_ref()
                        .is_some_and(|ranges| !ranges.is_empty())
                    || own.device.is_some()
                    || own.time.is_some()
            })
    }

    /// Makes sure that a program may copy and replace itself.
    fn check_copies(&mut self, client: ProgramNumber) -> Result<(), Error> {
        if self.running(client)?.copies && !self.is_fixed(client) {
            Ok(())
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Makes sure that the pot of a program has room for one more.
    fn check_pot(&self, client: ProgramNumber) -> Result<(), Error> {
        if count(self.pot_members(self.pot_of(client))) < MAX_POT {
            Ok(())
        } else {
            Err(Error::LimitReached)
        }
    }

    /// Returns whether the pot of a program has room for the Pages of one more.
    fn has_room_for_program(&self, client: ProgramNumber) -> bool {
        let pot = self.pot_of(client);
        self.pot_used(pot).saturating_add(PROGRAM_PAGES) <= self.pot_limit(pot)
    }

    /// Carries out `allow_copies`.
    pub(super) fn allow_copies(
        &mut self,
        client: ProgramNumber,
        program: u64,
    ) -> Result<(), Error> {
        self.new_one(client, program)?;
        if !self.running(client)?.copies {
            return Err(Error::NotAllowed);
        }
        self.new_one(client, program)?.copies = true;
        Ok(())
    }

    /// Adds a new program to the pot of `client`.
    fn add_to_pot(&mut self, client: ProgramNumber) -> Result<(ProgramNumber, Program), Error> {
        let creator = self.running(client)?;
        let (pot, is_untrusted) = (creator.pot, creator.is_untrusted);
        let number = self.next_number()?;
        let mut new = Program::new(number, Some(client), 0);
        new.pot = pot;
        new.is_untrusted = is_untrusted;
        Ok((number, new))
    }

    /// Carries out `create_here`.
    pub(super) fn create_here(&mut self, client: ProgramNumber) -> Result<ProgramNumber, Error> {
        self.check_copies(client)?;
        self.check_pot(client)?;
        if !self.has_room_for_program(client) {
            return Err(Error::OutOfMemory);
        }
        let (number, new) = self.add_to_pot(client)?;
        self.programs.insert(number, new);
        Ok(number)
    }

    /// Makes the program for a new copy, without any memory yet.
    fn begin_copy(&mut self, client: ProgramNumber) -> Result<ProgramNumber, Error> {
        self.check_pot(client)?;
        if !self.has_room_for_program(client) {
            return Err(Error::OutOfMemory);
        }
        let (number, mut new) = self.add_to_pot(client)?;
        let original = self.running(client)?;
        new.copies = true;
        new.group = original.group;
        new.handled = original.handled;
        new.name = original.name;
        new.names.clone_from(&original.names);
        new.is_limited = original.is_limited;
        new.is_free = original.is_free;
        self.programs.insert(number, new);
        Ok(number)
    }

    /// Carries out `copy`.
    pub(super) fn copy(
        &mut self,
        client: ProgramNumber,
        begun: Option<(NonZeroU64, u64)>,
    ) -> Result<programs::Answer, Error> {
        let begun = match begun {
            None => None,
            Some((number, address)) => {
                let copy = self.created_by(client, number.get())?;
                let next = copy.copy_next.ok_or(Error::NotAllowed)?;
                if next != address {
                    return Err(Error::InvalidArgument(Argument::Word2));
                }
                let number = ProgramNumber::new(number.get()).ok_or(Error::NotFound)?;
                Some((number, address))
            }
        };
        self.check_copies(client)?;
        let (number, from, is_first) = match begun {
            Some((number, from)) => (number, from, false),
            None => (self.begin_copy(client)?, 0, true),
        };
        let pot = self.pot_of(client);
        let room = self.pot_limit(pot).saturating_sub(self.pot_used(pot));
        let most = usize::try_from(room.min(MAX_COPY_PAGES)).unwrap_or(0);
        let original = self.running(client)?;
        let own = original
            .pages
            .range(from / PAGE_SIZE..)
            .filter(|(_, page)| {
                page.share.is_none() && page.device.is_none() && page.lent.is_none()
            });
        // One more than fits, to know where to go on.
        let mut pages: Vec<_> = own
            .take(most + 1)
            .map(|(place, page)| (*place, page.access))
            .collect();
        let next = pages.get(most).map(|(place, _)| place * PAGE_SIZE);
        pages.truncate(most);
        if pages.is_empty() && next.is_some() && !is_first {
            return Err(Error::OutOfMemory);
        }
        for (place, access) in pages {
            let bytes = self.read_page(client, place);
            if let Some(copy) = self.programs.get_mut(&number) {
                copy.pages.insert(place, Page::new(access));
            }
            self.set_page(number, place, bytes);
        }
        let next = next.and_then(NonZeroU64::new);
        if let Some(copy) = self.programs.get_mut(&number) {
            copy.copy_next = next.map(NonZeroU64::get);
        }
        Ok(programs::Answer::Copy {
            program: number,
            next,
        })
    }

    /// Returns what a Page of a program holds.
    fn read_page(&mut self, program: ProgramNumber, place: u64) -> Vec<u8> {
        if self.areas.contains_key(&(program, place / AREA_PAGES)) {
            let memory = self.area(program, place * PAGE_SIZE);
            return memory
                .iter()
                .take(PAGE)
                .map(core::cell::Cell::get)
                .collect();
        }
        let own = self.programs.get(&program);
        let filled = own.and_then(|own| own.contents.get(&place));
        filled.cloned().unwrap_or_else(|| vec![0; PAGE])
    }

    /// Puts bytes into a Page of a program.
    fn set_page(&mut self, program: ProgramNumber, place: u64, bytes: Vec<u8>) {
        if self.areas.contains_key(&(program, place / AREA_PAGES)) {
            write(self.area(program, place * PAGE_SIZE), &bytes);
        }
        if let Some(own) = self.programs.get_mut(&program) {
            own.contents.insert(place, bytes);
        }
    }

    /// Carries out `begin`. A program that does not handle a signal that waits ends by it, and
    /// never runs.
    pub(super) fn begin(
        &mut self,
        client: ProgramNumber,
        program: u64,
        start: (StartAddress, u64),
        call: &mut Call<'_, Request>,
    ) -> Result<(), Error> {
        self.new_one(client, program)?;
        let is_untrusted = self.running(client)?.is_untrusted;
        let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
        let new = self.new_one(client, program)?;
        new.is_untrusted |= is_untrusted;
        if !new.handled.has(Signal::CHILD) {
            new.waiting = new.waiting.without(Signal::CHILD);
        }
        if let Some(signal) = new.waiting.minus(new.handled).lowest() {
            self.end(number, Ending::Signalled(signal), call);
            return Ok(());
        }
        new.has_begun = true;
        new.start = Some(start);
        let name = new.name;
        let end = self.ends_at_begin.take_if(|(one, _)| Some(*one) == name);
        if let Some((_, code)) = end {
            self.end(number, Ending::Exited { code }, call);
        }
        Ok(())
    }

    /// Carries out `become`.
    pub(super) fn replace(
        &mut self,
        client: ProgramNumber,
        program: u64,
        start: (StartAddress, u64),
        signals: SignalSet,
        call: &mut Call<'_, Request>,
    ) -> Result<(), Error> {
        let pot = self.pot_of(client);
        let new = self.new_one(client, program)?;
        if new.pot != pot {
            return Err(Error::NotAllowed);
        }
        self.check_copies(client)?;
        let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
        let places = self.programs.get(&number).ok_or(Error::NotFound)?;
        let places: Vec<u64> = places.pages.keys().copied().collect();
        let contents: Vec<_> = places
            .into_iter()
            .map(|place| (place, self.read_page(number, place)))
            .collect();
        let new = self.programs.remove(&number).ok_or(Error::NotFound)?;
        self.areas.retain(|(program, _), _| *program != number);
        self.shares
            .retain(|_, share| share.owner != client && share.to != number);
        let limits_devices = self.limits_devices;
        let own = self.running(client)?;
        own.pages = new.pages;
        own.contents.clear();
        if limits_devices {
            own.lent.clear();
        }
        own.name = new.name.or(own.name);
        own.is_untrusted |= new.is_untrusted;
        own.listens = false;
        own.watched.clear();
        own.gone.clear();
        own.handled = signals.without(Signal::KILL);
        if !own.handled.has(Signal::CHILD) {
            own.waiting = own.waiting.without(Signal::CHILD);
        }
        own.start = Some(start);
        let unhandled = own.waiting.minus(own.handled).lowest();
        for (place, bytes) in contents {
            self.set_page(client, place, bytes);
        }
        self.give_up_requests(client, call);
        if let Some(signal) = unhandled {
            self.end(client, Ending::Signalled(signal), call);
        }
        Ok(())
    }

    /// Carries out `handle`. Returns the set from before, or `None` if the caller has ended.
    pub(super) fn handle(
        &mut self,
        client: ProgramNumber,
        signals: SignalSet,
        program: Option<NonZeroU64>,
        call: &mut Call<'_, Request>,
    ) -> Result<Option<SignalSet>, Error> {
        if !self.running(client)?.copies {
            return Err(Error::NotAllowed);
        }
        let signals = signals.without(Signal::KILL);
        if let Some(program) = program {
            let new = self.created_by(client, program.get())?;
            if new.has_begun || new.ending.is_some() {
                return Err(Error::NotAllowed);
            }
            return Ok(Some(core::mem::replace(&mut new.handled, signals)));
        }
        let own = self.running(client)?;
        let before = core::mem::replace(&mut own.handled, signals);
        if !signals.has(Signal::CHILD) {
            own.waiting = own.waiting.without(Signal::CHILD);
        }
        if let Some(signal) = own.waiting.minus(signals).lowest() {
            self.end(client, Ending::Signalled(signal), call);
            return Ok(None);
        }
        Ok(Some(before))
    }

    /// Returns whether `client` may send signals to a program.
    fn may_send(&self, client: ProgramNumber, target: ProgramNumber) -> bool {
        self.programs.get(&target).is_some_and(|own| {
            let first = self.programs.get(&own.pot);
            Self::is_listed(own)
                && (own.pot == self.pot_of(client)
                    || first.is_some_and(|first| first.creator == Some(client)))
        })
    }

    /// Lets a signal arrive at a program.
    fn deliver(&mut self, target: ProgramNumber, signal: Signal, call: &mut Call<'_, Request>) {
        let Some(own) = self.programs.get_mut(&target) else {
            return;
        };
        if own.ending.is_some() {
            return;
        }
        if signal != Signal::KILL && !own.has_begun {
            own.waiting = own.waiting.with(signal);
        } else if signal != Signal::KILL && own.handled.has(signal) {
            own.waiting = own.waiting.with(signal);
            own.listens = own.listens && call.signal(listener(target));
        } else if signal != Signal::CHILD {
            self.end(target, Ending::Signalled(signal), call);
        }
    }

    /// Sends signal 17 to the creator of a program that has ended, and signals its
    /// Notification also if it does not handle that one.
    pub(super) fn child_has_ended(&mut self, creator: ProgramNumber, call: &mut Call<'_, Request>) {
        let Some(own) = self.programs.get_mut(&creator) else {
            return;
        };
        if own.ending.is_some() {
            return;
        }
        if own.handled.has(Signal::CHILD) {
            own.waiting = own.waiting.with(Signal::CHILD);
        }
        own.listens = own.listens && call.signal(listener(creator));
    }

    /// Carries out `send_signal`. Returns how many programs it has found, or `None` if the
    /// caller has ended.
    pub(super) fn send_signal(
        &mut self,
        client: ProgramNumber,
        to: Recipients,
        signal: Option<Signal>,
        call: &mut Call<'_, Request>,
    ) -> Result<Option<u64>, Error> {
        let programs = self.programs.keys().copied();
        let mut targets: Vec<_> = programs
            .filter(|target| self.may_send(client, *target))
            .collect();
        match to {
            Recipients::Program(number) => targets.retain(|target| target.get() == number),
            Recipients::Group(group) => targets.retain(|target| {
                let own = self.programs.get(target);
                own.is_some_and(|own| own.group.get() == group)
            }),
            Recipients::Pot => {
                let pot = self.pot_of(client);
                targets.retain(|target| self.pot_of(*target) == pot);
            }
        }
        if targets.is_empty() {
            return Err(Error::NotFound);
        }
        if !matches!(to, Recipients::Program(_)) {
            targets.retain(|target| *target != client);
        }
        if let Some(signal) = signal {
            for target in &targets {
                self.deliver(*target, signal, call);
            }
        }
        let is_there = self.running(client).is_ok();
        Ok(is_there.then(|| count(targets.iter())))
    }

    /// Carries out `next_signal`.
    pub(super) fn next_signal(
        &mut self,
        client: ProgramNumber,
        of: SignalSet,
    ) -> Result<programs::Answer, Error> {
        let own = self.running(client)?;
        let signal = own.waiting.common(of).lowest();
        if let Some(signal) = signal {
            own.waiting = own.waiting.without(signal);
        }
        Ok(programs::Answer::NextSignal {
            signal,
            others: own.waiting,
        })
    }

    /// Carries out `set_group`.
    pub(super) fn set_group(
        &mut self,
        client: ProgramNumber,
        program: Option<NonZeroU64>,
        group: Option<NonZeroU64>,
    ) -> Result<(), Error> {
        if !self.running(client)?.copies {
            return Err(Error::NotAllowed);
        }
        let number = match program {
            Some(program) => ProgramNumber::new(program.get()).ok_or(Error::NotFound)?,
            None => client,
        };
        let own = self.programs.get(&number).filter(|own| {
            (number == client || own.creator == Some(client)) && own.ending.is_none()
        });
        let pot = own.ok_or(Error::NotFound)?.pot;
        let group = match group {
            Some(group) => ProgramNumber::new(group.get()).ok_or(Error::NotAllowed)?,
            None => number,
        };
        if pot != self.pot_of(client) || (pot == number && group != number) {
            return Err(Error::NotAllowed);
        }
        let is_there = self
            .pot_members(pot)
            .any(|(other, own)| other != number && own.group == group);
        if group != number && !is_there {
            return Err(Error::NotAllowed);
        }
        if let Some(own) = self.programs.get_mut(&number) {
            own.group = group;
        }
        Ok(())
    }

    /// Carries out `group_of`.
    pub(super) fn group_of(
        &self,
        client: ProgramNumber,
        program: Option<NonZeroU64>,
    ) -> Result<programs::Answer, Error> {
        let number = match program {
            Some(program) => ProgramNumber::new(program.get()).ok_or(Error::NotFound)?,
            None => client,
        };
        if !self.may_send(client, number) {
            return Err(Error::NotFound);
        }
        let own = self.programs.get(&number).ok_or(Error::NotFound)?;
        Ok(programs::Answer::GroupOf {
            group: own.group,
            first: own.pot,
        })
    }
}
