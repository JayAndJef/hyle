//! Random programs, compared with the model after every entry into the kernel.
//!
//! Several Threads share all slots, so each can do everything to all others. What a Thread does
//! next is chosen by chance, but depends on the state: one that works on a request answers it
//! more often than others. Thread 1 has the highest priority. It waits for the interrupt, and
//! starts others again, so that a sequence never comes to its end early.
//!
//! Some situations need several Threads to work together, and would hardly ever come up by
//! chance. So there are three kinds of sequences, see [`Kind`].

use std::hash::{BuildHasher, Hasher, RandomState};

use crate::model::Broken;
use crate::numbers::*;
use crate::os::*;

/// The Thread that never stops for good.
const BOSS: usize = 1;

/// The Notification of the interrupt, where only the boss waits.
const BOSS_BELL: usize = 0;

/// What the Threads of a sequence prefer to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Anything.
    Mixed,
    /// Each serves an Endpoint of its own, and mostly asks the next one before it answers. So
    /// chains with more than 9 servers come up.
    Chain,
    /// Servers leave their work to others for a while. So several of them are Ready, and work
    /// for clients with the same share. The boss uses this share up, or changes the servers.
    Crowd,
}

/// What is different from sequence to sequence.
struct Program {
    os: Os,
    dice: Dice,
    scene: Scene,
    kind: Kind,
    /// The last server of a chain. It leaves its work to others for a while, too.
    last: usize,
    /// Whether anybody uses shares.
    has_shares: bool,
    /// The shares that come up.
    shares: Vec<u64>,
}

impl Program {
    /// Boots a random scene, in which some Threads run already.
    fn new(seed: u64, subject: Subject, has_shares: bool) -> Result<Self, String> {
        let mut dice = Dice(seed);
        let kind = if cfg!(miri) {
            Kind::Mixed
        } else {
            dice.one_of(&[
                Kind::Mixed,
                Kind::Mixed,
                Kind::Chain,
                Kind::Chain,
                Kind::Crowd,
            ])
        };
        let is_chain = kind == Kind::Chain;
        let mut threads = vec![40];
        let others = match kind {
            _ if cfg!(miri) => 3,
            Kind::Mixed => 3 + dice.index(5),
            Kind::Chain => 11,
            Kind::Crowd => 8,
        };
        for _ in 0..others {
            let is_equal = kind == Kind::Crowd;
            threads.push(if is_equal {
                20
            } else {
                dice.one_of(&[10, 20, 20, 30])
            });
        }
        let own_endpoints = if is_chain { threads.len() + 1 } else { 3 };
        let mut scene = Scene {
            endpoints: own_endpoints,
            replies: if is_chain { 14 } else { 4 },
            bells: 3,
            threads,
            handlers: Vec::new(),
        };
        for thread in 2..=scene.threads.len() {
            if dice.once_in(2) {
                scene.handlers.push((thread, dice.index(scene.endpoints)));
            }
        }
        let last = dice.one_of(&[3, 4, scene.endpoints - 1]);
        let shares = vec![0, 1 + dice.below(60), 63];
        let os = Os::boot(&scene, subject, true);
        let mut program = Self {
            os,
            dice,
            scene,
            kind,
            last,
            has_shares,
            shares,
        };
        program.prepare()?;
        Ok(program)
    }

    /// The first program hands out shares, starts most Threads and stops itself.
    fn prepare(&mut self) -> Result<(), String> {
        let mut asks = Vec::new();
        // Then a share often has several servers that work for it.
        let is_one_share = self.kind == Kind::Crowd || self.dice.once_in(2);
        if self.has_shares {
            for share in self.shares.clone() {
                let amount = self.amount(share);
                asks.push(set_share(share, amount));
            }
            for thread in 1..=self.scene.threads.len() {
                if !self.dice.once_in(4) {
                    let share = if is_one_share && !self.dice.once_in(4) {
                        self.shares[0]
                    } else {
                        self.dice.one_of(&self.shares)
                    };
                    asks.push(use_share(thread, share));
                }
            }
        }
        let first = self.dice.index(self.scene.threads.len());
        for number in 0..self.scene.threads.len() {
            asks.push(start(1 + (first + number) % self.scene.threads.len()));
        }
        asks.push(stop(0));
        for ask in asks {
            // A Thread that is covered displaces the first program.
            while self.os.seen.current != Some(0) {
                self.step()?;
            }
            self.ask(ask, 1, PLENTY)?;
            while self.os.seen.current == Some(0) && self.os.must_repeat() {
                let again = self.os.seen.registers.clone().unwrap();
                self.ask(Ask(*again), 1, PLENTY)?;
            }
        }
        Ok(())
    }

    fn amount(&mut self, share: u64) -> u64 {
        // Most clients of a crowd use the first share.
        if self.kind == Kind::Crowd && share == self.shares[0] {
            return self.dice.one_of(&[50, 300, 300, 1000]);
        }
        self.dice.one_of(&[0, 1, 5, 20, 50, 100, 300, 1000])
    }

    fn ask(&mut self, ask: Ask, time: u64, steps: u32) -> Result<(), String> {
        // A call that is made again has the address of the instruction itself.
        let mut registers = ask.0;
        registers[FORMAT.instruction] = crate::model::RETURN;
        // The model knows how `set_share` stops halfway, and not how `revoke` does.
        let steps = if registers[FORMAT.number] == SET_SHARE {
            steps
        } else {
            PLENTY
        };
        let cause = Cause::Call(Box::new(registers));
        self.os.try_to_enter(self.os.now + time, &cause, steps)
    }

    /// Something happens: the current Thread does something, or an interrupt comes.
    fn step(&mut self) -> Result<(), String> {
        let now = self.os.now;
        let Some(current) = self.os.seen.current else {
            let time = 1 + self.dice.one_of(&[0, 40, PERIOD / 2, 3 * PERIOD]);
            let time = 1 + self.dice.below(time);
            let has_dying = self.os.model().has_dying();
            let cause = if has_dying {
                Cause::Sweep
            } else {
                Cause::Interrupt
            };
            return self.os.try_to_enter(now + time, &cause, PLENTY);
        };
        let until = self.os.seen.deadline.unwrap_or(0).max(now + 1) - now;
        let servers = self.os.model().ready_servers().len();
        let is_hog = self.kind == Kind::Crowd && current == BOSS && servers > 0;
        // A server that pays for itself works until its client has time again.
        let is_alone = self.kind == Kind::Crowd && self.os.model().pays_for_itself();
        let goes_on = is_hog && self.dice.below(10) < if servers > 1 { 8 } else { 3 }
            || is_alone && self.dice.once_in(2);
        let mut time = match self.dice.below(10) {
            // The boss uses up the share.
            _ if goes_on => {
                return self.os.try_to_enter(now + until, &Cause::Timer, PLENTY);
            }
            // Two entries can come at the same time.
            0..=4 => self.dice.below(20),
            _ if self.kind == Kind::Crowd && !self.dice.once_in(4) => 1,
            5 | 6 => 1 + self.dice.below(400),
            7 | 8 => until,
            // The kernel is late.
            _ if self.dice.once_in(8) => until + self.dice.below(2 * PERIOD),
            _ => until + self.dice.below(30),
        };
        if time > until && !self.dice.once_in(4) {
            time = until;
        }
        let steps = self.dice.one_of(&[1, 2, 3, PLENTY]);
        if self.os.must_repeat() && !self.dice.once_in(20) {
            let again = self.os.seen.registers.clone().unwrap();
            return self.ask(Ask(*again), time, steps);
        }
        if self.kind == Kind::Crowd && current != BOSS && self.dice.once_in(5) {
            return self.os.try_to_enter(now + time, &Cause::Interrupt, PLENTY);
        }
        let cause = match self.dice.below(40) {
            0..=6 => Cause::Timer,
            7 | 8 if current != BOSS && current != 0 => Cause::Fault([14, now, 4, 0x1000]),
            9 => Cause::Interrupt,
            10 => Cause::Sweep,
            _ => {
                let ask = self.choose(current);
                return self.ask(ask, time, steps);
            }
        };
        self.os.try_to_enter(now + time, &cause, PLENTY)
    }

    /// Chooses a call for the current Thread.
    fn choose(&mut self, current: usize) -> Ask {
        if current == 0 {
            return time_used(self.shares[0]);
        }
        if current == BOSS {
            let mut stopped = self.os.model().stopped();
            // The first program has done its work.
            stopped.retain(|thread| *thread != 0);
            if !stopped.is_empty() && self.dice.once_in(2) {
                return start(self.dice.one_of(&stopped));
            }
            let servers = self.os.model().ready_servers();
            let callers = self.os.model().callers();
            if self.kind == Kind::Crowd && self.has_shares && !servers.is_empty() {
                let share = self.dice.one_of(&self.shares);
                return match self.dice.below(9) {
                    8 => {
                        let server = self.dice.one_of(&servers);
                        match self.os.model().share_of(server) {
                            Some(own) if own != self.shares[0] => set_share(own, self.amount(own)),
                            // The first share pays for most of them, so it stays.
                            _ => use_share(server, self.shares[1]),
                        }
                    }
                    0 => use_share(self.dice.one_of(&servers), share),
                    1 => use_share(BOSS, self.shares[0]),
                    2..=4 => time_used(share),
                    5 | 6 if !callers.is_empty() => self.end_a_request(&callers),
                    _ => wait(BOSS_BELL),
                };
            }
            let is_rare = self.kind == Kind::Crowd;
            if !self.dice.once_in(if is_rare { 10 } else { 2 }) {
                return wait(BOSS_BELL);
            }
            // Somebody else stops waiting for an answer, while its server is Ready.
            if !callers.is_empty() && self.dice.once_in(2) {
                return self.end_a_request(&callers);
            }
            return self.manage(current);
        }
        let is_chain = self.kind == Kind::Chain;
        let own = if is_chain {
            current
        } else {
            self.dice.index(self.scene.endpoints)
        };
        let next = if is_chain && !self.dice.once_in(10) {
            (current + 1) % self.scene.endpoints
        } else {
            self.dice.index(self.scene.endpoints)
        };
        let free = self.os.model().free_reply();
        let free = free.unwrap_or_else(|| self.dice.index(self.scene.replies));
        if is_chain && !self.dice.once_in(5) {
            if self.os.model().is_serving() || current == 2 {
                if current < self.last {
                    return call(next);
                }
                if self.dice.once_in(2) {
                    return yield_now();
                }
            } else {
                return recv(own, free);
            }
        }
        if let Some(request) = self.os.model().request() {
            if self.kind == Kind::Crowd && !self.dice.once_in(4) {
                let stopped = self.os.model().stopped();
                // The boss can be Stopped too. The first program stays so.
                return match stopped.last() {
                    Some(thread) if *thread > BOSS && self.dice.once_in(4) => start(*thread),
                    _ => yield_now(),
                };
            }
            match self.dice.below(13) {
                0 | 1 => return reply(request),
                2..=4 => return reply_recv(own, request),
                5 => return wait(1 + self.dice.index(2)),
                6 => {
                    let ask = recv(own, free);
                    let has_bell = self.dice.once_in(2);
                    return if has_bell { ask.or_bell(1) } else { ask };
                }
                7 | 8 => return self.manage(current),
                9 => return yield_now(),
                _ => return call(next),
            }
        }
        if self.kind == Kind::Crowd && !self.dice.once_in(5) {
            // One half are servers, and the others are clients.
            let is_server = current.is_multiple_of(2);
            return if is_server {
                recv(own, free)
            } else {
                call(next)
            };
        }
        match self.dice.below(16) {
            0..=4 => recv(own, free),
            5..=7 => call(next),
            8 => recv(own, free).or_bell(1 + self.dice.index(2)),
            9 => match self.dice.below(3) {
                0 => recv_without_reply(own),
                1 => reply_recv(own, free),
                // This Reply can be in use.
                _ => recv(own, self.dice.index(self.scene.replies)),
            },
            10 => send(next),
            11 => wait(1 + self.dice.index(2)),
            12 => yield_now(),
            13 => reply(self.dice.index(self.scene.replies)).labelled(self.dice.below(2)),
            _ => self.manage(current),
        }
    }

    /// Chooses a call by which one of these stops waiting for its answer.
    fn end_a_request(&mut self, callers: &[(usize, usize)]) -> Ask {
        let (caller, request) = self.dice.one_of(callers);
        match self.dice.below(8) {
            0..=3 if caller != 0 => stop(caller),
            4 => destroy(Object::Reply(request)),
            _ => reply(request),
        }
    }

    /// Chooses a call about other Threads or about shares.
    fn manage(&mut self, current: usize) -> Ask {
        // Nobody harms the boss.
        let other = 2 + self.dice.index(self.scene.threads.len() - 1);
        let share = self.dice.one_of(&self.shares);
        let kinds = if self.has_shares { 24 } else { 12 };
        match self.dice.below(kinds) {
            0 | 1 => signal(1 + self.dice.index(2)),
            2..=5 => start(other),
            6 | 7 => stop(other),
            8 | 9 => {
                let highest = self.scene.threads[current - 1];
                let priority = self.dice.one_of(&[10, 20, 30]);
                set_priority(other, priority.min(highest))
            }
            10 if self.dice.once_in(2) => destroy(match self.dice.below(4) {
                0 => Object::Thread(other),
                1 => Object::Endpoint(self.dice.index(self.scene.endpoints)),
                _ => Object::Reply(self.dice.index(self.scene.replies)),
            }),
            10 => delete(Object::Reply(self.dice.index(self.scene.replies)).slot()),
            11 => signal(1),
            12..=14 => set_share(share, self.amount(share)),
            15..=19 => use_share(1 + self.dice.index(self.scene.threads.len()), share),
            _ => time_used(share),
        }
    }
}

/// Runs a random program. Returns what is wrong.
fn sequence(seed: u64, subject: Subject, has_shares: bool) -> Result<(), String> {
    let steps = if cfg!(miri) { 12 } else { 150 };
    let explain = |problem| format!("KCORE_SEED={seed} repeats this sequence.\n{problem}");
    let mut program = Program::new(seed, subject, has_shares).map_err(explain)?;
    for _ in 0..steps {
        // In a few sequences, unfinished calls leave so much open that more steps take too long.
        if program.os.possible() > 200 {
            break;
        }
        program.step().map_err(explain)?;
    }
    Ok(())
}

/// Runs many random programs, each time others.
fn compare(subject: impl Fn(u64) -> Subject, has_shares: bool, count: u64) {
    let number = |name: &str| {
        let value = std::env::var(name).ok()?;
        Some(value.parse::<u64>().expect("a number"))
    };
    if let Some(seed) = number("KCORE_SEED") {
        return sequence(seed, subject(seed), has_shares).unwrap_or_else(|e| panic!("{e}"));
    }
    let mut seeds = Dice(RandomState::new().build_hasher().finish());
    let count = if cfg!(miri) {
        1
    } else {
        number("KCORE_CASES").unwrap_or(count)
    };
    for _ in 0..count {
        let seed = seeds.below(u64::MAX);
        sequence(seed, subject(seed), has_shares).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// The core does what the page says.
#[test]
fn the_core_behaves_like_the_page() {
    if std::env::var_os(MODEL_ONLY).is_none() {
        compare(|_| Subject::Core, true, 60);
    }
}

/// While nobody uses a share, the priority alone decides, as in `threads.md`.
#[test]
fn without_shares_only_the_priority_counts() {
    if std::env::var_os(MODEL_ONLY).is_none() {
        compare(|_| Subject::Core, false, 25);
    }
}

/// The model accepts itself, whatever it answers where the page leaves something open.
#[test]
#[cfg_attr(miri, ignore = "it does not run the core")]
fn the_model_accepts_itself() {
    compare(Subject::Model, true, 150);
}

/// The sequences notice every rule that a kernel could get wrong.
#[test]
#[cfg_attr(miri, ignore = "it does not run the core")]
fn every_broken_rule_is_noticed() {
    let is_missed = |rule: &Broken| {
        let mut seeds = 0..1500;
        !seeds.any(|seed| sequence(seed, Subject::Broken(*rule, seed), true).is_err())
    };
    // Four at a time, because this takes the longest of all tests.
    let missed: Vec<Broken> = std::thread::scope(|scope| {
        let parts = Broken::ALL.chunks(Broken::ALL.len().div_ceil(4));
        let find = |part: &'static [Broken]| {
            scope.spawn(move || part.iter().copied().filter(is_missed).collect::<Vec<_>>())
        };
        let threads: Vec<_> = parts.map(find).collect();
        { threads.into_iter() }
            .flat_map(|thread| thread.join().unwrap())
            .collect()
    });
    assert_eq!(missed, [], "nobody notices these");
}
