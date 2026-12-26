//! Random programs, compared with the model and the processor on paper after every entry.
//!
//! All Threads share one table, so each can do everything to all others: start, stop, mark and
//! destroy them, and make new ones at the same address. The first program is the only one that
//! nobody stops. It waits for the interrupt, and then repairs what the others have destroyed, so
//! that a sequence never comes to its end early.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, Hasher, RandomState};

use crate::model::State;
use crate::numbers::*;
use crate::os::*;
use crate::pretend::Mistake;

/// How many entries a sequence has.
const LENGTH: u32 = if cfg!(miri) { 60 } else { 400 };

/// The Threads that take part.
const THREADS: usize = if cfg!(miri) { 3 } else { PLACES - 1 };

/// One sequence.
struct Program {
    os: Os,
    dice: Dice,
    /// What the first program does next, from the end.
    plan: Vec<Ask>,
}

impl Program {
    fn new(seed: u64, subject: Subject) -> Self {
        let mut dice = Dice(seed);
        let priorities: Vec<u64> = (0..THREADS).map(|_| dice.one_of(&[5, 5, 5, 6])).collect();
        let mut scene = Scene::new(&priorities);
        scene.has_handler = dice.once_in(2);
        scene.has_protection = !dice.once_in(6);
        Self {
            os: Os::boot(&scene, subject),
            dice,
            plan: vec![wait(BELL)],
        }
    }

    fn place(&mut self) -> usize {
        1 + usize::try_from(self.dice.below(u64::try_from(THREADS).unwrap())).unwrap()
    }

    /// What the first program needs to do so that all Threads can run again.
    fn repair(&mut self) -> Vec<Ask> {
        let mut plan = Vec::new();
        for place in 1..=THREADS {
            let model = &self.os.model;
            let life = model.named(thread(place)).map(|life| &model.lives[life]);
            let state = life.map(|life| life.state);
            let has = life.map_or([false; 2], |life| life.has);
            if state.is_none() {
                plan.extend([destroy(place), make(place, self.dice.one_of(&[0, 0, 12]))]);
                plan.push(set_priority(place, 5));
                if self.dice.once_in(2) {
                    plan.push(attach(place, 3, FAULTS));
                }
            }
            if !has[0] {
                plan.push(attach(place, 1, TABLE));
            }
            if !has[1] {
                // Sometimes this comes later, and the others cannot start it until then.
                if self.dice.once_in(2) {
                    continue;
                }
                plan.push(attach(place, 2, SPACE));
            }
            if state != Some(State::Active) || self.dice.once_in(3) {
                // It may wait for something that never comes.
                if state == Some(State::Active) || self.dice.once_in(4) {
                    plan.push(stop(place));
                }
                if self.dice.once_in(4) {
                    plan.push(Ask::new(COPY, &[thread(place), copied(place), 7, 0]));
                    plan.push(Ask::new(DISTRUST, &[copied(place)]));
                } else if self.dice.once_in(3) {
                    plan.push(distrust(place));
                }
                if !self.dice.once_in(4) {
                    plan.push(start(place));
                }
            }
        }
        plan.push(wait(BELL));
        plan.reverse();
        plan
    }

    /// Chooses what the Thread at a place does.
    fn choose(&mut self, own: usize) -> Ask {
        if own == 0 {
            if self.plan.is_empty() {
                self.plan = self.repair();
            }
            return self.plan.pop().unwrap();
        }
        let place = self.place();
        // Through one of the two capabilities.
        let has_copy = self.os.model.named(copied(place)).is_some();
        let through = |dice: &mut Dice, ask: Ask| {
            let mut ask = ask;
            if dice.once_in(if has_copy { 2 } else { 20 }) {
                ask.0[FORMAT.arguments[0]] = copied(place);
            }
            ask
        };
        let label = u64::from(self.dice.once_in(3));
        match self.dice.below(100) {
            0..=11 => through(&mut self.dice, distrust(place)),
            12..=25 => through(&mut self.dice, start(place)),
            26..=31 => through(&mut self.dice, stop(place)),
            32..=33 => destroy(place),
            34..=37 => make(place, self.dice.one_of(&[0, 11, 12])),
            38..=39 => attach(place, 1, TABLE),
            40..=41 => attach(place, 2, SPACE),
            42 => attach(place, 3, FAULTS),
            43..=45 => set_registers(place),
            46..=47 => set_priority(place, self.dice.one_of(&[4, 5, 6])),
            48..=49 => Ask::new(COPY, &[thread(place), copied(place), 7, 0]),
            50 => Ask::new(MOVE, &[copied(place), thread(place)]),
            51 => Ask::new(MOVE, &[thread(place), copied(place)]),
            52 => Ask::new(DELETE, &[thread(place)]),
            53 => Ask::new(DELETE, &[copied(place)]),
            54 => set_share(1, self.dice.one_of(&[0, 50, 500])),
            55 => use_share(place, 1),
            56..=62 => yield_now(),
            63..=69 => call(DOOR),
            70..=72 => send(DOOR),
            73..=78 => recv(DOOR, reply_of(own)),
            79..=81 => recv(FAULTS, reply_of(own)),
            82..=88 => reply_recv(DOOR, reply_of(own), label),
            89..=90 => reply(reply_of(own), label),
            91 => signal(OTHER_BELL),
            _ => wait(OTHER_BELL),
        }
    }

    /// One entry into the kernel.
    fn step(&mut self) -> Result<(), String> {
        let Some(own) = self.os.running() else {
            // Only the interrupt can wake somebody now.
            let bell = self
                .dice
                .one_of(&[BELL, OTHER_BELL, OTHER_BELL, OTHER_BELL]);
            let is_timer = self.dice.once_in(3);
            let cause = if is_timer {
                Cause::Timer
            } else {
                Cause::Interrupt(bell)
            };
            return self.os.try_to_enter(&cause, PLENTY, 1);
        };
        // The first program has work to do.
        if own != 0 {
            let cause = match self.dice.below(100) {
                0..=3 => Some((Cause::Interrupt(BELL), 1)),
                4..=6 => Some((Cause::Interrupt(OTHER_BELL), 1)),
                7..=9 => Some((Cause::Timer, 1)),
                10..=17 => Some((Cause::Timer, TURN)),
                18..=20 => Some((Cause::Fault, 1)),
                _ => None,
            };
            if let Some((cause, time)) = cause {
                return self.os.try_to_enter(&cause, PLENTY, time);
            }
        }
        let mut steps = self.dice.one_of(&[1, 2, PLENTY, PLENTY]);
        let mut ask = self.choose(own);
        let model = &self.os.model;
        let target = model.named(ask.0[FORMAT.arguments[0]]);
        if let Some(place) = model.doubtful.first() {
            // Nobody knows what is left at this place, so this comes first.
            if own == 0 && ask.0 != destroy(*place).0 {
                self.plan.push(ask);
            }
            ask = destroy(*place);
            steps = if self.dice.once_in(3) { 1 } else { PLENTY };
        } else if ask.0[FORMAT.number] == START
            && let Some(target) = target
            && model.lives[target].state == State::Faulted
        {
            // The model could not know whether this passes the mark on.
            ask = stop(model.lives[target].place);
        }
        let is_own = own == 0;
        self.os
            .try_to_enter(&Cause::Call(Box::new(ask.0)), steps, 1)?;
        if is_own && self.os.seen.answer == Some(Answer::Again) {
            self.plan.push(ask);
        }
        Ok(())
    }
}

/// Runs a sequence, and returns the harness at its end.
fn run(seed: u64, subject: Subject, is_paper_alone: bool) -> Result<Os, String> {
    let mut program = Program::new(seed, subject);
    program.os.is_paper_alone = is_paper_alone;
    for _ in 0..LENGTH {
        let step = program.step();
        step.map_err(|problem| format!("KCORE_SEED={seed}\n{problem}"))?;
    }
    Ok(program.os)
}

/// "A mark changes nothing else: not what the program can do, not its priority, and not its
/// share of the time." So a kernel where nobody is ever marked does the same, if the programs do
/// the same. Instead of `distrust`, they make a call there that does not exist.
fn twin(seed: u64, subject: Subject) -> Result<(), String> {
    const NO_CALL: u64 = 0xbad;
    let marked = run(seed, subject, false)?;
    let mut other = Program::new(seed, subject).os;
    // Those whose last call was one of these. Its result is different.
    let mut different = BTreeSet::new();
    let mut runs = other.seen.current;
    for (at, (now, cause, steps, seen)) in marked.entries.iter().enumerate() {
        let mut cause = cause.clone();
        let mut is_about_marks = false;
        if let (Cause::Call(registers), Some((thread, _))) = (&mut cause, runs) {
            is_about_marks = registers[FORMAT.number] == DISTRUST;
            if is_about_marks {
                registers[FORMAT.number] = NO_CALL;
                different.insert(thread);
            } else {
                different.remove(&thread);
            }
        }
        let mut now_seen = other.enter_alone(*now, &cause, *steps);
        runs = now_seen.current;
        let mut seen = seen.clone();
        for seen in [&mut seen, &mut now_seen] {
            if is_about_marks {
                seen.answer = None;
            }
            if let Some((thread, next)) = &mut seen.current {
                *next = Next {
                    forget: false,
                    is_marked: false,
                };
                if different.contains(thread) {
                    seen.registers.as_mut().unwrap()[FORMAT.number] = 0;
                }
            }
        }
        if seen != now_seen {
            return Err(format!(
                "KCORE_SEED={seed}\nafter entry {at}, {cause:x?}, there is a difference: with marks {seen:x?}, without {now_seen:x?}"
            ));
        }
    }
    Ok(())
}

fn number(name: &str) -> Option<u64> {
    let text = std::env::var(name).ok()?;
    Some(text.parse().expect("a number"))
}

/// Runs this with many seeds, or with the one that `KCORE_SEED` names.
fn with_many(count: u64, test: impl Fn(u64) -> Result<(), String>) {
    let check = |seed| test(seed).unwrap_or_else(|problem| panic!("{problem}"));
    if let Some(seed) = number("KCORE_SEED") {
        return check(seed);
    }
    let mut seeds = Dice(RandomState::new().build_hasher().finish());
    for _ in 0..number("KCORE_CASES").unwrap_or(if cfg!(miri) { 1 } else { count }) {
        check(seeds.below(u64::MAX));
    }
}

/// The stand-in, the model and the processor on paper agree.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn the_stand_in_behaves_like_the_page() {
    with_many(150, |seed| run(seed, Subject::Pretend, false).map(|_| ()));
}

/// The core does what the page says.
#[test]
fn the_core_behaves_like_the_page() {
    with_many(150, |seed| run(seed, Subject::Core, false).map(|_| ()));
}

#[test]
#[cfg_attr(miri, ignore = "it boots several kernels, which takes too long")]
fn a_mark_changes_nothing_else() {
    with_many(60, |seed| twin(seed, Subject::Pretend));
    with_many(30, |seed| twin(seed, Subject::Core));
}

/// Reports whether random sequences notice this mistake. With `is_paper_alone`, only the
/// processor on paper looks.
pub fn notice(mistake: Mistake, is_paper_alone: bool) -> bool {
    let subject = Subject::Broken(mistake);
    (0..60).any(|seed| {
        run(seed, subject, is_paper_alone).is_err()
            || !is_paper_alone && twin(seed, subject).is_err()
    })
}

/// The sequences are worth something: everything that matters happens often.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn sequences_reach_something() {
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    for seed in 0..40 {
        let os = run(seed, Subject::Pretend, false).unwrap_or_else(|problem| panic!("{problem}"));
        let mut count = |name| *counts.entry(name).or_default() += 1;
        let mut before = None;
        for (_, cause, _, seen) in &os.entries {
            match seen.current {
                None => count("sleep"),
                Some((_, next)) if next.forget => count("forget"),
                Some((_, next)) if next.is_marked => count("a marked one goes on"),
                Some(_) => count("one without a mark runs"),
            }
            if before.is_none() && seen.current.is_some_and(|(_, next)| next.is_marked) {
                count("a marked one goes on after sleep");
                if seen.current.is_some_and(|(_, next)| !next.forget) {
                    count("the same without forgetting");
                }
            }
            before = seen.current;
            if let Cause::Call(registers) = cause
                && registers[FORMAT.number] == DISTRUST
            {
                match seen.answer {
                    Some(Answer::Result(0)) => count("distrust"),
                    Some(Answer::Result(NOT_STOPPED)) => count("NotStopped"),
                    Some(Answer::Result(NO_PROTECTION)) => count("NoProtection"),
                    Some(Answer::Result(EMPTY_SLOT)) => count("EmptySlot"),
                    _ => {}
                }
            }
            if seen.answer == Some(Answer::Again) {
                count("a long call");
            }
        }
        for life in &os.model.lives[THREADS + 1..] {
            count("a new Thread");
            if life.is_marked {
                count("a new Thread with a mark");
            }
        }
    }
    let rare: Vec<_> = counts.iter().filter(|(_, count)| **count < 10).collect();
    assert!(rare.is_empty() && counts.len() == 13, "{counts:#?}");
}
