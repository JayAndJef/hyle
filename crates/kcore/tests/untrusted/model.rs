//! The page as a program: which Threads are marked, and when the processor must forget.
//!
//! It does not say who runs. Other tests check that, so this model hears it from the kernel. It
//! follows only what decides about a mark: which Thread a slot names, whether that one is
//! Stopped, and whether it is ready to be started.
//!
//! **It never thinks in addresses.** Every Thread that was ever made is a [`Life`] of its own, so
//! a new one cannot be mistaken for a dead one. And each of them knows for itself whether another
//! one has run since. There is nothing here like "the Thread that ran last".

use std::collections::{BTreeMap, BTreeSet};

use crate::numbers::*;

/// Whether a Thread is Stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    /// Any other state.
    Active,
    /// It waits because of a fault, or was Stopped by the answer. Whoever answers decides that,
    /// and this model does not follow messages.
    Faulted,
}

/// Who has run since a Thread did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Since {
    /// "It has never run."
    NeverRun,
    /// Nobody else has.
    Nobody,
    /// "Another Thread has run since it last did."
    Another,
}

/// One Thread, from its creation on. It is never forgotten.
#[derive(Clone, Debug)]
pub struct Life {
    /// The place where it lies.
    pub place: usize,
    pub is_marked: bool,
    pub state: State,
    /// Whether slot 1 holds a CapTable, and slot 2 an AddressSpace.
    pub has: [bool; 2],
    has_handler: bool,
    since: Since,
}

/// Slot 1 of the table names the table itself, so `1:5` is `0:5`.
fn own(slot: u64) -> u64 {
    if slot >> 32 == TABLE {
        slot & 0xffff_ffff
    } else {
        slot
    }
}

/// All that ever lived.
#[derive(Clone, Debug)]
pub struct Model {
    has_protection: bool,
    pub lives: Vec<Life>,
    /// The Threads that slots name.
    names: BTreeMap<u64, usize>,
    /// The slots that hold something else for sure.
    others: BTreeSet<u64>,
    /// Places that somebody has begun to destroy. Nobody knows what is left there.
    pub doubtful: BTreeSet<usize>,
}

impl Model {
    pub fn new(scene: &Scene) -> Self {
        let mut model = Self {
            has_protection: scene.has_protection,
            lives: Vec::new(),
            names: BTreeMap::new(),
            others: BTreeSet::from([TABLE, SPACE, INTERRUPTS, POOL, DOOR, FAULTS, BELL]),
            doubtful: BTreeSet::new(),
        };
        for place in 0..=scene.priorities.len() {
            model.is_born(place, thread(place));
            model.lives[place].has = [true; 2];
            model.lives[place].has_handler = scene.has_handler && place != 0;
        }
        // The first program runs, and has prepared everything.
        model.lives[0].state = State::Active;
        model.lives[0].since = Since::Nobody;
        model
    }

    /// "A new Thread has no mark." It is Stopped and has nothing that it needs.
    fn is_born(&mut self, place: usize, slot: u64) {
        self.names.insert(slot, self.lives.len());
        self.lives.push(Life {
            place,
            is_marked: false,
            state: State::Stopped,
            has: [false; 2],
            has_handler: false,
            since: Since::NeverRun,
        });
    }

    /// Returns the Thread that a slot names.
    pub fn named(&self, slot: u64) -> Option<usize> {
        self.names.get(&own(slot)).copied()
    }

    /// Whether any capability names this Thread. Without one, it is dead.
    pub fn is_alive(&self, life: usize) -> bool {
        self.names.values().any(|named| *named == life)
    }

    /// A call must have been answered like this. Changes the marks and the states. `caller` made
    /// it.
    pub fn call(
        &mut self,
        caller: usize,
        registers: &Registers,
        answer: Answer,
    ) -> Result<(), String> {
        let number = registers[FORMAT.number];
        let arguments = FORMAT.arguments.map(|at| registers[at]);
        if matches!(number, DISTRUST | START) {
            let allowed = self.allowed(number, arguments[0]);
            let is_right = |result: &u64| answer == Answer::Result(*result);
            if !allowed.iter().any(is_right) {
                return Err(format!(
                    "the answer is {answer:?}, and only these results are right: {allowed:?}"
                ));
            }
        }
        match answer {
            Answer::Result(0) => self.succeeds(caller, number, arguments),
            // "A call that returns an error has changed nothing."
            Answer::Result(_) if number != REVOKE => {}
            _ => self.does_not_end(caller, number, arguments[0]),
        }
        Ok(())
    }

    /// Returns all results that `distrust` or `start` may have.
    fn allowed(&self, number: u64, slot: u64) -> Vec<u64> {
        let slot = own(slot);
        if slot >> 32 != 0 {
            // Only tests with results by hand name something else than the one table.
            return vec![INVALID_SLOT, EMPTY_SLOT, WRONG_KIND];
        }
        let Some(life) = self.named(slot).map(|life| &self.lives[life]) else {
            return vec![match slot {
                1..=LAST if self.others.contains(&slot) => WRONG_KIND,
                1..=LAST => EMPTY_SLOT,
                _ => INVALID_SLOT,
            }];
        };
        // What follows once it is Stopped.
        let stopped = if number == DISTRUST {
            if self.has_protection {
                0
            } else {
                NO_PROTECTION
            }
        } else if life.has == [true; 2] {
            0
        } else {
            NOT_CONFIGURED
        };
        let active = if number == DISTRUST { NOT_STOPPED } else { 0 };
        match life.state {
            State::Stopped => vec![stopped],
            State::Active => vec![active],
            State::Faulted => vec![stopped, active],
        }
    }

    fn succeeds(&mut self, caller: usize, number: u64, arguments: [u64; 5]) {
        let [first, second, ..] = arguments;
        let target = self.named(first);
        match (number, target) {
            (DISTRUST, Some(target)) => {
                self.lives[target].is_marked = true;
                self.lives[target].state = State::Stopped;
            }
            (START, Some(target)) => {
                let is_marked = self.lives[caller].is_marked;
                let life = &mut self.lives[target];
                assert!(
                    life.state != State::Faulted || !is_marked || life.is_marked,
                    "this model cannot know whether the Thread is marked now"
                );
                // "For a Thread in any other state, the call does nothing."
                if life.state == State::Stopped {
                    life.is_marked |= is_marked;
                }
                life.state = State::Active;
            }
            (STOP, Some(target)) => self.lives[target].state = State::Stopped,
            (ATTACH, Some(target)) => {
                // "If the caller is marked as untrusted, the Thread is marked too."
                self.lives[target].is_marked |= self.lives[caller].is_marked;
                match second {
                    1 => self.lives[target].has[0] = true,
                    2 => self.lives[target].has[1] = true,
                    _ => self.lives[target].has_handler = true,
                }
            }
            // "It is Stopped" is checked.
            (SET_REGISTERS, Some(target)) => self.lives[target].state = State::Stopped,
            (RETYPE, _) if second == THREAD => {
                let place = (1..PLACES).find(|place| untyped(*place) == first).unwrap();
                self.is_born(place, arguments[4]);
            }
            (RETYPE, _) => {
                self.others
                    .extend(arguments[4]..arguments[4] + arguments[3]);
            }
            (COPY, Some(target)) => {
                self.names.insert(second, target);
            }
            (MOVE, Some(target)) => {
                self.names.remove(&first);
                self.names.insert(second, target);
            }
            (DELETE, _) => {
                self.names.remove(&first);
                self.others.remove(&first);
            }
            (REVOKE, _) => {
                if let Some(place) = (1..PLACES).find(|place| untyped(*place) == first) {
                    let lives = &self.lives;
                    self.names.retain(|_, life| lives[*life].place != place);
                    self.doubtful.remove(&place);
                }
                // The descendants of a capability for a Thread are its copies.
                if let Some(target) = target {
                    self.names
                        .retain(|slot, life| *life != target || *slot == first);
                }
            }
            _ => {}
        }
    }

    /// The caller is gone, or has to call again.
    fn does_not_end(&mut self, caller: usize, number: u64, first: u64) {
        match number {
            // Only a caller that has stopped itself is gone after this.
            STOP => self.lives[caller].state = State::Stopped,
            REVOKE => {
                let place = (1..PLACES).find(|place| untyped(*place) == first);
                self.doubtful.extend(place);
            }
            DELETE => {
                self.names.remove(&first);
            }
            _ => {}
        }
    }

    /// The Thread has caused a fault.
    pub fn fault(&mut self, thread: usize) {
        let life = &mut self.lives[thread];
        life.state = if life.has_handler {
            State::Faulted
        } else {
            State::Stopped
        };
    }

    /// Returns what the kernel must say about the Thread that is about to run.
    ///
    /// "A marked Thread is about to run, and another Thread has run since it last did, or it has
    /// never run."
    pub fn next(&self, thread: usize) -> Next {
        let life = &self.lives[thread];
        Next {
            forget: life.is_marked && life.since != Since::Nobody,
            is_marked: life.is_marked,
        }
    }

    /// This Thread runs now.
    pub fn runs(&mut self, thread: usize) {
        for (number, life) in self.lives.iter_mut().enumerate() {
            if number == thread {
                life.since = Since::Nobody;
                life.state = State::Active;
            } else if life.since != Since::NeverRun {
                life.since = Since::Another;
            }
        }
    }
}
