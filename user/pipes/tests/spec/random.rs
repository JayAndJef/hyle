//! Long random sequences, compared with a model.
//!
//! **How it works:** `init` and up to 44 more programs send requests in any order, and end at
//! any time. After each step, the test collects all answers that have come, also those to
//! requests that have waited. The [model](crate::model) says whether each one is allowed, and
//! whether one is missing. At the end, all programs give up everything, and the server must
//! have room for 128 pipes again.
//!
//! **What makes hard cases frequent:**
//! - Most requests come from programs that can use the stream, and that do not wait. The others
//!   name any stream and any program.
//! - Many programs share few pipes. Sizes are very small, or about as large as a pipe.
//! - Some steps go to a limit: 30 programs that wait, 64 streams, 256 admissions and 128 pipes.
//! - A program ends with all that it has created, as in Hyle. The server hears of it at once
//!   or some steps later.
//!
//! **What the test does by itself,** because the pages leave the result open otherwise:
//! - If only some of the waiting streams have room, or if a message comes that is no request,
//!   the program sends `describe` before. Then the test asks which streams the program has.
//! - If somebody admits a program to a stream that it uses already, the program sends a request
//!   at once.
//! - Nobody repeats an admission while 256 of its own wait.
//! - If a program has ended while it waited for room, the server hears of it at once.
//!
//! **Which cases come** is part of the test: it fails if one of [`CASES`] never came.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::TestRunner;
use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;
use crate::model::{Admission, Answers, Model, Seen};

/// How many programs can run at the same time.
const MAX_PROGRAMS: usize = 45;

/// How many programs can have ended without the server having heard of it. It watches them too, and
/// keeps their buffers.
const MAX_UNNOTICED: usize = 40;

/// How many Pages the server can have. That is enough for 128 pipes and for the buffers of all
/// programs that run or of whose end it has not heard, with 16 Pages for each.
const SERVER_PAGES: u64 = 4_000;
const _: () = assert!((MAX_PIPES + MAX_PROGRAMS + MAX_UNNOTICED + 1) * 16 < SERVER_PAGES as usize);

/// The first number of those that never ask anything, for `admit`.
const NOBODY: u64 = 1_000_000;

/// How many of them there are. The server watches them too, and it can watch 256 programs.
const NOBODIES: u64 = 130;

/// The cases that must come in every run, however rare they are.
const CASES: [&str; 40] = [
    "a pipe is gone",
    "a program uses its admissions",
    "a request ends an older one",
    "a waiting reader gets bytes",
    "a waiting reader gets the end",
    "a waiting writer gets room",
    "a waiting writer hears that there is no reader",
    "a word that is not used",
    "admit",
    "admit: 256 wait",
    "admit: a program that has ended",
    "admit: not found",
    "admit: wrong program",
    "close: not found",
    "ended: a reader that waits",
    "ended: a writer that waits",
    "ended: before its first request, with an admission",
    "ended: one that never asks, with an admission",
    "ended: after a request, with a new admission",
    "ended: noticed later",
    "ended: noticed later, a reader that waits",
    "ended: the last user of a stream was an admission",
    "kind: not found",
    "make",
    "make: 128 pipes",
    "make: 63 streams",
    "more than 64 streams",
    "no buffer",
    "read or write: not found",
    "read: 30 wait",
    "read: bytes",
    "read: the end",
    "read: waits",
    "take_back ends something",
    "unknown operation",
    "write: 30 wait",
    "write: no reader",
    "write: takes a part",
    "write: takes all",
    "write: waits",
];

/// What happens next. The numbers choose one of those that exist at that moment.
#[derive(Clone, Debug)]
enum Step {
    /// A program creates another one, admits it to so many streams, and lets it ask for its
    /// buffer, or not.
    New(u16, Vec<u16>, bool),
    /// `make`.
    Make(u16),
    /// `read` or `write`, by somebody who can, or by anybody.
    Transfer(bool, u16, u64),
    /// The same, with any program and any stream.
    AnyTransfer(bool, u16, u16, u64),
    Close(u16, u16),
    Admit(u16, u16, u16),
    TakeBack(u16, u16),
    Kind(u16, u16),
    Hello(u16),
    Buffer(u16),
    /// Any message.
    Junk(u16, u64, [u64; 4]),
    /// A program ends with its family. The server hears of it now, or not.
    End(u16, bool),
    /// A program ends that has never asked anything, although it was admitted. Most of the
    /// time, all others have given up one of its streams before.
    EndNobody(u16),
    /// The server hears of all that have ended.
    Announce,
    /// Everybody asks for the kind of their streams, and of some others.
    Audit,
    /// The users of the other end of a pipe, at which somebody waits, give it up.
    GiveUp(u16),
    /// 31 new programs read or write at the same pipe.
    Crowd(u16, bool),
    /// New programs make pipes, until there are 128.
    AllPipes,
    /// A program makes pipes until it cannot any more, closes some streams, and is admitted to
    /// others.
    ManyStreams(u16, usize, usize),
    /// A program admits others, until 256 admissions wait.
    ManyAdmissions(u16, u16),
}

fn size() -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => 1..20_u64,
        8 => Just(65_536),
        4 => 60_000..65_536_u64,
        3 => 1..65_536_u64,
        1 => select(vec![0, 65_537, u64::MAX]),
    ]
}

fn word() -> impl Strategy<Value = u64> {
    prop_oneof![3 => Just(0), 3 => 0..12_u64, 1 => any::<u64>()]
}

fn label() -> impl Strategy<Value = u64> {
    prop_oneof![
        4 => READ..=KIND,
        1 => Just(LISTEN + 1),
        2 => select(vec![MAKE, DESCRIBE, BUFFER, DESCRIBE_STREAMS, BUFFER_OF_STREAMS]),
        1 => any::<u64>(),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let n = any::<u16>;
    prop_oneof![
        100 => (n(), vec(n(), 0..4), prop::bool::weighted(0.7))
            .prop_map(|(by, streams, asks)| Step::New(by, streams, asks)),
        60 => n().prop_map(Step::Make),
        500 => (any::<bool>(), n(), size())
            .prop_map(|(writes, who, size)| Step::Transfer(writes, who, size)),
        30 => (any::<bool>(), n(), n(), size())
            .prop_map(|(writes, who, stream, size)| Step::AnyTransfer(writes, who, stream, size)),
        90 => (n(), n()).prop_map(|(who, stream)| Step::Close(who, stream)),
        90 => (n(), n(), n()).prop_map(|(who, stream, to)| Step::Admit(who, stream, to)),
        50 => (n(), n()).prop_map(|(who, target)| Step::TakeBack(who, target)),
        20 => (n(), n()).prop_map(|(who, stream)| Step::Kind(who, stream)),
        20 => n().prop_map(Step::Hello),
        20 => n().prop_map(Step::Buffer),
        30 => (n(), label(), [word(), word(), word(), word()])
            .prop_map(|(who, label, words)| Step::Junk(who, label, words)),
        60 => (n(), any::<bool>()).prop_map(|(who, now)| Step::End(who, now)),
        15 => n().prop_map(Step::EndNobody),
        20 => Just(Step::Announce),
        3 => Just(Step::Audit),
        25 => n().prop_map(Step::GiveUp),
        5 => (n(), any::<bool>()).prop_map(|(who, writes)| Step::Crowd(who, writes)),
        2 => Just(Step::AllPipes),
        8 => (n(), 0..4_usize, 1..6_usize)
            .prop_map(|(who, closed, new)| Step::ManyStreams(who, closed, new)),
        5 => (n(), n()).prop_map(|(who, stream)| Step::ManyAdmissions(who, stream)),
    ]
}

/// Returns the one of these that a number stands for.
fn choose<T: Copy>(from: &[T], number: u16) -> Option<T> {
    from.get(usize::from(number).checked_rem(from.len())?)
        .copied()
}

/// Returns whether the message alone shows that it is no valid request.
fn is_malformed(program: u64, label: u64, words: [u64; 4]) -> bool {
    let used = match label {
        READ | WRITE | ADMIT => 2,
        CLOSE | TAKE_BACK | KIND => 1,
        MAKE | DESCRIBE | DESCRIBE_STREAMS | BUFFER | BUFFER_OF_STREAMS => 0,
        _ => return true,
    };
    let is_wrong = words[1] == 0 || words[1] > LAST_PROGRAM || words[1] == program;
    words[used..].iter().any(|word| *word != 0) || (label == ADMIT && is_wrong)
}

/// The server, the programs and the model.
struct Runner<'w, 'a> {
    world: &'w World<'a>,
    model: Model,
    /// The programs that run.
    programs: BTreeMap<u64, Program<'w, 'a>>,
    /// The requests that wait, and whether they are to read.
    waiters: BTreeMap<u64, (Waiter<'w, 'a>, bool)>,
    /// The programs that have asked something.
    known: BTreeSet<u64>,
    /// The programs that have ended, but the server has not heard of it.
    unnoticed: Vec<u64>,
    /// How many of them have waited.
    unnoticed_waiters: usize,
    /// The number of the last program.
    last: u64,
    /// The numbers of those that never ask anything, and have not ended.
    nobodies: Vec<u64>,
    /// The number of the next one of them.
    next_nobody: u64,
    /// How many times somebody has written.
    writes: u32,
}

impl<'w, 'a> Runner<'w, 'a> {
    fn new(world: &'w World<'a>) -> Self {
        world.set_limit(SERVER_PAGES);
        let mut runner = Self {
            world,
            model: Model::default(),
            programs: BTreeMap::new(),
            waiters: BTreeMap::new(),
            known: BTreeSet::new(),
            unnoticed: Vec::new(),
            unnoticed_waiters: 0,
            last: 19,
            nobodies: (NOBODY..NOBODY + NOBODIES).collect(),
            next_nobody: NOBODY + NOBODIES,
            writes: 0,
        };
        runner.start(1, 0);
        runner.send(1, BUFFER, &[], &[]);
        runner
    }

    /// Lets a program exist.
    fn start(&mut self, number: u64, creator: u64) {
        let program = self.world.new_program(number, creator);
        self.programs.insert(number, program);
        self.model.creators.insert(number, creator);
    }

    /// Lets a new program exist, if there is room.
    fn start_child(&mut self, creator: u64) -> Option<u64> {
        if self.programs.len() >= MAX_PROGRAMS {
            return None;
        }
        self.last += 1;
        self.start(self.last, creator);
        Some(self.last)
    }

    /// Takes the answers that have come.
    fn collect(&mut self) -> Answers {
        let mut answers = Answers::new();
        for (number, (waiter, reads)) in &self.waiters {
            let Some(result) = waiter.result() else {
                continue;
            };
            let bytes = match result {
                Ok([count, ..]) if *reads => {
                    let count = usize::try_from(count).unwrap().min(BUFFER_SIZE);
                    self.programs[number].get(count)
                }
                _ => Vec::new(),
            };
            answers.insert(*number, Seen { result, bytes });
        }
        self.waiters
            .retain(|number, _| !answers.contains_key(number));
        answers
    }

    /// Sends a message. If the same program waits, that request must end with `Gone`.
    fn begin(&mut self, program: u64, label: u64, words: [u64; 4]) {
        let waiter = self.programs[&program].begin(label, &words);
        self.known.insert(program);
        if let Some((old, _)) = self.waiters.insert(program, (waiter, label == READ)) {
            assert_eq!(old.result(), Some(Err(Error::Gone)));
            self.model.stop_waiting(program);
            self.model.count("a request ends an older one");
        }
    }

    /// Sends a message, and compares everything that happens with the model.
    fn send(&mut self, program: u64, label: u64, words: &[u64], data: &[u8]) {
        let mut all = [0; 4];
        all[..words.len()].copy_from_slice(words);
        if self.unnoticed_waiters > 0 && self.model.waiting().len() + self.unnoticed_waiters >= 29 {
            self.announce();
        }
        let arriving = self.model.arriving(program);
        if self.model.streams_of(program).len() + arriving.len() > 64 {
            self.find_out(program, &arriving);
        }
        if self.model.is_admitted(program) && is_malformed(program, label, all) {
            self.send(program, DESCRIBE, &[], &[]);
        }
        let arriving = self.model.arriving(program);
        self.programs[&program].put(data);
        self.begin(program, label, all);
        let mut answers = self.collect();
        if let (BUFFER | BUFFER_OF_STREAMS, Some(seen)) = (label, answers.get(&program))
            && let Ok([share, ..]) = seen.result
            && !self.model.with_buffer.contains(&program)
        {
            self.programs.get_mut(&program).unwrap().map(share);
        }
        self.model.arrive(program, &arriving, &mut answers);
        self.model.request(program, label, all, data, &mut answers);
        assert!(answers.is_empty(), "nothing explains {answers:?}");
    }

    /// Asks which streams a program has got, because there was no room for all of them.
    fn find_out(&mut self, program: u64, arriving: &BTreeSet<u64>) {
        let before = self.model.streams_of(program).len();
        self.begin(program, DESCRIBE, [0; 4]);
        let mut answers = self.collect();
        let own = answers.remove(&program).unwrap();
        assert_eq!(own.result, Ok([14, 1, 0, 0]));
        let mut chosen = arriving.clone();
        chosen.retain(|stream| self.programs[&program].uses(*stream));
        assert_eq!(before + chosen.len(), 64);
        self.model.count("more than 64 streams");
        self.model.arrive(program, &chosen, &mut answers);
        assert!(answers.is_empty(), "nothing explains {answers:?}");
    }

    /// Lets the server hear of all that have ended.
    fn announce(&mut self) {
        self.world.announce();
        let ended = std::mem::take(&mut self.unnoticed);
        self.unnoticed_waiters = 0;
        let mut answers = self.collect();
        self.model.end(&ended, &mut answers);
        assert!(answers.is_empty(), "nothing explains {answers:?}");
    }

    /// Ends a program with all that it has created.
    fn end(&mut self, program: u64, now: bool) {
        let mut family = vec![program];
        let mut next = 0;
        while let Some(creator) = family.get(next).copied() {
            let creators = self.model.creators.iter();
            let created = creators
                .filter(|(number, by)| **by == creator && self.programs.contains_key(number));
            family.extend(created.map(|(number, _)| *number));
            next += 1;
        }
        let mut now = now;
        for number in &family {
            if self.model.is_admitted(*number) {
                self.model.count(if self.known.contains(number) {
                    "ended: after a request, with a new admission"
                } else {
                    "ended: before its first request, with an admission"
                });
            }
            now |= self.model.waits_for_room(*number);
            if self.model.is_last_user(*number) {
                self.model
                    .count("ended: the last user of a stream was an admission");
            }
        }
        for number in family.iter().rev() {
            self.world.end_silently(*number);
            self.programs.remove(number);
            if let Some((_, reads)) = self.waiters.remove(number) {
                self.model.count(if reads {
                    "ended: a reader that waits"
                } else {
                    "ended: a writer that waits"
                });
                if !now {
                    self.model
                        .count("ended: noticed later, a reader that waits");
                }
                self.unnoticed_waiters += 1;
                self.model.stop_waiting(*number);
            }
            self.unnoticed.push(*number);
        }
        if now || self.unnoticed.len() > MAX_UNNOTICED {
            self.announce();
        } else {
            self.model.count("ended: noticed later");
        }
    }

    /// Returns a program that runs. Most of the time, it does not wait.
    fn program(&self, number: u16) -> u64 {
        let any = number.is_multiple_of(8);
        let programs = self.programs.keys().copied();
        let programs: Vec<_> = programs
            .filter(|program| any || !self.waiters.contains_key(program))
            .collect();
        choose(&programs, number / 8).unwrap_or(1)
    }

    /// Returns a stream. Most of the time, the program uses it.
    fn stream(&self, program: u64, number: u16) -> u64 {
        let from = match number % 16 {
            0 => return 0,
            1 => return u64::from(number),
            2 | 3 => self.model.all_streams(),
            _ => self.model.streams_of(program),
        };
        choose(&from, number / 16).unwrap_or(999_999)
    }

    /// Ends a program that has never asked anything. Another one takes its place.
    fn end_nobody(&mut self, program: u64) {
        self.nobodies.retain(|other| *other != program);
        self.nobodies.push(self.next_nobody);
        self.next_nobody += 1;
        self.model
            .count("ended: one that never asks, with an admission");
        if self.model.is_last_user(program) {
            self.model
                .count("ended: the last user of a stream was an admission");
        }
        self.world.end_silently(program);
        self.unnoticed.push(program);
        self.announce();
    }

    /// Returns a program to admit. Most of the time, the giver has created it.
    fn target(&self, giver: u64, number: u16) -> u64 {
        let which = number / 16;
        let from: Vec<u64> = match number % 16 {
            0 => return choose(&[0, giver, LAST_PROGRAM + 1, u64::MAX], which).unwrap(),
            1 => return choose(&[LAST_PROGRAM, NOBODY + 1_000, self.last], which).unwrap(),
            2 => {
                let ended = (20..=self.last).rev();
                let ended = ended.filter(|program| self.model.has_ended(*program));
                ended.take(8).collect()
            }
            3..5 => self.programs.keys().copied().collect(),
            _ => {
                let programs = self.programs.keys().copied();
                programs
                    .filter(|program| self.model.creators[program] == giver)
                    .collect()
            }
        };
        let nobody = choose(&self.nobodies, which);
        choose(&from, which).or(nobody).unwrap()
    }

    /// Reads or writes this many bytes.
    fn transfer(&mut self, writes: bool, program: u64, stream: u64, size: u64) {
        let mut data = Vec::new();
        if writes && (1..=65_536).contains(&size) {
            self.writes += 1;
            data = pattern(self.writes, usize::try_from(size).unwrap());
        }
        let label = if writes { WRITE } else { READ };
        self.send(program, label, &[stream, size], &data);
    }

    /// Admits a program, if the pages say what happens then.
    fn let_in(&mut self, giver: u64, stream: u64, target: u64) {
        if self.unnoticed.contains(&target) {
            self.announce();
        }
        // The request itself can use up an admission for the giver, but none that it has given.
        let admission = Admission {
            giver,
            target,
            stream,
        };
        if self.model.given(giver) >= 256 && self.model.admissions.contains(&admission) {
            return;
        }
        self.send(giver, ADMIT, &[stream, target], &[]);
        if self.programs.contains_key(&target) && self.model.streams_of(target).contains(&stream) {
            self.send(target, DESCRIBE, &[], &[]);
        }
    }

    /// Makes pipes until it fails.
    fn make_all(&mut self, program: u64) {
        let mut before = usize::MAX;
        while before != self.model.streams_of(program).len() {
            before = self.model.streams_of(program).len();
            self.send(program, MAKE, &[], &[]);
        }
    }

    fn step(&mut self, step: &Step) {
        match *step {
            Step::New(by, ref streams, asks) => {
                let creator = self.program(by);
                let Some(child) = self.start_child(creator) else {
                    return;
                };
                for number in streams {
                    let own = self.model.streams_of(creator);
                    if let Some(stream) = choose(&own, *number) {
                        self.let_in(creator, stream, child);
                    }
                }
                if asks {
                    self.send(child, BUFFER, &[], &[]);
                }
            }
            Step::Make(who) => self.send(self.program(who), MAKE, &[], &[]),
            Step::Transfer(writes, who, size) => {
                let mut ends = Vec::new();
                for program in self.programs.keys() {
                    if !self.waiters.contains_key(program) {
                        let streams = self.model.ends_of(*program, writes);
                        ends.extend(streams.into_iter().map(|stream| (*program, stream)));
                    }
                }
                if let Some((program, stream)) = choose(&ends, who) {
                    self.transfer(writes, program, stream, size);
                }
            }
            Step::AnyTransfer(writes, who, stream, size) => {
                let program = self.program(who);
                self.transfer(writes, program, self.stream(program, stream), size);
            }
            Step::Close(who, stream) => {
                let program = self.program(who);
                self.send(program, CLOSE, &[self.stream(program, stream)], &[]);
            }
            Step::Admit(who, stream, target) => {
                let giver = self.program(who);
                let stream = self.stream(giver, stream);
                self.let_in(giver, stream, self.target(giver, target));
            }
            Step::TakeBack(who, target) => {
                let admissions: Vec<_> = self.model.admissions.iter().copied().collect();
                let program = self.program(who);
                match choose(&admissions, target / 4) {
                    Some(one) if target % 4 > 0 && self.programs.contains_key(&one.giver) => {
                        self.send(one.giver, TAKE_BACK, &[one.target], &[]);
                    }
                    _ => {
                        let target = self.target(program, target);
                        self.send(program, TAKE_BACK, &[target], &[]);
                    }
                }
            }
            Step::Kind(who, stream) => {
                let program = self.program(who);
                self.send(program, KIND, &[self.stream(program, stream)], &[]);
            }
            Step::Hello(who) => self.send(self.program(who), DESCRIBE_STREAMS, &[], &[]),
            Step::Buffer(who) => self.send(self.program(who), BUFFER_OF_STREAMS, &[], &[]),
            Step::Junk(who, label, words) => {
                let program = self.program(who);
                match label {
                    ADMIT if words[2..] == [0; 2] => self.let_in(program, words[0], words[1]),
                    WRITE if words[2..] == [0; 2] => {
                        self.transfer(true, program, words[0], words[1]);
                    }
                    _ => self.send(program, label, &words, &[]),
                }
            }
            Step::End(who, now) => {
                // Those that wait end as often as the others.
                let programs: Vec<_> = self.programs.keys().copied().skip(1).collect();
                if let Some(program) = choose(&programs, who) {
                    self.end(program, now);
                }
            }
            Step::EndNobody(which) => {
                let targets = self.model.admissions.iter().map(|one| one.target);
                let targets: BTreeSet<_> = targets.collect();
                let targets: Vec<_> = targets
                    .into_iter()
                    .filter(|target| self.nobodies.contains(target))
                    .collect();
                if let Some(program) = choose(&targets, which) {
                    let mut admissions = self.model.admissions.iter();
                    let last = admissions.rfind(|one| one.target == program);
                    if let Some(stream) = last.map(|one| one.stream)
                        && which % 4 > 0
                    {
                        self.leave(stream, Some(program));
                    }
                    self.end_nobody(program);
                }
            }
            Step::Announce => self.announce(),
            Step::Audit => self.audit(),
            Step::GiveUp(which) => self.give_up(which),
            Step::Crowd(who, writes) => self.crowd(who, writes),
            Step::AllPipes => {
                while self.model.pipe_count() < MAX_PIPES {
                    let Some(program) = self.start_child(1) else {
                        return;
                    };
                    self.make_all(program);
                }
                let user = self.start_child(1).unwrap_or(1);
                self.send(user, MAKE, &[], &[]);
            }
            Step::ManyStreams(who, closed, new) => {
                let child = self.program(who);
                let creator = self.model.creators[&child];
                if child == 1 {
                    return;
                }
                self.make_all(child);
                for _ in 0..closed {
                    let last = self.model.streams_of(child).pop();
                    self.send(child, CLOSE, &[last.unwrap_or(0)], &[]);
                }
                self.send(creator, MAKE, &[], &[]);
                for stream in self.model.streams_of(creator).into_iter().rev().take(new) {
                    self.let_in(creator, stream, child);
                }
            }
            Step::ManyAdmissions(who, stream) => {
                let giver = self.program(who);
                // One stream is too few, because the server cannot watch 256 other programs.
                self.send(giver, MAKE, &[], &[]);
                self.send(giver, MAKE, &[], &[]);
                let streams = self.model.streams_of(giver);
                let stream = choose(&streams, stream).unwrap_or(0);
                for new in streams.into_iter().rev().take(2) {
                    for target in self.nobodies.clone() {
                        if self.model.given(giver) < 256 {
                            self.send(giver, ADMIT, &[new, target], &[]);
                        }
                    }
                }
                self.let_in(giver, stream, NOBODY + 1_000);
            }
        }
    }

    /// Lets every program that does not wait ask for each of its streams, and for some others.
    fn audit(&mut self) {
        let programs: Vec<_> = self.programs.keys().copied().collect();
        for program in programs {
            if !self.waiters.contains_key(&program) {
                let mut streams = self.model.streams_of(program);
                streams.extend(self.model.all_streams().into_iter().rev().take(8));
                for stream in streams {
                    self.send(program, KIND, &[stream], &[]);
                }
            }
        }
    }

    /// Closes the other end of a pipe at which somebody waits, and takes back all admissions
    /// to it. Of the users, only those that wait elsewhere stay.
    fn give_up(&mut self, which: u16) {
        let waiting: Vec<_> = self.model.waiting().into_iter().collect();
        let Some(program) = choose(&waiting, which) else {
            return;
        };
        self.leave(self.model.other_end(program), None);
    }

    /// Lets everybody who does not wait close a stream, and takes back all admissions to it,
    /// except those for one program.
    fn leave(&mut self, other: u64, except: Option<u64>) {
        let programs: Vec<_> = self.programs.keys().copied().collect();
        for program in programs {
            if !self.waiters.contains_key(&program)
                && self.model.streams_of(program).contains(&other)
            {
                self.send(program, CLOSE, &[other], &[]);
            }
        }
        for one in self.model.admissions.clone() {
            if one.stream == other
                && Some(one.target) != except
                && self.programs.contains_key(&one.giver)
            {
                self.send(one.giver, TAKE_BACK, &[one.target], &[]);
            }
        }
    }

    /// Lets 31 new programs use one end of a pipe, which is empty or full at first.
    fn crowd(&mut self, who: u16, writes: bool) {
        let maker = self.program(who);
        let room = self.programs.len() + 31 <= MAX_PROGRAMS;
        if !room || !self.model.with_buffer.contains(&maker) || self.model.given(maker) > 30 {
            return;
        }
        let before: BTreeSet<_> = self.model.streams_of(maker).into_iter().collect();
        self.send(maker, MAKE, &[], &[]);
        let after = self.model.ends_of(maker, writes).into_iter();
        let Some(stream) = after.last().filter(|stream| !before.contains(stream)) else {
            return;
        };
        while writes && !self.waiters.contains_key(&maker) {
            self.transfer(true, maker, stream, 65_536);
            if self.model.waiting().len() >= 30 {
                break;
            }
        }
        for size in 1..=31 {
            let Some(child) = self.start_child(maker) else {
                return;
            };
            self.send(maker, ADMIT, &[stream, child], &[]);
            self.send(child, BUFFER, &[], &[]);
            self.transfer(writes, child, stream, size);
        }
    }

    /// Ends all programs but `init`, which gives up everything it has.
    fn finish(mut self) -> Model {
        self.audit();
        self.announce();
        while let Some(program) = self.programs.keys().copied().next_back()
            && program != 1
        {
            self.end(program, true);
        }
        for stream in self.model.streams_of(1) {
            self.send(1, CLOSE, &[stream], &[]);
        }
        while let Some(one) = self.model.admissions.first().copied() {
            assert_eq!(one.giver, 1);
            self.send(1, TAKE_BACK, &[one.target], &[]);
        }
        assert_eq!(self.model.pipe_count(), 0);
        assert_eq!(self.world.free_pipes(2_000_000), MAX_PIPES);
        self.model
    }
}

#[test]
fn random_sequences_do_what_the_pages_say() {
    let cases = RefCell::new(BTreeMap::<&str, u64>::new());
    let config = ProptestConfig {
        cases: 120,
        failure_persistence: None,
        // The stand-in never gives memory back, about 9 MB for each sequence.
        max_shrink_iters: 250,
        ..ProptestConfig::default()
    };
    let result = TestRunner::new(config).run(&vec(step(), 0..300), |steps| {
        let root = StandIn::root();
        let world = World::new(&root);
        let mut runner = Runner::new(&world);
        for step in &steps {
            runner.step(step);
        }
        let model = runner.finish();
        for (case, count) in model.cases {
            *cases.borrow_mut().entry(case).or_default() += count;
        }
        Ok(())
    });
    if let Err(error) = result {
        panic!("{error}");
    }
    let cases = cases.into_inner();
    println!("{cases:#?}");
    for case in CASES {
        assert!(cases.contains_key(case), "never tested: {case}");
    }
}

/// The most that the server ever has to keep in these sequences: all pipes, the buffers of all
/// programs that run, and those of the ones of whose end it has not heard.
#[test]
fn the_server_has_memory_for_the_largest_sequence() {
    let root = StandIn::root();
    let world = World::new(&root);
    let mut runner = Runner::new(&world);
    let new = Step::New(0, Vec::new(), true);
    runner.step(&Step::AllPipes);
    while runner.programs.len() < MAX_PROGRAMS {
        runner.step(&new);
    }
    for _ in 0..MAX_UNNOTICED {
        // The last one, so that all pipes stay.
        let last = u16::try_from(runner.programs.len() - 2).unwrap();
        runner.step(&Step::End(last, false));
        runner.step(&new);
    }
    assert_eq!(runner.model.pipe_count(), MAX_PIPES);
    assert_eq!(runner.programs.len(), MAX_PROGRAMS);
    assert_eq!(runner.unnoticed.len(), MAX_UNNOTICED);
    runner.finish();
}
