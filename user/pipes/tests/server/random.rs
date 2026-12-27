//! Long random sequences, compared with a model.
//!
//! **How it works:** several programs send requests in any order, also while others wait. After
//! each step, the [model](crate::model) says who must have been answered by now, and with which
//! words or bytes. Everybody else must still wait. The memory that the server uses must fit too.
//! At the end, all programs end, and nothing may be left.
//!
//! **What makes hard cases frequent:**
//! - There are few pipes, and most of the programs use the same ones, because a new program is
//!   admitted to the streams of its creator.
//! - Many requests are as large as a whole pipe, so it is often full. Others have a few bytes.
//! - Programs end at any moment, with all that they have created. The server hears of it at once
//!   or some steps later.
//! - In some sequences there are 34 programs, so more want to wait than can.
//! - In some, the memory is enough for only a few pipes and buffers.
//!
//! **Signals:** a program that was told `NotYet`, or that something is not ready, and that listens,
//! must get a signal in the very step in which that changes, and no other signal. If one event
//! answers two of its questions, that is one signal. Only if several programs have ended when the
//! server hears of it, there can be one for each of them.
//!
//! What a program writes is different each time. So a byte that is lost, doubled or at another
//! place shows.
//!
//! **How often each answer comes** was measured, and `every_case_is_frequent` checks it again
//! after each change: a case that never comes is not tested.

use std::collections::BTreeMap;

use abi::SlotName;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::{self, *};
use crate::model::{Model, Outcome, Reason, Request};

/// The first program, which nobody ends before the last step.
const FIRST: u64 = 20;

/// One thing that happens. A number for a program is a position in the list of those that run.
/// Numbers of streams and programs in the requests are chosen among those that exist, by
/// [`Runner::choose`].
#[derive(Clone, Debug)]
enum Step {
    /// A program sends a request. If it waits, another one is taken that does not.
    Ask(usize, Request),
    /// The same, but also if it waits. Its number can be lent to another program.
    AskAnyway(usize, Request),
    /// A new program begins. Its creator admits it to so many of its streams.
    Begin(usize, usize),
    /// A program does what the shell does for `a | b`: it makes a pipe, begins so many programs
    /// that read and so many that write, and closes both ends.
    Join(usize, usize, usize),
    /// A program does what the shell does for `sleep 1 | cat`, or for `yes | sleep 1` if that is
    /// true: the program at one end waits or asks, and the one at the other end never does. That
    /// one ends some time later, or at once.
    Sleep(usize, bool),
    /// A program does the same as in `Join` with 33 programs that read, and each of them does so
    /// at once.
    Crowd(usize),
    /// All that can write into a pipe do so until each of them waits.
    Fill(usize),
    /// A program writes into a pipe without waiting until there is no room, and asks once more,
    /// with a text of this length.
    FillNow(usize, u64),
    /// All that can read from a pipe do so once without waiting, with so many bytes.
    Drain(usize, u64),
    /// All that use a stream ask whether it is ready.
    AskAll(usize),
    /// All users of the other end of a pipe at which somebody waits close it.
    Leave(usize),
    /// A program makes pipes until it cannot any more, and closes them again.
    MakeMany(usize),
    /// A program ends with all that it has created. The server hears of it if that is true.
    End(usize, bool),
    /// The server hears of all that have ended.
    Tell,
}

/// How many bytes.
fn amount() -> impl Strategy<Value = u64> {
    prop_oneof![
        5 => 1..20_u64,
        2 => 4_090..4_102_u64,
        4 => 1..60_000_u64,
        6 => 65_530..=SIZE,
    ]
}

/// The same, or a wrong number.
fn count() -> impl Strategy<Value = u64> {
    prop_oneof![40 => amount(), 1 => select(vec![0, SIZE + 1, u64::MAX])]
}

fn request() -> impl Strategy<Value = Request> {
    let stream = || 0..100_u64;
    let program = || 0..100_u64;
    let protocol = || select(vec![5_u64, 14]);
    prop_oneof![
        1 => protocol().prop_map(Request::Describe),
        2 => protocol().prop_map(Request::Buffer),
        6 => Just(Request::Make),
        40 => (stream(), count()).prop_map(|(stream, most)| Request::Read { stream, most }),
        40 => (stream(), count()).prop_map(|(stream, count)| Request::Write { stream, count }),
        7 => stream().prop_map(|stream| Request::Close { stream }),
        8 => (stream(), program())
            .prop_map(|(stream, program)| Request::Admit { stream, program }),
        5 => program().prop_map(|program| Request::TakeBack { program }),
        2 => stream().prop_map(|stream| Request::Kind { stream }),
        25 => (stream(), count()).prop_map(|(stream, most)| Request::ReadNow { stream, most }),
        20 => (stream(), count()).prop_map(|(stream, count)| Request::WriteNow { stream, count }),
        20 => (stream(), 1..4_u64)
            .prop_map(|(stream, direction)| Request::Ready { stream, direction }),
        1 => (stream(), select(vec![0, 4, u64::MAX]))
            .prop_map(|(stream, direction)| Request::Ready { stream, direction }),
        3 => prop::bool::weighted(0.8).prop_map(Request::Listen),
    ]
}

/// The same, or one that is no request.
fn any_request() -> impl Strategy<Value = Request> {
    let unknown = select(vec![0, 0xe_0011, 0x5_0002, 0x5_001a, 0x6_0010]);
    prop_oneof![
        80 => request(),
        1 => unknown.prop_map(Request::Unknown),
        1 => request().prop_map(|request| Request::Spoiled(Box::new(request))),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let who = || 0..1_000_usize;
    prop_oneof![
        100 => (who(), any_request()).prop_map(|(who, request)| Step::Ask(who, request)),
        2 => (who(), any_request()).prop_map(|(who, request)| Step::AskAnyway(who, request)),
        15 => (who(), 0..5_usize).prop_map(|(who, streams)| Step::Begin(who, streams)),
        6 => (who(), 1..3_usize, 1..3_usize)
            .prop_map(|(who, readers, writers)| Step::Join(who, readers, writers)),
        4 => (who(), any::<bool>()).prop_map(|(who, writes)| Step::Sleep(who, writes)),
        3 => who().prop_map(Step::Fill),
        4 => (who(), amount()).prop_map(|(who, count)| Step::FillNow(who, count)),
        6 => (who(), amount()).prop_map(|(who, most)| Step::Drain(who, most)),
        6 => who().prop_map(Step::AskAll),
        5 => who().prop_map(Step::Leave),
        1 => who().prop_map(Step::MakeMany),
        10 => (who(), any::<bool>()).prop_map(|(who, is_told)| Step::End(who, is_told)),
        3 => Just(Step::Tell),
    ]
}

/// What a whole sequence needs.
#[derive(Clone, Debug)]
struct Plan {
    /// How many Pages there are for pipes and buffers.
    limit: u64,
    /// The most programs at the same time.
    most: usize,
    steps: Vec<Step>,
}

fn plan() -> impl Strategy<Value = Plan> {
    let few = (Just(6), vec(step(), 1..220));
    let many = (Just(34), vec(step(), 50..150)).prop_map(|(most, mut steps)| {
        steps.insert(0, Step::Crowd(0));
        (most, steps)
    });
    let limit = prop_oneof![3 => Just(5_000_u64), 1 => 0..20 * PAGES];
    let both = prop_oneof![4 => few.boxed(), 1 => many.boxed()];
    (limit, both).prop_map(|(limit, (most, steps))| Plan { limit, most, steps })
}

/// How often something has happened.
type Counts = BTreeMap<String, usize>;

/// The server and the model, side by side.
struct Runner<'w, 'r> {
    world: &'w World<'r>,
    model: Model,
    /// The programs that run, and their creators.
    members: Vec<(Program<'w, 'r>, u64)>,
    /// The requests without an answer, by the numbers of the programs.
    pending: BTreeMap<u64, (Request, common::Request<'w, 'r>)>,
    /// The Notifications of the programs, the newest one last, and how many signals each one has
    /// had.
    notifications: BTreeMap<u64, Vec<(SlotName, u64)>>,
    /// The number of the next program.
    next: u64,
    /// How many events the last step had. Only the end of several programs is more than one.
    events: usize,
    /// For different bytes in each `write`.
    written: u64,
    counts: Counts,
}

impl<'w, 'r> Runner<'w, 'r> {
    fn new(world: &'w World<'r>, limit: u64) -> Self {
        let mut runner = Self {
            world,
            model: Model::new(limit),
            members: Vec::new(),
            pending: BTreeMap::new(),
            notifications: BTreeMap::new(),
            next: FIRST,
            events: 1,
            written: 0,
            counts: Counts::new(),
        };
        runner.begin(1);
        // Without it, the first steps would do nothing.
        runner.ask(0, &Request::Make);
        runner
    }

    /// Starts a program. Returns its number.
    fn begin(&mut self, creator: u64) -> u64 {
        let number = self.next;
        self.next += 1;
        let program = self.world.program_of(creator, number);
        self.members.push((program, creator));
        self.model.begin(number, creator);
        number
    }

    /// Returns one of the program's own streams, one of all, or one that does not exist.
    fn choose_stream(&self, who: u64, choice: u64, is_right: impl Fn(u64) -> bool) -> u64 {
        let pick = |streams: Vec<u64>| {
            let index = choice as usize % streams.len().max(1);
            streams.get(index).copied()
        };
        let stream = match choice {
            0..85 => {
                let mut streams = self.model.streams_of(who);
                streams.retain(|stream| is_right(*stream));
                pick(streams).or_else(|| pick(self.model.streams_of(who)))
            }
            85..95 => pick(self.model.streams()),
            95..97 => None,
            _ => Some(u64::MAX),
        };
        stream.unwrap_or(0)
    }

    /// Returns a program that `who` has created, any that runs, the one that comes next, one of
    /// those that have ended last, or a number that no program can have.
    fn choose_program(&self, who: u64, choice: u64) -> u64 {
        let index = choice as usize;
        let created = self.members.iter().filter(|(_, creator)| *creator == who);
        let created: Vec<_> = created.map(|(program, _)| program.number).collect();
        match choice {
            0..60 if !created.is_empty() => created[index % created.len()],
            0..75 => self.members[index % self.members.len()].0.number,
            75..85 => {
                let ended = (FIRST..self.next).rev();
                let mut ended = ended.filter(|program| self.model.is_over(*program));
                ended.nth(index % 4).unwrap_or(self.next)
            }
            85..95 => self.next,
            95 => 0,
            96 => 1 << 48,
            _ => who,
        }
    }

    /// Puts numbers that exist into a request, most of the time.
    fn choose(&self, who: u64, request: &mut Request) {
        // The numbers of the streams for reading are odd.
        match request {
            Request::Read { stream, .. } | Request::ReadNow { stream, .. } => {
                *stream = self.choose_stream(who, *stream, |stream| stream % 2 == 1);
            }
            Request::Write { stream, .. } | Request::WriteNow { stream, .. } => {
                *stream = self.choose_stream(who, *stream, |stream| stream % 2 == 0);
            }
            Request::Close { stream }
            | Request::Kind { stream }
            | Request::Ready { stream, .. } => {
                *stream = self.choose_stream(who, *stream, |_| true);
            }
            Request::Admit { stream, program } => {
                *stream = self.choose_stream(who, *stream, |_| true);
                *program = self.choose_program(who, *program);
            }
            Request::TakeBack { program } => *program = self.choose_program(who, *program),
            Request::Spoiled(request) => self.choose(who, request),
            _ => {}
        }
    }

    /// Returns the label and the words of a request.
    fn encode(request: &Request) -> (u64, [u64; 4]) {
        match *request {
            Request::Describe(protocol) => (protocol << 16, [0; 4]),
            Request::Buffer(protocol) => (protocol << 16 | 1, [0; 4]),
            Request::Make => (MAKE, [0; 4]),
            Request::Read { stream, most } => (READ, [stream, most, 0, 0]),
            Request::Write { stream, count } => (WRITE, [stream, count, 0, 0]),
            Request::Close { stream } => (CLOSE, [stream, 0, 0, 0]),
            Request::Admit { stream, program } => (ADMIT, [stream, program, 0, 0]),
            Request::TakeBack { program } => (TAKE_BACK, [program, 0, 0, 0]),
            Request::Kind { stream } => (KIND, [stream, 0, 0, 0]),
            Request::ReadNow { stream, most } => (READ_NOW, [stream, most, 0, 0]),
            Request::WriteNow { stream, count } => (WRITE_NOW, [stream, count, 0, 0]),
            Request::Ready { stream, direction } => (READY, [stream, direction, 0, 0]),
            Request::Listen(_) => (LISTEN, [0; 4]),
            Request::Unknown(label) => (label, [0; 4]),
            Request::Spoiled(ref request) => {
                let (label, mut words) = Self::encode(request);
                words[3] = 1;
                (label, words)
            }
        }
    }

    /// Lets the program at this position send a request, and compares all answers.
    fn ask(&mut self, index: usize, request: &Request) {
        let who = self.members[index].0.number;
        // Few programs forget their buffer.
        let needs_buffer = match request {
            Request::Read { most, .. } | Request::ReadNow { most, .. } => most % 16 != 0,
            Request::Write { count, .. } | Request::WriteNow { count, .. } => count % 16 != 0,
            _ => false,
        };
        // Few of those that ask without waiting do not listen.
        let is_question = match request {
            Request::ReadNow { most: number, .. } | Request::WriteNow { count: number, .. } => {
                number % 16 != 1
            }
            Request::Ready { stream, .. } => stream % 16 != 3,
            _ => false,
        };
        if matches!(request, Request::Listen(true)) && self.model.asks(who) {
            self.count("listens again with an open question");
        }
        if matches!(*request, Request::Close { stream } if self.model.has_asked(who, stream)) {
            self.count("closes a stream with an open question");
        }
        if let Request::Admit { program, .. } = request
            && self.model.is_over(*program)
        {
            self.count("admits a program that has ended");
        }
        if is_question && !self.model.listens(who) {
            self.ask(index, &Request::Listen(true));
        }
        if needs_buffer && !self.model.has_buffer(who) {
            self.ask(index, &Request::Buffer(5));
        }
        let program = &self.members[index].0;
        let mut bytes = Vec::new();
        if let Request::Write { count, .. } | Request::WriteNow { count, .. } = request
            && self.model.has_buffer(who)
        {
            self.written += 1;
            bytes = pattern(self.written, (*count).min(SIZE));
            program.buffer().write(0, &bytes).unwrap();
        }
        let (label, words) = Self::encode(request);
        let first = matches!(request, Request::Buffer(_)) && !self.model.has_buffer(who);
        let capability = matches!(request, Request::Listen(true)).then(|| {
            let notification = self.world.server.notification();
            let all = self.notifications.entry(who).or_default();
            all.push((notification, 0));
            notification
        });
        let sent = program.begin_with(label, &words, capability);
        let old = self.pending.remove(&who);
        if let Some((old_request, old)) = old {
            let gone = Some(Err(Error::Gone));
            assert_eq!(answer(&old), gone, "{who} gave up {old_request:?}");
            self.count("Gone");
        }
        let answers = self.model.ask(who, request, &bytes);
        self.pending.insert(who, (request.clone(), sent));
        let questions: Vec<_> = answers
            .iter()
            .filter_map(|(program, _)| match self.pending.get(program) {
                Some((Request::Read { stream, .. }, _)) if *program != who => Some(*stream),
                _ => None,
            })
            .filter(|stream| self.model.has_question(*stream))
            .collect();
        for _ in questions {
            self.count("bytes for one that waits, next to a question");
        }
        self.compare(Some(who), answers);
        if first && self.model.has_buffer(who) {
            // This maps it.
            self.members[index].0.buffer();
        }
    }

    fn count(&mut self, what: impl Into<String>) {
        *self.counts.entry(what.into()).or_default() += 1;
    }

    /// Makes sure that these programs have their answers now, and that all others wait.
    fn compare(&mut self, asked: Option<u64>, answers: Vec<(u64, Outcome)>) {
        for (who, expected) in answers {
            let (request, sent) = self.pending.remove(&who).expect("it has asked something");
            let words = answer(&sent).unwrap_or_else(|| panic!("{who} waits after {request:?}"));
            let name = match (&expected, words) {
                (Outcome::Error(expected), Err(error)) => {
                    assert_eq!(error, *expected, "{who} with {request:?}");
                    format!("{error:?}")
                }
                (Outcome::Buffer, Ok([_, pages, rest @ ..])) => {
                    assert_eq!((pages, rest), (PAGES, [0; 2]));
                    "Ok".to_owned()
                }
                (Outcome::Words(expected), Ok(words)) => {
                    assert_eq!(words, *expected, "{who} with {request:?}");
                    let is_part = matches!(request, Request::Write { count, .. } | Request::WriteNow { count, .. } if count > words[0]);
                    if is_part { "a part" } else { "Ok" }.to_owned()
                }
                (Outcome::Bytes(expected), Ok([count, rest @ ..])) => {
                    assert_eq!((count, rest), (expected.len() as u64, [0; 3]));
                    let program = self.members.iter().find(|(one, _)| one.number == who);
                    let bytes = program.unwrap().0.first(count);
                    assert!(
                        bytes == *expected,
                        "{who} gets other bytes with {request:?}"
                    );
                    if bytes.is_empty() { "the end" } else { "Ok" }.to_owned()
                }
                (expected, words) => {
                    panic!("{who} gets {words:?} and not {expected:?} for {request:?}")
                }
            };
            let request = format!("{request:?}");
            let request = request.split([' ', '(']).next().unwrap_or_default();
            let later = if asked == Some(who) { "" } else { " later" };
            self.count(format!("{request}: {name}{later}"));
        }
        for (who, (request, sent)) in &self.pending {
            assert!(self.model.waits(*who), "the model has no answer for {who}");
            let words = answer(sent);
            assert_eq!(words, None, "{who} must wait after {request:?}");
        }
        assert_eq!(self.world.used(), self.model.used());
        self.compare_signals();
    }

    /// Makes sure that each program has got the signals that it should have since the last call,
    /// and no others.
    fn compare_signals(&mut self) {
        let signals = self.model.take_signals();
        for (_, reason) in &signals {
            self.count(format!("signal: {reason:?}"));
        }
        for (program, _) in &self.members {
            let who = program.number;
            let own = signals.iter().filter(|(other, _)| *other == who);
            let starts = own.clone().filter(|(_, why)| *why == Reason::Start).count();
            let most = own.count();
            // "If one event answers several of them, that is one signal."
            let least = starts + usize::from(most > starts);
            let most = starts + (most - starts).min(self.events);
            let Some(notifications) = self.notifications.get_mut(&who) else {
                assert_eq!(most, 0);
                continue;
            };
            let mut new = 0;
            let last = notifications.len() - 1;
            for (place, (notification, before)) in notifications.iter_mut().enumerate() {
                let now = self.world.server.signals(*notification);
                // Only the step that replaces it can still signal the old one.
                if place < last && starts == 0 {
                    assert_eq!(now, *before, "{who} hears at an old Notification");
                }
                new += now - *before;
                *before = now;
            }
            assert!(
                (least as u64..=most as u64).contains(&new),
                "{who} has got {new} signals, and should have got {least} to {most}"
            );
        }
    }

    /// Ends the program at this position, and all that it has created.
    fn end(&mut self, index: usize) {
        let mut ending = vec![self.members[index].0.number];
        while let Some(who) = ending.pop() {
            self.world.end_silently(who);
            self.model.end(who);
            if self.pending.remove(&who).is_some() {
                self.count("ends while it waits");
            }
            if self.model.asks(who) {
                self.count("ends with an open question");
            }
            if self.model.is_admitted(who) {
                self.count("ends with an admission that waits");
            }
            let created = self.members.iter().filter(|(_, creator)| *creator == who);
            ending.extend(created.map(|(program, _)| program.number));
            self.members.retain(|(program, _)| program.number != who);
        }
    }

    fn tell(&mut self) {
        for stream in self.model.last_admissions() {
            self.count("an end is gone with an admission");
            // The numbers of both ends follow each other.
            if self.model.is_awaited(((stream - 1) ^ 1) + 1) {
                self.count("somebody hears that an end is gone with an admission");
            }
        }
        self.events = self.model.unheard();
        self.world.tell();
        let answers = self.model.hear();
        self.compare(None, answers);
        self.events = 1;
    }

    /// Lets every user of a stream send this request, if it does not wait.
    fn for_users(&mut self, stream: u64, request: &Request) {
        for index in 0..self.members.len() {
            let who = self.members[index].0.number;
            if !self.model.waits(who) && self.model.streams_of(who).contains(&stream) {
                self.ask(index, request);
            }
        }
    }

    /// Carries out [`Step::Join`], as far as there can be more programs.
    fn join(&mut self, who: usize, readers: usize, writers: usize, most: usize) {
        let index = who % self.members.len();
        let creator = self.members[index].0.number;
        if self.model.waits(creator) {
            return;
        }
        let old = self.model.streams_of(creator);
        self.ask(index, &Request::Make);
        let mut new = self.model.streams_of(creator);
        new.retain(|stream| !old.contains(stream));
        let [reading, writing] = new[..] else {
            // There was no room for a pipe.
            return;
        };
        let streams = [vec![reading; readers], vec![writing; writers]].concat();
        for stream in streams {
            if self.members.len() < most {
                let program = self.begin(creator);
                self.ask(index, &Request::Admit { stream, program });
            }
        }
        // In a crowd, the end would come too early without a writer.
        if writers > 0 {
            self.ask(index, &Request::Close { stream: writing });
        }
        self.ask(index, &Request::Close { stream: reading });
    }

    /// Carries out [`Step::Sleep`], if there can be two more programs.
    fn sleep(&mut self, who: usize, writes: bool, most: usize) {
        let index = who % self.members.len();
        let creator = self.members[index].0.number;
        if self.model.waits(creator) || self.members.len() + 2 > most {
            return;
        }
        let old = self.model.streams_of(creator);
        self.ask(index, &Request::Make);
        let mut new = self.model.streams_of(creator);
        new.retain(|stream| !old.contains(stream));
        let [reading, writing] = new[..] else {
            // There was no room for a pipe.
            return;
        };
        if writes {
            let (stream, count) = (writing, SIZE);
            self.ask(index, &Request::Write { stream, count });
        }
        let (own, other) = if writes {
            (writing, reading)
        } else {
            (reading, writing)
        };
        for stream in [own, other] {
            let program = self.begin(creator);
            self.ask(index, &Request::Admit { stream, program });
        }
        for stream in [reading, writing] {
            self.ask(index, &Request::Close { stream });
        }
        // The first of the two waits, or asks.
        let (stream, count, most) = (own, 9, 9);
        let request = match (who % 3, writes) {
            (0, _) => Request::Ready {
                stream,
                direction: 3,
            },
            (_, true) => Request::Write { stream, count },
            (_, false) => Request::Read { stream, most },
        };
        self.ask(self.members.len() - 2, &request);
        if who.is_multiple_of(2) {
            self.end(self.members.len() - 1);
        }
    }

    fn step(&mut self, step: Step, most: usize) {
        match step {
            Step::Ask(who, mut request) => {
                let ready = (0..self.members.len())
                    .filter(|index| !self.model.waits(self.members[*index].0.number));
                let mut ready: Vec<_> = ready.collect();
                // Most of the time, somebody who can do it.
                let able = |index: &usize| {
                    let streams = self.model.streams_of(self.members[*index].0.number);
                    let odd = match request {
                        Request::Read { .. } | Request::ReadNow { .. } => 1,
                        Request::Write { .. } | Request::WriteNow { .. } => 0,
                        _ => return true,
                    };
                    streams.iter().any(|stream| stream % 2 == odd)
                };
                if who % 16 != 0 && ready.iter().any(able) {
                    ready.retain(able);
                }
                if !ready.is_empty() {
                    let index = ready[who % ready.len()];
                    self.choose(self.members[index].0.number, &mut request);
                    self.ask(index, &request);
                }
            }
            Step::AskAnyway(who, mut request) => {
                let index = who % self.members.len();
                self.choose(self.members[index].0.number, &mut request);
                self.ask(index, &request);
            }
            Step::Begin(who, count) => {
                let index = who % self.members.len();
                let creator = self.members[index].0.number;
                if self.members.len() >= most || self.model.waits(creator) {
                    return;
                }
                let new = self.begin(creator);
                let streams = self.model.streams_of(creator);
                for place in 0..count.min(streams.len()) {
                    let stream = streams[(who + place) % streams.len()];
                    let request = Request::Admit {
                        stream,
                        program: new,
                    };
                    self.ask(index, &request);
                }
            }
            Step::Join(who, readers, writers) => self.join(who, readers, writers, most),
            Step::Sleep(who, writes) => self.sleep(who, writes, most),
            Step::Crowd(who) => {
                self.join(who, most - 1, 0, most);
                for index in 0..self.members.len() {
                    // The first request finds the admission.
                    self.ask(index, &Request::Describe(14));
                    let streams = self.model.streams_of(self.members[index].0.number);
                    let stream = streams.first().copied().unwrap_or(0);
                    self.ask(index, &Request::Read { stream, most: 1 });
                }
            }
            Step::Fill(who) => {
                let mut streams = self.model.streams();
                streams.retain(|stream| stream % 2 == 0);
                if let Some(stream) = streams.get(who % streams.len().max(1)).copied() {
                    let count = SIZE;
                    self.for_users(stream, &Request::Write { stream, count });
                    self.for_users(stream, &Request::Write { stream, count });
                }
            }
            Step::FillNow(who, count) => {
                let mut streams = self.model.streams();
                streams.retain(|stream| stream % 2 == 0);
                let Some(stream) = streams.get(who % streams.len().max(1)).copied() else {
                    return;
                };
                let users: Vec<_> = (0..self.members.len())
                    .filter(|index| {
                        let user = self.members[*index].0.number;
                        !self.model.waits(user) && self.model.streams_of(user).contains(&stream)
                    })
                    .collect();
                if let Some(index) = users.get(who % users.len().max(1)).copied() {
                    // One that is not a multiple of 4,096, so that there can be a small rest.
                    self.ask(
                        index,
                        &Request::WriteNow {
                            stream,
                            count: 61_000,
                        },
                    );
                    self.ask(
                        index,
                        &Request::WriteNow {
                            stream,
                            count: 5_000,
                        },
                    );
                    self.ask(index, &Request::WriteNow { stream, count });
                    self.ask(index, &Request::WriteNow { stream, count });
                }
            }
            Step::Drain(who, most) => {
                let mut streams = self.model.streams();
                streams.retain(|stream| stream % 2 == 1);
                if let Some(stream) = streams.get(who % streams.len().max(1)).copied() {
                    self.for_users(stream, &Request::ReadNow { stream, most });
                }
            }
            Step::AskAll(who) => {
                let streams = self.model.streams();
                if let Some(stream) = streams.get(who % streams.len().max(1)).copied() {
                    let direction = 3;
                    self.for_users(stream, &Request::Ready { stream, direction });
                }
            }
            Step::Leave(who) => {
                let waiting: Vec<_> = self.pending.keys().copied().collect();
                if !waiting.is_empty() {
                    let (request, _) = &self.pending[&waiting[who % waiting.len()]];
                    let stream = match *request {
                        Request::Read { stream, .. } => stream + 1,
                        Request::Write { stream, .. } => stream - 1,
                        ref other => panic!("{other:?} does not wait"),
                    };
                    self.for_users(stream, &Request::Close { stream });
                }
            }
            Step::MakeMany(who) => {
                let index = who % self.members.len();
                let number = self.members[index].0.number;
                let old = self.model.streams_of(number);
                for _ in 0..33 {
                    self.ask(index, &Request::Make);
                }
                for stream in self.model.streams_of(number) {
                    if !old.contains(&stream) {
                        self.ask(index, &Request::Close { stream });
                    }
                }
            }
            Step::End(who, is_told) => {
                let index = who % self.members.len();
                if index > 0 {
                    self.end(index);
                }
                if is_told {
                    self.tell();
                }
            }
            Step::Tell => self.tell(),
        }
    }
}

/// Carries out a whole sequence. Returns how often each answer has come.
fn run(plan: Plan) -> Counts {
    let root = StandIn::root();
    let world = World::with_limit(&root, OWN_PAGES + plan.limit);
    let mut runner = Runner::new(&world, plan.limit);
    for step in plan.steps {
        runner.step(step, plan.most);
    }
    runner.end(0);
    runner.tell();
    assert!(runner.members.is_empty() && runner.pending.is_empty());
    for (notification, _) in runner.notifications.values().flatten() {
        assert_eq!(
            world.server.held(*notification),
            0,
            "nobody uses it any more"
        );
    }
    assert_eq!(world.used(), 0);
    runner.counts
}

/// How many sequences there are.
const CASES: u32 = 900;

proptest! {
    #![proptest_config(ProptestConfig {
        cases: CASES,
        failure_persistence: None,
        max_shrink_iters: 5_000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_server_does_what_the_model_says(plan in plan()) {
        run(plan);
    }
}

/// What must happen in all sequences together, and how often at least. When this was written,
/// each came about twice as often. "Later" means that the program had to wait.
const FREQUENT: [(&str, usize); 34] = [
    ("Read: Ok later", 100),
    ("Read: the end", 300),
    ("Read: the end later", 24),
    ("Read: LimitReached", 500),
    ("Write: a part", 300),
    ("Write: Ok later", 20),
    ("Write: a part later", 30),
    ("Write: Other(ErrorNumber(100))", 200),
    ("Write: Other(ErrorNumber(100)) later", 5),
    ("Write: LimitReached", 75),
    ("Make: LimitReached", 250),
    ("Make: Other(ErrorNumber(101))", 500),
    ("TakeBack: Ok", 400),
    ("Gone", 300),
    ("ends while it waits", 1_800),
    ("ReadNow: NotYet", 1_000),
    ("ReadNow: Ok", 900),
    ("ReadNow: the end", 400),
    ("WriteNow: NotYet", 900),
    ("WriteNow: Ok", 700),
    ("WriteNow: a part", 350),
    ("WriteNow: Other(ErrorNumber(100))", 400),
    ("signal: Bytes", 350),
    ("signal: End", 25),
    ("signal: Room", 250),
    ("signal: NoReader", 15),
    ("bytes for one that waits, next to a question", 45),
    ("closes a stream with an open question", 60),
    ("ends with an open question", 700),
    ("listens again with an open question", 40),
    ("ends with an admission that waits", 650),
    ("admits a program that has ended", 45),
    ("an end is gone with an admission", 130),
    ("somebody hears that an end is gone with an admission", 80),
];

/// The sequences are the same each time, so this cannot fail by chance.
#[test]
fn every_case_is_frequent() {
    let mut runner = TestRunner::deterministic();
    let mut counts = Counts::new();
    for _ in 0..CASES {
        let plan = plan().new_tree(&mut runner).unwrap().current();
        for (what, count) in run(plan) {
            *counts.entry(what).or_default() += count;
        }
    }
    for (what, least) in FREQUENT {
        let count = counts.get(what).copied().unwrap_or(0);
        assert!(count >= least, "`{what}` came {count} times: {counts:#?}");
    }
}
