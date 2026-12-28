//! Random sequences with copies, `become`, signals and groups, next to a small
//! [model](super::copy_model) of `docs/spec/copies.md`.
//!
//! After each message and each step, `init` looks at all programs, and everything is compared:
//! what counts for each program and each pot, who waits, what the kernel has, and which Pages with
//! which contents each program can use. **So a copy or a replaced program that has anything that
//! the page does not give it is noticed at once.** At the end, all RAM and all places are free.

use std::collections::{BTreeMap, BTreeSet};
use std::vec;
use std::vec::Vec;

use proptest::prelude::*;
use protocol::memory::{CHOICE_START, STACK_START};

use super::copy_model::{Life, Model, Page, Share};
use super::*;

/// One step: what happens, and random numbers that choose the details.
#[derive(Clone, Debug)]
struct Step {
    what: What,
    who: u8,
    dice: [u8; 4],
}

#[derive(Clone, Copy, Debug)]
enum What {
    /// `create`, some permissions, and mostly `begin`.
    Spawn,
    Create,
    Allow,
    AllowCopies,
    AllowInspect,
    MarkUntrusted,
    SetName,
    GiveShare,
    Begin,
    CreateHere,
    Fill,
    /// One `copy`, which begins a copy or goes on with one.
    Copy,
    /// `copy` until it is complete, and mostly `begin`.
    Fork,
    Become,
    /// `create_here`, `fill` and `become`.
    Exec,
    Handle,
    SendSignal,
    NextSignal,
    SetGroup,
    GroupOf,
    Wait,
    WaitNow,
    Stop,
    Exit,
    Crash,
    Map,
    Unmap,
    Share,
    MapShared,
    Write,
    /// An access outside of all ranges.
    BadAccess,
    Offer,
    Connect,
    Make,
    Listen,
    Watch,
    NextGone,
    Look,
    /// A request in the name of a program without a Thread.
    Borrow,
    Step,
    Settle,
}

fn steps(length: std::ops::Range<usize>) -> impl Strategy<Value = Vec<Step>> {
    let what = prop_oneof![
        8 => Just(What::Spawn),
        2 => Just(What::Create),
        2 => Just(What::Allow),
        2 => Just(What::AllowCopies),
        1 => Just(What::AllowInspect),
        2 => Just(What::MarkUntrusted),
        1 => Just(What::SetName),
        1 => Just(What::GiveShare),
        6 => Just(What::Begin),
        5 => Just(What::CreateHere),
        5 => Just(What::Fill),
        8 => Just(What::Copy),
        10 => Just(What::Fork),
        6 => Just(What::Become),
        8 => Just(What::Exec),
        6 => Just(What::Handle),
        12 => Just(What::SendSignal),
        5 => Just(What::NextSignal),
        5 => Just(What::SetGroup),
        2 => Just(What::GroupOf),
        3 => Just(What::Wait),
        6 => Just(What::WaitNow),
        3 => Just(What::Stop),
        4 => Just(What::Exit),
        2 => Just(What::Crash),
        8 => Just(What::Map),
        3 => Just(What::Unmap),
        5 => Just(What::Share),
        5 => Just(What::MapShared),
        10 => Just(What::Write),
        1 => Just(What::BadAccess),
        1 => Just(What::Offer),
        4 => Just(What::Connect),
        2 => Just(What::Make),
        4 => Just(What::Listen),
        3 => Just(What::Watch),
        3 => Just(What::NextGone),
        2 => Just(What::Look),
        2 => Just(What::Borrow),
        50 => Just(What::Step),
        6 => Just(What::Settle),
    ];
    let step = (what, any::<u8>(), any::<[u8; 4]>());
    let step = step.prop_map(|(what, who, dice)| Step { what, who, dice });
    proptest::collection::vec(step, length)
}

/// What the page allows as an answer. The errors are added in the order in which they count.
#[derive(Debug)]
struct Verdict {
    errors: Vec<Error>,
    can_succeed: bool,
}

impl Verdict {
    fn new() -> Self {
        Self {
            errors: Vec::new(),
            can_succeed: true,
        }
    }

    /// If this is so, and no earlier error counts, the answer is this error.
    fn fails_if(mut self, condition: bool, error: Error) -> Self {
        if condition && self.can_succeed {
            self.errors.push(error);
            self.can_succeed = false;
        }
        self
    }

    /// If this is so, the answer can be this error, or something later.
    fn may_fail_if(mut self, condition: bool, error: Error) -> Self {
        if condition && self.can_succeed {
            self.errors.push(error);
        }
        self
    }
}

const NAMES: [&str; 2] = ["a", "b"];

/// Sets of signals. A few numbers are in most of them, so that signals often meet a set.
const SETS: [&[u64]; 8] = [
    &[],
    &[17],
    &[2],
    &[2, 17],
    &[2, 3, 9, 64],
    &[2, 3, 64],
    &[2, 3, 17, 64],
    &[3],
];

/// The signals that are sent. 0 is none.
const SIGNALS: [u64; 8] = [0, 2, 2, 3, 3, 64, 17, 9];

const STACK: u64 = STACK_START / PAGE_SIZE;

fn one_of<T: Copy>(from: &[T], dice: u8) -> Option<T> {
    from.get(usize::from(dice).checked_rem(from.len())?)
        .copied()
}

/// The number of a Page in the first 24 that the memory server gives out.
fn near(dice: u8) -> u64 {
    CHOICE_START / PAGE_SIZE + u64::from(dice % 24)
}

/// Both servers and their model, side by side.
struct Run<'a> {
    world: World<'a>,
    model: Model,
    /// The answers to other programs than the one that has asked, and whose Notifications were
    /// signalled, since the last [`follow`](Self::follow).
    answers: BTreeMap<u64, Message>,
    heard: BTreeSet<u64>,
    /// All Pages that a program has written to, or that begin or end a range.
    touched: BTreeSet<u64>,
    /// The last value that a program has written. Each one is written once.
    value: u64,
    /// How many requests there were.
    asked: u64,
    /// How much RAM was free at the start.
    free: u64,
}

impl<'a> Run<'a> {
    fn new(subject: Box<dyn Subject + 'a>, computer: Computer) -> Self {
        let mut world = World::around(subject, computer);
        world.is_patient = false;
        world.boot();
        let free = world.seen().free;
        Self {
            world,
            model: Model::new(computer.given),
            answers: BTreeMap::new(),
            heard: BTreeSet::new(),
            touched: BTreeSet::new(),
            value: 0,
            asked: 0,
            free,
        }
    }

    // What is asked.

    /// Notes what has happened to others.
    fn note_events(&mut self, asker: Option<u64>) {
        for event in &self.world.events {
            match event {
                Event::Answer(program, answer, _) if Some(*program) != asker => {
                    self.answers.insert(*program, *answer);
                }
                Event::Signal { program, .. } => {
                    self.heard.insert(*program);
                }
                _ => {}
            }
        }
    }

    /// Sends a request. Returns the words of its answer, or `None` for an error, and compares
    /// both with the page.
    fn send(
        &mut self,
        who: u64,
        label: u64,
        words: [u64; 4],
        verdict: Verdict,
    ) -> Option<[u64; 4]> {
        let message = Message {
            label,
            words,
            capability: None,
        };
        // To compare all notes takes much longer than all the rest.
        self.asked += 1;
        let can_fail = !verdict.errors.is_empty();
        let has_notes = can_fail && self.asked.is_multiple_of(4);
        let look = |world: &World| {
            let notes = has_notes.then(|| world.subject.notes());
            (notes, can_fail.then(|| world.seen()))
        };
        let before = look(&self.world);
        self.world
            .handle(Badge::Request(number(who)), message, None);
        let context = || std::format!("{who} asks {label:#x} {words:x?}, {verdict:?}");
        let Some((answer, _)) = self.world.last.get(&who).copied() else {
            panic!("no answer: {}", context());
        };
        self.note_events(Some(who));
        if let Some(error) = Error::decode(&answer) {
            assert!(verdict.errors.contains(&error), "{error:?}: {}", context());
            let after = look(&self.world);
            assert!(
                before == after,
                "{error:?} changes something: {}",
                context()
            );
            assert_eq!(self.world.events.len(), 1, "{}", context());
            return None;
        }
        assert!(verdict.can_succeed, "{:x?}: {}", answer.words, context());
        Some(answer.words)
    }

    /// The same, for a typed request to the process server.
    fn ask(&mut self, who: u64, request: Request, verdict: Verdict) -> Option<[u64; 4]> {
        let message = request.encode();
        self.send(who, message.label, message.words, verdict)
    }

    /// Sends a request that ends the Thread of the caller. Only a borrower gets the answer.
    fn vanish(&mut self, who: u64, request: Request) {
        assert_eq!(self.world.ask(who, request), Some(Err(Error::Gone)));
        self.note_events(Some(who));
    }

    /// Whether RAM can be too scarce for so many Pages. Nobody can predict this exactly.
    fn is_scarce(&self, pages: u64) -> bool {
        4 * self.world.seen().free_pieces < 4 * 21 + 40 + pages
    }

    // What the model expects.

    /// Goes through all programs, as `init`.
    fn list(&mut self) -> BTreeMap<u64, [u64; 3]> {
        let mut list = BTreeMap::new();
        let mut last = 0;
        loop {
            let [found, state, pages, creator] =
                self.world.send(1, 0x2_0026, [last, 0, 0, 0]).words;
            if found == 0 {
                return list;
            }
            assert!(found > last);
            list.insert(found, [state, pages, creator]);
            last = found;
        }
    }

    /// Follows what the ends and replacements have done, and compares everything.
    fn follow(&mut self) {
        let answers = std::mem::take(&mut self.answers);
        let heard = std::mem::take(&mut self.heard);
        // The questions below change nothing, so the check after the last message is enough.
        self.world.is_checked = false;
        let list = self.list();
        let seen = self.world.seen();

        // If the caller of `become` ends in the middle, the number of the new program can come
        // back. A test in `becoming.rs` notices that, and this one goes on.
        for number in list.keys() {
            if let Some(program) = self.model.hidden.remove(number) {
                let creator = self.model.at(program.creator);
                assert_eq!(creator.life, Life::Ending, "{number} is back");
                creator.next = None;
                self.model.programs.insert(*number, program);
            }
        }
        // The results that came with this message or step.
        let mut results = BTreeMap::new();
        for (program, answer) in &answers {
            assert!(self.model.programs[program].waits.is_some(), "{program}");
            if Error::decode(answer) != Some(Error::Gone) {
                results.insert(answer.words[0], *program);
            }
        }
        // A creator has a lower number than its programs, so it comes first.
        let numbers: Vec<u64> = self.model.programs.keys().copied().collect();
        for number in numbers {
            self.follow_one(number, list.get(&number), &seen, &results);
        }
        // A connection ends together with the Endpoint of the server.
        for program in self.model.programs.values_mut() {
            program
                .servers
                .retain(|server| seen.endpoints.contains(server));
        }
        for (program, answer) in answers {
            self.take_answer(program, &answer);
        }
        let known: Vec<u64> = self.model.programs.keys().copied().collect();
        assert_eq!(list.keys().copied().collect::<Vec<_>>(), known);
        self.compare_signals(&heard);
        // A program that is replaced loses its connections and watches together with its Endpoint.
        for (number, program) in &mut self.model.programs {
            if program.life == Life::Replacing && !seen.endpoints.contains(number) {
                program.servers.clear();
                program.watched.clear();
            }
        }
        for (number, [_, pages, creator]) in list {
            assert_eq!(self.model.programs[&number].creator, creator);
            assert!(creator == 0 || self.model.programs.contains_key(&creator));
            self.compare_pages(number, pages);
        }
        self.compare_kernel(&seen);
        self.compare_memory();
        self.compare_usage();
        self.compare_places();
        self.world.is_checked = true;
    }

    /// Follows one program from its last state to the one in the list.
    fn follow_one(
        &mut self,
        number: u64,
        listed: Option<&[u64; 3]>,
        seen: &Seen,
        results: &BTreeMap<u64, u64>,
    ) {
        let state = listed.map(|listed| listed[0]);
        let program = &self.model.programs[&number];
        let creator = program.creator;
        let above = self.model.life(creator);
        let is_doomed = creator != 0 && matches!(above, None | Some(Life::Ending));
        match program.life {
            Life::New if state == Some(1) => {}
            Life::Running if state == Some(2) => {}
            Life::Replacing if state == Some(2) => {
                if seen.threads.contains_key(&number) {
                    self.finish_become(number, seen);
                }
            }
            Life::New | Life::Running | Life::Replacing => {
                assert_eq!(state, Some(3), "{number}");
                assert!(is_doomed, "{number} has ended for no reason");
                self.model.at(number).life = Life::Ending;
            }
            Life::Ending if state == Some(3) => {}
            Life::Ending => {
                assert!(seen.has_nothing_of(number), "something is left of {number}");
                let is_ended = state == Some(4) || results.contains_key(&number);
                assert!(is_ended || is_doomed, "{number} has no result");
                if let Some((hidden, _)) = self.model.programs[&number].next {
                    assert!(seen.has_nothing_of(hidden));
                    self.model.hidden.remove(&hidden);
                }
                if is_ended {
                    assert!(self.model.programs[&number].how.is_some(), "{number}");
                    let program = self.model.at(number);
                    program.life = Life::Ended;
                    program.servers.clear();
                    self.model.ended.push(number);
                    self.model.tell_creator(creator);
                } else {
                    self.model.forget(number);
                }
            }
            Life::Ended if state == Some(4) => {}
            Life::Ended => {
                assert_eq!(state, None);
                assert!(is_doomed, "the result of {number} is lost");
                self.model.forget(number);
            }
        }
    }

    /// The new contents of a program are there.
    fn finish_become(&mut self, number: u64, seen: &Seen) {
        let program = self.model.at(number);
        let (hidden, body) = program.next.take().expect("new contents");
        (program.life, program.body) = (Life::Running, body);
        self.model.hidden.remove(&hidden);
        assert!(seen.has_nothing_of(hidden), "something is left of {hidden}");
        self.model.end_shares(|share| share.owner == number);
        for share in self.model.shares.values_mut() {
            share.is_mapped &= share.borrower != number;
        }
    }

    /// Somebody else than the caller has got an answer: a result, or that it is gone.
    fn take_answer(&mut self, program: u64, answer: &Message) {
        let Some(wanted) = self.model.life(program).map(|life| {
            let wanted = self.model.at(program).waits.take().expect("it waits");
            (life, wanted)
        }) else {
            // It has ended, and nothing is left of it.
            assert_eq!(Error::decode(answer), Some(Error::Gone));
            return;
        };
        let (life, wanted) = wanted;
        if life == Life::Running {
            let result = self.model.first_result(program, wanted).expect("a result");
            self.compare_result(result, answer.words);
            self.model.forget(result);
        } else {
            assert_eq!(Error::decode(answer), Some(Error::Gone));
        }
    }

    fn compare_result(&self, program: u64, words: [u64; 4]) {
        let [how, third, fourth] = self.model.programs[&program].how.expect("a result");
        assert_eq!(words, [program, how, third, fourth]);
    }

    fn compare_signals(&mut self, heard: &BTreeSet<u64>) {
        let must = std::mem::take(&mut self.model.must_hear);
        let mut may = std::mem::take(&mut self.model.may_hear);
        for (number, program) in &self.model.programs {
            // It hears of a watched program at some step of its end.
            let ends = |watched: &u64| {
                !self.model.runs(*watched) && self.model.life(*watched) != Some(Life::New)
            };
            if program.watched.iter().any(ends) {
                may.insert(*number);
            }
        }
        for program in &must {
            let still_listens = self.model.life(*program) == Some(Life::Running);
            assert!(
                !still_listens || heard.contains(program),
                "{program} hears nothing"
            );
        }
        for program in heard {
            assert!(
                must.contains(program) || may.contains(program),
                "{program} hears a signal"
            );
        }
    }

    fn compare_pages(&mut self, number: u64, pages: u64) {
        let given = self.model.given(number);
        let program = &self.model.programs[&number];
        let own = program.body.count() + given;
        match program.life {
            Life::New | Life::Running => assert_eq!(pages, own, "{number}"),
            Life::Replacing => {
                // The new contents count all the time, and the old memory until it is gone.
                let next = program.next.as_ref().expect("new contents").1.count();
                assert!(
                    pages >= next + given && pages <= program.listed,
                    "{number}: {pages}"
                );
            }
            // This becomes smaller step by step.
            Life::Ending => assert!(pages <= program.listed, "{number}: {pages}"),
            Life::Ended => assert_eq!(pages, 80, "{number}"),
        }
        self.model.at(number).listed = pages;
    }

    /// Compares what the kernel has with what the page gives to each program.
    fn compare_kernel(&self, seen: &Seen) {
        let protects = self.world.computer.protects;
        for (number, program) in &self.model.programs {
            let runs = program.life == Life::Running;
            if let Some(thread) = seen.threads.get(number) {
                assert!(matches!(program.life, Life::New | Life::Running));
                assert_eq!(thread.priority, program.priority, "{number}");
                assert_eq!(thread.avx512, program.body.avx512, "{number}");
                assert_eq!(thread.started.is_some(), runs, "{number}");
                if runs {
                    assert_eq!(thread.is_untrusted, program.is_untrusted, "{number}");
                    assert!(protects || !program.is_untrusted);
                }
            } else {
                assert!(
                    !matches!(program.life, Life::New | Life::Running),
                    "{number}"
                );
            }
            let objects = seen.objects.get(number).map_or(0, Vec::len);
            let kept = seen.kept.get(number).copied();
            if matches!(program.life, Life::New | Life::Running) {
                assert_eq!(objects, program.objects, "{number}");
                assert_eq!(kept, program.listens, "{number}");
                assert!(seen.roots.contains(number));
            }
        }
        let connections = self.model.programs.iter().flat_map(|(client, program)| {
            let servers = program.servers.iter();
            servers.map(|server| (*client, *server))
        });
        let connections: BTreeSet<(u64, u64)> = connections.collect();
        for pair in seen.connections.symmetric_difference(&connections) {
            // Those of a program that ends or is replaced go step by step.
            let is_leaving = |one: u64| matches!(self.model.life(one), None | Some(Life::Ending));
            assert!(is_leaving(pair.0) || is_leaving(pair.1), "{pair:?}");
        }
        assert!(seen.ports.is_empty() && seen.more_ports.is_empty());
        assert!(seen.interrupts.is_empty() && seen.devices.is_empty());
        for hidden in self.model.hidden.keys() {
            assert!(!seen.kept.contains_key(hidden) && !seen.objects.contains_key(hidden));
        }
    }

    /// Compares which Pages each program can use, and what it finds there.
    fn compare_memory(&self) {
        let subject = &self.world.subject;
        for (number, program) in &self.model.programs {
            for page in &self.touched {
                let address = page * PAGE_SIZE;
                if !subject.can_reach(*number, address, Access::Read) {
                    continue;
                }
                let found = program.body.pages.get(page);
                let stack = program.body.stack.get(page);
                let is_stack = (STACK..STACK + 64).contains(page);
                assert!(found.is_some() || is_stack, "{number} reaches {address:#x}");
                let writes = subject.can_reach(*number, address, Access::ReadWrite);
                assert!(!writes || found.is_none_or(|page| page.access == Access::ReadWrite));
                if !matches!(program.life, Life::New | Life::Running) {
                    continue;
                }
                let is_fading = found.and_then(|page| page.share);
                if is_fading.is_some_and(|share| self.model.is_fading(share)) {
                    continue;
                }
                let cell = match found {
                    Some(page) => page.cell,
                    None => stack.copied(),
                };
                assert!(cell.is_some() || is_stack, "{number} reaches {address:#x}");
                let expected = cell.map_or(0, |cell| self.model.cells[cell]);
                let value = subject.read(*number, address);
                assert_eq!(value, Some(expected), "{number} at {address:#x}");
            }
        }
    }

    /// Every program that can ask sees the same sum for its pot.
    fn compare_usage(&mut self) {
        for who in self.askers() {
            let [used, limit, given, _] = self.world.send(who, 0x1_0014, [0; 4]).words;
            assert_eq!(limit, self.model.limit(who), "{who}");
            let (least_used, most_used) = self.model.pot(who);
            assert!(
                (least_used..=most_used).contains(&used),
                "{who}: {used}, not {least_used} to {most_used}"
            );
            assert!(used <= limit, "{who}");
            let members = self.model.members(self.model.programs[&who].first);
            let ending = |member: &u64| self.model.life(*member) == Some(Life::Ending);
            let most: u64 = members.iter().map(|one| self.model.given(*one)).sum();
            let members = members.iter().filter(|member| !ending(member));
            let least: u64 = members.map(|one| self.model.given(*one)).sum();
            assert!((least..=most).contains(&given), "{who}: {given}");
        }
    }

    fn compare_places(&mut self) {
        let [_, _, programs, places] = self.world.send(1, 0x2_0028, [0; 4]).words;
        assert_eq!(places, self.world.computer.places);
        let listed = u64::try_from(self.model.programs.len()).unwrap();
        // A hidden one needs a place until its contents have moved.
        let hidden = u64::try_from(self.model.hidden.len()).unwrap();
        assert!((listed..=listed + hidden).contains(&programs), "{programs}");
    }

    // Whom it is about.

    /// The programs that can send a request.
    fn askers(&self) -> Vec<u64> {
        let programs = self.model.programs.iter();
        let askers = programs
            .filter(|(_, program)| program.life == Life::Running && program.waits.is_none());
        askers.map(|(number, _)| *number).collect()
    }

    /// Picks who asks. `init` is rarer than the others.
    fn asker(&self, dice: u8) -> u64 {
        let askers = self.askers();
        match one_of(&askers[1..], dice) {
            Some(asker) if dice < 224 => asker,
            _ => 1,
        }
    }

    /// Picks one that may copy itself, if there is any.
    fn copier(&self, dice: u8) -> u64 {
        let mut askers = self.askers();
        askers.retain(|asker| self.model.may_copy(*asker));
        match one_of(&askers, dice) {
            Some(asker) if dice < 240 => asker,
            _ => self.asker(dice),
        }
    }

    fn any_number(&self, dice: u8) -> u64 {
        u64::from(dice) % (self.model.next + 1)
    }

    /// Picks a program of `who` for which this holds, and sometimes any other.
    fn child_of(&self, who: u64, dice: u8, is_good: impl Fn(&u64) -> bool) -> u64 {
        let children = self.model.children(who);
        let good: Vec<u64> = children.iter().copied().filter(is_good).collect();
        match one_of(&good, dice / 2).or_else(|| one_of(&children, dice / 2)) {
            Some(child) if dice < 240 => child,
            _ => self.any_number(dice),
        }
    }

    /// Picks somebody with a New program, and that.
    fn pair(&self, who: u8, dice: u8, is_good: impl Fn(&u64) -> bool) -> (u64, u64) {
        let mut askers = self.askers();
        askers.retain(|asker| self.model.children(*asker).iter().any(&is_good));
        let asker = one_of(&askers, who).filter(|_| who < 240);
        let asker = asker.unwrap_or_else(|| self.asker(who));
        (asker, self.child_of(asker, dice, is_good))
    }

    fn new_pair(&self, who: u8, dice: u8) -> (u64, u64) {
        self.pair(who, dice, |child| self.model.is_ready(*child))
    }

    /// The errors of most requests that name a new program.
    fn for_new(&self, who: u64, child: u64) -> Verdict {
        Verdict::new()
            .fails_if(!self.model.is_child(who, child), Error::NotFound)
            .fails_if(!self.model.is_ready(child), Error::NotAllowed)
    }

    /// Whether all places are in use: for certain, and perhaps. If the caller of `become` has
    /// ended in the middle, its new program can be cleaned up first, and nobody sees when.
    fn full(&self) -> (bool, bool) {
        let hidden = self.model.hidden.values();
        let is_open = |hidden: &&super::copy_model::Program| {
            self.model.life(hidden.creator) == Some(Life::Ending)
        };
        let open = hidden.filter(is_open).count();
        let used = self.model.programs.len() + self.model.hidden.len();
        let is_full = |used: usize| u64::try_from(used).unwrap() >= self.world.computer.places;
        (is_full(used - open), is_full(used))
    }

    // What happens.

    fn go(&mut self, step: &Step) {
        let (dice, [first, second, third, fourth]) = (step.who, step.dice);
        match step.what {
            What::Spawn => self.spawn(dice, step.dice),
            What::Create => {
                let who = self.asker(dice);
                self.create(who, 60 + 20 * u64::from(first), second % 64, third % 8 == 0);
            }
            What::Allow => {
                let (who, child) = self.new_pair(dice, first);
                self.allow(who, child, NAMES[usize::from(second % 2)], third % 3);
            }
            What::AllowCopies => {
                let (who, child) = self.new_pair(dice, first);
                self.allow_copies(who, child);
            }
            What::AllowInspect => {
                let (who, child) = self.new_pair(dice, first);
                let inspects = self.model.programs[&who].inspects;
                let verdict = self.for_new(who, child);
                let verdict = verdict.fails_if(!inspects, Error::NotAllowed);
                if self.ask(who, allow_inspect(child), verdict).is_some() {
                    self.model.at(child).inspects = true;
                }
            }
            What::MarkUntrusted => {
                let (who, child) = self.new_pair(dice, first);
                self.mark(who, child);
            }
            What::SetName => {
                let (who, child) = self.new_pair(dice, first);
                let text = ["sh", "sed", "cat"][usize::from(second % 3)];
                let verdict = self.for_new(who, child);
                if self.ask(who, set_name(child, text), verdict).is_some() {
                    self.model.at(child).name = Some(text);
                }
            }
            What::GiveShare => {
                let child = self.child_of(1, first, |child| self.model.is_ready(*child));
                let who = if second < 224 { 1 } else { self.asker(dice) };
                let has_gift = self.model.programs.get(&child).is_some_and(|c| c.has_gift);
                let verdict = self
                    .for_new(who, child)
                    .fails_if(who != 1, Error::NotAllowed)
                    .fails_if(has_gift, Error::AlreadyExists);
                if self.ask(who, give_share(child, 5), verdict).is_some() {
                    self.model.at(child).has_gift = true;
                }
            }
            What::Begin => {
                let (who, child) = self.new_pair(dice, first);
                self.begin(who, child);
            }
            What::CreateHere => {
                let who = self.copier(dice);
                self.create_here(who, first % 64, second % 8 == 0);
            }
            What::Fill => {
                let (who, child) = self.new_pair(dice, first);
                self.fill(who, child, [second, third, fourth]);
            }
            What::Copy => self.copy(dice, first, second),
            What::Fork => self.fork(dice, first),
            What::Become => {
                let (who, child) = self.pair(dice, first, |child| {
                    let program = &self.model.programs[child];
                    self.model.is_ready(*child) && program.first != *child
                });
                self.become_new(who, child, SETS[usize::from(second % 8)]);
            }
            What::Exec => {
                let who = self.copier(dice);
                if let Some(new) = self.create_here(who, 0, first % 4 == 0) {
                    self.follow();
                    self.fill(who, new, [first, second, third]);
                    self.follow();
                    if fourth % 4 == 0 {
                        self.mark(who, new);
                        self.follow();
                    }
                    self.become_new(who, new, SETS[usize::from(fourth / 4 % 8)]);
                }
            }
            What::Handle => self.handle(dice, first, SETS[usize::from(second % 8)]),
            What::SendSignal => self.send_signal(dice, step.dice),
            What::NextSignal => {
                let who = self.asker(dice);
                let of = set_of(SETS[usize::from(first % 8)]);
                let waiting = self.model.programs[&who].pending;
                let signal = waiting.common(of).lowest();
                let left = signal.map_or(waiting, |signal| waiting.without(signal));
                let request = Request::NextSignal { of };
                self.ask(who, request, Verdict::new());
                let answer = self.world.answer_to(who, &request).unwrap().unwrap();
                let others = left;
                assert_eq!(answer, Answer::NextSignal { signal, others });
                self.model.at(who).pending = left;
            }
            What::SetGroup => self.set_group(dice, first, second),
            What::GroupOf => {
                let who = self.asker(dice);
                let other = self.any_number(first);
                let named = if other == 0 { who } else { other };
                let is_there = self.model.may_send(who, named);
                let verdict = Verdict::new().fails_if(!is_there, Error::NotFound);
                if let Some(words) = self.ask(who, group_of(other), verdict) {
                    let program = &self.model.programs[&named];
                    assert_eq!(words, [program.group, program.first, 0, 0]);
                }
            }
            What::Wait => self.wait(dice, first, second),
            What::WaitNow => self.wait_now(dice, first, second),
            What::Stop => {
                let who = self.asker(dice);
                let child = self.child_of(who, first, |_| true);
                let is_child = self.model.is_child(who, child);
                let verdict = Verdict::new().fails_if(!is_child, Error::NotFound);
                if self.ask(who, stop(child), verdict).is_some() {
                    self.model.end(child, [1, 0, 0]);
                }
            }
            What::Exit => {
                let who = self.asker(dice);
                if who != 1 {
                    let code = u64::from(first);
                    self.vanish(who, Request::Exit { code });
                    self.model.end(who, [0, code, 0]);
                }
            }
            What::Crash => {
                let who = self.asker(dice);
                if who != 1 {
                    self.world.crash(who);
                    self.note_events(None);
                    self.model.end(who, [2 + 256 * 6, 0, START]);
                }
            }
            What::Map => self.map(dice, step.dice),
            What::Unmap => {
                let who = self.asker(dice);
                let (page, count) = (near(first), 1 + u64::from(second % 4));
                self.send(
                    who,
                    0x1_0011,
                    [page * PAGE_SIZE, count, 0, 0],
                    Verdict::new(),
                );
                self.model.unmap(who, page, count);
            }
            What::Share => self.share(dice, step.dice),
            What::MapShared => self.map_shared(dice, first, second),
            What::Write => self.write(dice, step.dice),
            What::BadAccess => {
                let who = self.asker(dice);
                let page = near(first);
                if who != 1 && !self.model.programs[&who].body.pages.contains_key(&page) {
                    let address = page * PAGE_SIZE;
                    assert!(!self.world.reach(who, address, Access::Read));
                    self.note_events(None);
                    self.model.end(who, [2 + 256 * 14, address, START]);
                }
            }
            What::Offer => {
                let who = self.asker(dice);
                let text = NAMES[usize::from(first % 2)];
                let may = self.may(who, text).1;
                let verdict = Verdict::new()
                    .fails_if(!may, Error::NotAllowed)
                    .fails_if(self.server(text).is_some(), Error::AlreadyExists);
                if self.ask(who, offer(text), verdict).is_some() {
                    self.model.at(who).offers.insert(text);
                }
            }
            What::Connect => {
                let text = NAMES[usize::from(first % 2)];
                let mut askers = self.askers();
                askers.retain(|asker| self.may(*asker, text).0);
                let who = one_of(&askers, dice).filter(|_| dice < 224);
                let who = who.unwrap_or_else(|| self.asker(dice));
                let (may, server) = (self.may(who, text).0, self.server(text));
                let verdict = Verdict::new()
                    .fails_if(!may || server == Some(who), Error::NotAllowed)
                    .fails_if(server.is_none(), Error::NotFound);
                if let Some(words) = self.ask(who, connect(text), verdict) {
                    assert_eq!(Some(words[0]), server);
                    self.model.at(who).servers.insert(words[0]);
                }
            }
            What::Make => {
                let who = self.asker(dice);
                if self.model.programs[&who].objects < 32 {
                    self.ask(who, NOTIFICATION, Verdict::new());
                    self.model.at(who).objects += 1;
                }
            }
            What::Listen => {
                let who = self.asker(dice);
                let notification = self.world.listen_with(who, who);
                self.note_events(Some(who));
                self.model.at(who).listens = Some(notification);
                self.model.must_hear.insert(who);
            }
            What::Watch => self.watch(dice, first),
            What::NextGone => self.next_gone(dice),
            What::Look => self.look(dice),
            What::Borrow => {
                let gone = |number: &u64| {
                    let life = self.model.life(*number);
                    !matches!(life, Some(Life::New | Life::Running))
                };
                let numbers = (1..self.model.next).filter(gone).collect::<Vec<_>>();
                if let Some(who) = one_of(&numbers, dice) {
                    let request = [stop(who), COPY, EXIT, wait(0)][usize::from(first % 4)];
                    let verdict = Verdict::new().fails_if(true, Error::Gone);
                    self.ask(who, request, verdict);
                }
            }
            What::Step => {
                for _ in 0..=first % 3 {
                    self.step();
                    self.follow();
                }
            }
            What::Settle => self.settle(),
        }
        self.follow();
    }

    /// Does one step, and returns whether there may be more.
    fn step(&mut self) -> bool {
        let has_more = self.world.step();
        self.note_events(None);
        has_more
    }

    fn settle(&mut self) {
        while self.step() {
            self.follow();
        }
        self.follow();
        for (number, program) in &self.model.programs {
            assert!(
                !matches!(program.life, Life::Ending | Life::Replacing),
                "{number}"
            );
        }
        assert!(self.model.hidden.is_empty());
    }

    /// Starts a server that offers "a", and one or two programs that can connect to it, copy
    /// themselves, and have some memory. Without this, most cases end before that happens.
    fn prepare(&mut self, dice: [u8; 4]) {
        let mut programs = Vec::new();
        for (index, limit) in [100, 1200, 700].into_iter().enumerate() {
            if index == 2 && dice[0].is_multiple_of(2) {
                break;
            }
            let Some(new) = self.create(1, limit, 10, false) else {
                return;
            };
            self.follow();
            self.allow(1, new, "a", [1, 0, 0][index]);
            if index > 0 {
                self.follow();
                self.allow_copies(1, new);
            }
            self.follow();
            self.begin(1, new);
            self.follow();
            programs.push(new);
        }
        let text = "a";
        if self.ask(programs[0], offer(text), Verdict::new()).is_some() {
            self.model.at(programs[0]).offers.insert(text);
        }
        self.follow();
        for (index, program) in (1..).zip(&programs[1..]) {
            let who = self.askers().iter().position(|one| one == program);
            let who = u8::try_from(who.expect("it runs") - 1).unwrap();
            let sizes = [2, 2, 2, 9, 0];
            self.map(
                who,
                [sizes[usize::from(dice[index] % 5)], dice[index], 0, 1],
            );
            self.follow();
            self.write(who, [2, dice[index], 0, 0]);
            self.follow();
            self.write(who, [0, dice[index], 0, 0]);
            self.follow();
        }
    }

    /// What a program may do with a name: connect to it, and offer it.
    fn may(&self, who: u64, name: &str) -> (bool, bool) {
        let names = &self.model.programs[&who].names;
        names.get(name).copied().unwrap_or_default()
    }

    /// Who offers this name. A service goes together with the Endpoint of its server.
    fn server(&self, name: &str) -> Option<u64> {
        let endpoints = self.world.seen().endpoints;
        let mut programs = self.model.programs.iter();
        let is_server = |(number, program): &(&u64, &super::copy_model::Program)| {
            program.offers.contains(name) && endpoints.contains(number)
        };
        programs.find(is_server).map(|(number, _)| *number)
    }

    fn create(&mut self, who: u64, limit: u64, priority: u8, avx512: bool) -> Option<u64> {
        let limit = limit.max(80);
        let priority = u64::from(priority).min(62);
        let request = Request::Create {
            limit: Limit::new(limit).unwrap(),
            priority: Priority::new(priority).unwrap(),
            avx512,
        };
        let own = self.model.programs[&who].priority;
        let verdict = Verdict::new()
            .fails_if(priority > own, Error::NotAllowed)
            .fails_if(avx512 && !self.world.computer.avx512, Error::NotFound)
            .fails_if(self.full().0, Error::LimitReached)
            .may_fail_if(self.full().1, Error::LimitReached)
            .fails_if(!self.model.may_fit(who, limit), Error::LimitReached)
            .may_fail_if(!self.model.fits(who, limit), Error::LimitReached)
            .may_fail_if(self.is_scarce(0), Error::OutOfMemory);
        let words = self.ask(who, request, verdict)?;
        let new = self.model.add(who, None, limit, priority, avx512);
        assert_eq!(words, [new, 0, 0, 0]);
        Some(new)
    }

    fn create_here(&mut self, who: u64, priority: u8, avx512: bool) -> Option<u64> {
        let priority = u64::from(priority).min(62);
        let request = Request::CreateHere {
            priority: Priority::new(priority).unwrap(),
            avx512,
        };
        let own = self.model.programs[&who].priority;
        let verdict = Verdict::new()
            .fails_if(!self.model.may_copy(who), Error::NotAllowed)
            .fails_if(priority > own, Error::NotAllowed)
            .fails_if(avx512 && !self.world.computer.avx512, Error::NotFound)
            .fails_if(self.full().0, Error::LimitReached)
            .may_fail_if(self.full().1, Error::LimitReached)
            .fails_if(!self.model.may_fit(who, 80), Error::OutOfMemory)
            .may_fail_if(!self.model.fits(who, 80), Error::OutOfMemory)
            .may_fail_if(self.is_scarce(0), Error::OutOfMemory);
        let words = self.ask(who, request, verdict)?;
        let first = self.model.programs[&who].first;
        let new = self.model.add(who, Some(first), 0, priority, avx512);
        assert_eq!(words, [new, 0, 0, 0]);
        Some(new)
    }

    fn allow(&mut self, who: u64, child: u64, text: &'static str, what: u8) {
        let permission = [
            Permission::Connect,
            Permission::ConnectAndOffer,
            Permission::Offer,
        ][usize::from(what)];
        let (connects, offers) = [(true, false), (true, true), (false, true)][usize::from(what)];
        let own = self.may(who, text);
        // Whoever may offer a name may pass on connecting to it, too.
        let may = (!connects || own.0 || own.1) && (!offers || own.1);
        let verdict = self.for_new(who, child);
        let verdict = verdict.fails_if(!may, Error::NotAllowed);
        if self
            .ask(who, allow(child, permission, text), verdict)
            .is_some()
        {
            let names = &mut self.model.at(child).names;
            let has = names.entry(text).or_default();
            *has = (has.0 || connects, has.1 || offers);
        }
    }

    fn allow_copies(&mut self, who: u64, child: u64) {
        let may = self.model.programs[&who].may_copy;
        let verdict = self.for_new(who, child);
        let verdict = verdict.fails_if(!may, Error::NotAllowed);
        if self.ask(who, allow_copies(child), verdict).is_some() {
            self.model.at(child).may_copy = true;
        }
    }

    fn mark(&mut self, who: u64, child: u64) {
        let protects = self.world.computer.protects;
        let verdict = self.for_new(who, child);
        let verdict = verdict.fails_if(!protects, Error::NotFound);
        if self.ask(who, mark_untrusted(child), verdict).is_some() {
            self.model.at(child).is_untrusted = true;
        }
    }

    fn begin(&mut self, who: u64, child: u64) {
        let verdict = self.for_new(who, child);
        if self.ask(who, begin(child), verdict).is_none() {
            return;
        }
        let is_untrusted = self.model.programs[&who].is_untrusted;
        let program = self.model.at(child);
        program.life = Life::Running;
        program.is_untrusted |= is_untrusted;
        let handled = program.handled;
        self.model.settle_signals(child, handled);
    }

    /// Makes a program of `init` or of another one, with some permissions.
    fn spawn(&mut self, who: u8, dice: [u8; 4]) {
        let who = if dice[0] < 160 { 1 } else { self.asker(who) };
        let limit = [100, 180, 300, 500, 700, 900, 1200, 1500][usize::from(dice[1] % 8)];
        let Some(new) = self.create(who, limit, 10, (dice[1] / 8).is_multiple_of(8)) else {
            return;
        };
        self.follow();
        for (index, text) in NAMES.into_iter().enumerate() {
            let what = dice[2] >> (3 * index) & 7;
            if what < 5 {
                self.allow(who, new, text, [0, 0, 0, 0, 1][usize::from(what)]);
                self.follow();
            }
        }
        if !dice[3].is_multiple_of(8) {
            self.allow_copies(who, new);
            self.follow();
        }
        if (dice[3] / 8).is_multiple_of(8) {
            self.mark(who, new);
            self.follow();
        }
        if dice[3] / 64 != 0 {
            self.begin(who, new);
        }
    }

    /// Copies one or a few Pages of `who`, of any kind or outside of all ranges.
    fn fill(&mut self, who: u64, child: u64, dice: [u8; 3]) {
        let pages: Vec<u64> = self.model.programs[&who]
            .body
            .pages
            .keys()
            .copied()
            .collect();
        let source = match (dice[0] % 8, one_of(&pages, dice[0] / 8)) {
            (0..=1, _) | (_, None) => STACK + u64::from(dice[0] / 8 % 4) * 9,
            (2, _) => near(dice[0] / 8),
            (_, Some(page)) => page,
        };
        let (target, count) = (near(dice[1]), [1, 1, 2, 3][usize::from(dice[2] % 4)]);
        let access = [
            Access::ReadWrite,
            Access::ReadWrite,
            Access::Read,
            Access::ReadExecute,
        ][usize::from(dice[2] / 4 % 4)];
        let source_pages = source..source + count;
        let cells: Option<Vec<Option<usize>>> = source_pages
            .map(|page| self.model.own_cell(who, page))
            .collect();
        let verdict = self.for_new(who, child);
        let body = self.model.programs.get(&child).map(|child| &child.body);
        let is_free = body.is_none_or(|body| body.is_free(target, count));
        let more = count + body.map_or(0, |body| body.more_tables(target, count));
        let is_good = verdict.can_succeed;
        let has_room = is_good && self.model.fits(child, more);
        let may_have_room = is_good && self.model.may_fit(child, more);
        let verdict = verdict
            .fails_if(cells.is_none(), Error::NotFound)
            .fails_if(!is_free, Error::AlreadyExists)
            .fails_if(!may_have_room, Error::LimitReached)
            .may_fail_if(!has_room, Error::LimitReached)
            .may_fail_if(self.is_scarce(more), Error::OutOfMemory);
        let words = [
            child,
            target * PAGE_SIZE,
            source * PAGE_SIZE,
            count + (access.bits() << 32),
        ];
        if self.send(who, 0x2_0011, words, verdict).is_none() {
            return;
        }
        for (page, cell) in (target..).zip(cells.expect("it has succeeded")) {
            let value = cell.map_or(0, |cell| self.model.cells[cell]);
            let cell = Some(self.model.new_cell(value));
            self.touched.insert(page);
            let page_there = Page {
                access,
                cell,
                share: None,
                is_late: false,
            };
            self.model.at(child).body.pages.insert(page, page_there);
        }
    }

    /// Sends one `copy`: a first one, the next one for a copy that is not complete, or a wrong one.
    fn copy(&mut self, who: u8, first: u8, second: u8) {
        let is_partial = |child: &u64| self.model.programs[child].copying.is_some();
        let (asker, copy) = self.pair(who, second, is_partial);
        let next = self.model.programs.get(&copy).and_then(|copy| copy.copying);
        match (first % 8, next) {
            (0..=1, _) | (_, None) => {
                let who = self.copier(who);
                self.begin_copy(who);
            }
            (2, _) => {
                self.copy_on(asker, copy, PAGE_SIZE);
            }
            (3, _) => {
                let any = self.child_of(asker, second, |_| true);
                self.copy_on(asker, any, next.unwrap_or(PAGE_SIZE));
            }
            (_, Some(next)) => {
                self.copy_on(asker, copy, next);
            }
        }
    }

    /// Begins a copy, and returns it.
    fn begin_copy(&mut self, who: u64) -> Option<u64> {
        let rest = self.model.rest_of_copy(who, 0);
        let verdict = Verdict::new()
            .fails_if(!self.model.may_copy(who), Error::NotAllowed)
            .fails_if(self.full().0, Error::LimitReached)
            .may_fail_if(self.full().1, Error::LimitReached)
            .fails_if(!self.model.may_fit(who, 80), Error::OutOfMemory)
            .may_fail_if(!self.model.fits(who, 80), Error::OutOfMemory)
            .may_fail_if(!self.model.fits(who, 80 + rest), Error::OutOfMemory)
            .may_fail_if(self.is_scarce(rest), Error::OutOfMemory);
        let [copy, next, ..] = self.ask(who, COPY, verdict)?;
        let original = self.model.programs[&who].clone();
        let avx512 = original.body.avx512;
        let new = self
            .model
            .add(who, Some(original.first), 0, original.priority, avx512);
        assert_eq!(copy, new);
        let program = self.model.at(new);
        program.names = original.names;
        program.may_copy = true;
        program.is_untrusted = original.is_untrusted;
        program.name = original.name;
        program.handled = original.handled;
        program.group = original.group;
        self.take_part(who, new, 0, next);
        Some(new)
    }

    /// Goes on with a copy. Returns whether that has worked.
    fn copy_on(&mut self, who: u64, copy: u64, from: u64) -> bool {
        let program = self.model.programs.get(&copy);
        let is_partial =
            program.is_some_and(|program| program.life == Life::New && program.copying.is_some());
        let is_next = program.is_some_and(|program| program.copying == Some(from));
        let rest = self.model.rest_of_copy(who, from);
        let verdict = Verdict::new()
            .fails_if(copy == 0, Error::InvalidArgument(protocol::Argument::Word2))
            .fails_if(!self.model.is_child(who, copy), Error::NotFound)
            .fails_if(!is_partial, Error::NotAllowed)
            .fails_if(!is_next, Error::InvalidArgument(protocol::Argument::Word2))
            .fails_if(!self.model.may_copy(who), Error::NotAllowed)
            .may_fail_if(!self.model.fits(who, rest), Error::OutOfMemory)
            .may_fail_if(self.is_scarce(rest), Error::OutOfMemory);
        let words = [copy, from, 0, 0];
        let Some([same, next, ..]) = self.send(who, 0x2_003b, words, verdict) else {
            return false;
        };
        assert_eq!(same, copy);
        assert!(next == 0 || next > from, "it does not go on");
        self.take_part(who, copy, from, next);
        true
    }

    /// Copies in the model what one request has copied, which the answer says.
    fn take_part(&mut self, who: u64, copy: u64, from: u64, next: u64) {
        let to = if next == 0 { u64::MAX } else { next };
        let count = self.model.copy_part(who, copy, from, to);
        assert!(count <= 256, "{count} Pages at once");
        self.model.at(copy).copying = (next != 0).then_some(next);
    }

    fn fork(&mut self, who: u8, dice: u8) {
        let who = self.copier(who);
        let Some(copy) = self.begin_copy(who) else {
            return;
        };
        self.follow();
        while let Some(next) = self.model.programs[&copy].copying {
            if !self.copy_on(who, copy, next) {
                return;
            }
            self.follow();
        }
        if !dice.is_multiple_of(8) {
            self.begin(who, copy);
        }
    }

    fn become_new(&mut self, who: u64, new: u64, signals: &[u64]) {
        let program = self.model.programs.get(&new);
        let is_here = program.is_some_and(|new| new.first == self.model.programs[&who].first);
        let verdict = self
            .for_new(who, new)
            .fails_if(!is_here, Error::NotAllowed)
            .fails_if(!self.model.may_copy(who), Error::NotAllowed);
        if !verdict.can_succeed {
            self.ask(who, become_new(new, signals), verdict);
            return;
        }
        self.vanish(who, become_new(new, signals));
        let new_one = self.model.programs.remove(&new).expect("the new program");
        self.model.hidden.insert(new, new_one.clone());
        let program = self.model.at(who);
        program.life = Life::Replacing;
        // Until the old memory is gone, both count.
        program.listed += new_one.listed;
        program.next = Some((new, new_one.body));
        program.name = new_one.name.or(program.name);
        program.is_untrusted |= new_one.is_untrusted;
        (program.objects, program.listens) = (0, None);
        self.model.settle_signals(who, set_of(signals));
        // Whoever has watched the new one hears that its number is gone.
        for (number, other) in &self.model.programs {
            if other.watched.contains(&new) {
                self.model.may_hear.insert(*number);
            }
        }
    }

    fn handle(&mut self, who: u8, dice: u8, signals: &[u64]) {
        let is_new = |child: &u64| self.model.life(*child) == Some(Life::New);
        let (who, child) = match dice % 2 {
            0 => (self.copier(who), 0),
            _ => self.pair(who, dice, is_new),
        };
        let may = self.model.programs[&who].may_copy;
        let mut verdict = Verdict::new().fails_if(!may, Error::NotAllowed);
        if child != 0 {
            verdict = verdict
                .fails_if(!self.model.is_child(who, child), Error::NotFound)
                .fails_if(self.model.life(child) != Some(Life::New), Error::NotAllowed);
        }
        let request = handle(child, signals);
        if !verdict.can_succeed {
            self.ask(who, request, verdict);
            return;
        }
        let set = set_of(signals);
        let waiting = self.model.programs[&who].pending;
        let is_lost = waiting.minus(set).without(Signal::new(17).unwrap());
        // Without `init`, nobody can look at the others.
        if child == 0 && who == 1 && is_lost != SignalSet::EMPTY {
            return;
        }
        let named = if child == 0 { who } else { child };
        let before = self.model.programs[&named].handled;
        if child == 0 && !self.model.settle_signals(who, set) {
            self.vanish(who, request);
            return;
        }
        if child != 0 {
            self.model.at(child).handled = set.without(Signal::new(9).unwrap());
        }
        self.ask(who, request, verdict);
        let answer = self.world.answer_to(who, &request).unwrap();
        assert_eq!(answer, Ok(Answer::Handle { before }));
    }

    fn send_signal(&mut self, who: u8, dice: [u8; 4]) {
        let who = self.asker(who);
        let near_ones = self.model.programs.keys().copied();
        let near_ones: Vec<u64> = near_ones
            .filter(|other| self.model.may_send(who, *other))
            .collect();
        let target = one_of(&near_ones, dice[0]).filter(|_| dice[1] < 224);
        let target = target.unwrap_or_else(|| self.any_number(dice[0]));
        let signal = SIGNALS[usize::from(dice[2] % 8)];
        let (to, found): (Recipients, Vec<u64>) = match dice[3] % 4 {
            0..=1 => (Recipients::Program(target), vec![target]),
            2 => {
                let group = self.model.programs.get(&target);
                let group = group.map_or(target, |program| program.group);
                let in_group = |other: &u64| self.model.programs[other].group == group;
                let found = near_ones.iter().copied().filter(in_group);
                (Recipients::Group(group), found.collect())
            }
            _ => {
                let first = self.model.programs[&who].first;
                (Recipients::Pot, self.model.members(first))
            }
        };
        let is_known = found.iter().any(|one| near_ones.contains(one));
        let is_alone = matches!(to, Recipients::Program(_));
        let mut found = found;
        found.retain(|one| is_alone || *one != who);
        // Without `init`, nobody can look at the others.
        if found.contains(&1) && !is_handled_by_init(&self.model, signal) {
            return;
        }
        let verdict = Verdict::new().fails_if(!is_known, Error::NotFound);
        let request = send_signal(to, signal);
        if !verdict.can_succeed {
            self.ask(who, request, verdict);
            return;
        }
        let was_running = self.model.life(who);
        if let Some(signal) = Signal::new(signal) {
            for one in &found {
                self.model.signal(*one, signal);
            }
        }
        if self.model.life(who) != was_running {
            self.vanish(who, request);
        } else {
            let words = self.ask(who, request, verdict).unwrap();
            assert_eq!(words, [u64::try_from(found.len()).unwrap(), 0, 0, 0]);
        }
    }

    fn set_group(&mut self, who: u8, first: u8, second: u8) {
        let who = self.copier(who);
        let program = match first % 4 {
            0 => 0,
            _ => self.child_of(who, first, |_| true),
        };
        let named = if program == 0 { who } else { program };
        let groups = self.model.members(self.model.programs[&who].first);
        let group = match one_of(&groups, second / 4) {
            Some(member) if !second.is_multiple_of(4) => self.model.programs[&member].group,
            _ => self.any_number(second),
        };
        let wanted = if group == 0 { named } else { group };
        let is_own = named == who || self.model.is_child(who, named);
        let is_there = matches!(
            self.model.life(named),
            Some(Life::New | Life::Running | Life::Replacing)
        );
        let pot = self.model.programs[&who].first;
        let is_here = groups.contains(&named) && (named != pot || wanted == named);
        let mut others = groups.iter().filter(|member| **member != named);
        let has_group = others.any(|member| self.model.programs[member].group == wanted);
        let verdict = Verdict::new()
            .fails_if(!self.model.programs[&who].may_copy, Error::NotAllowed)
            .fails_if(!is_own || !is_there, Error::NotFound)
            .fails_if(!is_here, Error::NotAllowed)
            .fails_if(wanted != named && !has_group, Error::NotAllowed);
        if self.ask(who, set_group(program, group), verdict).is_some() {
            self.model.at(named).group = wanted;
        }
    }

    /// The errors of `wait`.
    fn for_wait(&self, who: u64, program: u64) -> Verdict {
        let children = self.model.children(who);
        let begun = |child: &u64| self.model.life(*child) != Some(Life::New);
        let is_new = self.model.life(program) == Some(Life::New);
        let is_there = match program {
            0 => children.iter().any(begun),
            _ => children.contains(&program),
        };
        Verdict::new()
            .fails_if(!is_there, Error::NotFound)
            .fails_if(is_new, Error::NotAllowed)
    }

    fn wait(&mut self, who: u8, first: u8, second: u8) {
        let who = self.asker(who);
        // It has to look at the others after each step.
        if who == 1 {
            return;
        }
        let program = match first % 2 {
            0 => 0,
            _ => self.child_of(who, second, |_| true),
        };
        let verdict = self.for_wait(who, program);
        let result = self.model.first_result(who, program);
        if verdict.can_succeed && result.is_none() {
            self.world.kept(who, wait(program));
            self.note_events(Some(who));
            self.model.at(who).waits = Some(program);
        } else if let Some(words) = self.ask(who, wait(program), verdict) {
            let result = result.expect("a result");
            self.compare_result(result, words);
            self.model.forget(result);
        }
    }

    fn wait_now(&mut self, who: u8, first: u8, second: u8) {
        let is_ended = |child: &u64| self.model.life(*child) == Some(Life::Ended);
        let (who, child) = self.pair(who, second, is_ended);
        let program = if first.is_multiple_of(2) { 0 } else { child };
        let keep = (first / 2).is_multiple_of(4);
        let result = self.model.first_result(who, program);
        let verdict = self.for_wait(who, program);
        let verdict = verdict.fails_if(result.is_none(), Error::NotYet);
        let request = Request::WaitNow {
            program: core::num::NonZeroU64::new(program),
            keep,
        };
        if let Some(words) = self.ask(who, request, verdict) {
            let result = result.expect("a result");
            self.compare_result(result, words);
            if !keep {
                self.model.forget(result);
            }
        }
    }

    /// Maps a few Pages, or many, so that a copy or a replacement takes several steps.
    fn map(&mut self, who: u8, dice: [u8; 4]) {
        let who = self.asker(who);
        let count = match dice[0] % 8 {
            0 => 256,
            1 => 100 + u64::from(dice[1]) / 2,
            _ => 1 + u64::from(dice[1] % 4),
        };
        let access = [
            Access::ReadWrite,
            Access::ReadWrite,
            Access::ReadWrite,
            Access::Read,
        ];
        let access = access[usize::from(dice[2] % 4)];
        let wanted = if dice[3].is_multiple_of(2) {
            near(dice[3] / 2)
        } else {
            0
        };
        let body = &self.model.programs[&who].body;
        let place = match wanted {
            0 => body.free_place(CHOICE_START / PAGE_SIZE, count),
            _ => wanted,
        };
        let more = count + body.more_tables(place, count);
        let verdict = Verdict::new()
            .fails_if(!body.is_free(place, count), Error::AlreadyExists)
            .fails_if(!self.model.may_fit(who, more), Error::LimitReached)
            .may_fail_if(!self.model.fits(who, more), Error::LimitReached)
            .may_fail_if(self.is_scarce(more), Error::OutOfMemory);
        let words = [wanted * PAGE_SIZE, count, access.bits(), 0];
        let Some(words) = self.send(who, 0x1_0010, words, verdict) else {
            return;
        };
        assert_eq!(words, [place * PAGE_SIZE, 0, 0, 0]);
        self.touched.extend([place, place + count - 1]);
        for page in place..place + count {
            let cell = Some(self.model.new_cell(0));
            let new = Page {
                access,
                cell,
                share: None,
                is_late: false,
            };
            self.model.at(who).body.pages.insert(page, new);
        }
    }

    fn share(&mut self, who: u8, dice: [u8; 4]) {
        let askers = self.askers();
        let pairs = askers.iter().flat_map(|who| {
            let others = askers.iter().map(|other| (*who, *other));
            others.filter(|(who, other)| self.model.is_partner(*who, *other))
        });
        let pairs: Vec<(u64, u64)> = pairs
            .filter(|(who, _)| !self.model.programs[who].body.pages.is_empty())
            .collect();
        let pair = one_of(&pairs, dice[0]).filter(|_| who < 240);
        let (who, other) = pair.unwrap_or_else(|| (self.asker(who), self.any_number(dice[0])));
        let body = &self.model.programs[&who].body;
        let own = body.pages.iter().filter(|(_, page)| page.share.is_none());
        let own: Vec<u64> = own.map(|(page, _)| *page).take(40).collect();
        let first = one_of(&own, dice[1]).filter(|_| !dice[2].is_multiple_of(8));
        let first = first.unwrap_or_else(|| near(dice[1]));
        let count = 1 + u64::from(dice[2] / 8 % 3);
        let access = [Access::ReadWrite, Access::Read][usize::from(dice[3] % 2)];
        let pages: Vec<Option<Page>> = (first..first + count)
            .map(|page| body.pages.get(&page).copied())
            .collect();
        let is_missing = |page: &Option<Page>| page.is_none_or(|page| page.share.is_some());
        let is_weak =
            |page: &Option<Page>| page.is_some_and(|page| page.access != Access::ReadWrite);
        let is_weak = access == Access::ReadWrite && pages.iter().any(is_weak);
        let verdict = Verdict::new()
            .fails_if(pages.iter().any(is_missing), Error::NotFound)
            .fails_if(is_weak, Error::NotAllowed)
            .fails_if(!self.model.is_partner(who, other), Error::NotFound);
        let words = [first * PAGE_SIZE, count + (access.bits() << 32), other, 0];
        if let Some([share, ..]) = self.send(who, 0x1_0012, words, verdict) {
            let new = Share {
                owner: who,
                borrower: other,
                first,
                count,
                access,
                is_mapped: false,
            };
            let older = self.model.shares.insert(share, new);
            assert!(older.is_none(), "{share} is used twice");
            // Most are mapped at once, because many other things end a share.
            if dice[3] % 8 >= 2 && self.askers().contains(&other) {
                self.follow();
                self.map_share(other, share);
            }
        }
    }

    fn map_shared(&mut self, who: u8, first: u8, second: u8) {
        let askers = self.askers();
        let shares = self.model.shares.iter();
        let shares = shares.filter(|(_, share)| askers.contains(&share.borrower));
        let shares: Vec<u64> = shares.map(|(number, _)| *number).collect();
        let number = one_of(&shares, first).unwrap_or(u64::from(first));
        if self.model.is_fading(number) {
            return;
        }
        let share = self.model.shares.get(&number).cloned();
        let who = match &share {
            Some(share) if second < 224 => share.borrower,
            _ => self.asker(who),
        };
        self.map_share(who, number);
    }

    fn map_share(&mut self, who: u64, number: u64) {
        let share = self.model.shares.get(&number).cloned();
        let own = share.filter(|share| share.borrower == who);
        let is_mapped = own.as_ref().is_some_and(|share| share.is_mapped);
        let body = &self.model.programs[&who].body;
        let count = own.as_ref().map_or(1, |share| share.count);
        let place = body.free_place(CHOICE_START / PAGE_SIZE, count);
        let more = body.more_tables(place, count) + 2;
        let verdict = Verdict::new()
            .fails_if(own.is_none(), Error::NotFound)
            .fails_if(is_mapped, Error::AlreadyExists)
            .fails_if(!self.model.may_fit(who, more), Error::LimitReached)
            .may_fail_if(!self.model.fits(who, more), Error::LimitReached)
            .may_fail_if(self.is_scarce(more), Error::OutOfMemory);
        let Some(words) = self.send(who, 0x1_0013, [number, 0, 0, 0], verdict) else {
            return;
        };
        let share = own.expect("a share");
        assert_eq!(words, [place * PAGE_SIZE, count, share.access.bits(), 0]);
        for index in 0..count {
            let there = self.model.programs[&share.owner].body.pages[&(share.first + index)];
            let new = Page {
                access: share.access,
                cell: there.cell,
                share: Some(number),
                is_late: false,
            };
            self.touched.insert(place + index);
            self.model.at(who).body.pages.insert(place + index, new);
        }
        self.model.shares.get_mut(&number).unwrap().is_mapped = true;
    }

    /// Writes a value that nobody else writes to a Page, mostly to one of the first ones.
    fn write(&mut self, who: u8, dice: [u8; 4]) {
        let who = self.asker(who);
        self.value += 1;
        let value = self.value;
        // Without a fault, nothing happens in the root program.
        self.world.start_over();
        if dice[0].is_multiple_of(8) {
            let page = STACK + u64::from(dice[1] % 8) * 9;
            self.world.put(who, page * PAGE_SIZE, value);
            self.note_events(None);
            let cell = self.model.new_cell(value);
            self.model.at(who).body.stack.insert(page, cell);
            self.touched.insert(page);
            return;
        }
        let pages = self.model.programs[&who].body.pages.iter();
        let mut pages: Vec<(u64, Page)> = pages.map(|(number, page)| (*number, *page)).collect();
        if dice[0] % 8 != 1 {
            pages.truncate(24);
        }
        let index = usize::from(dice[1]) + 256 * usize::from(dice[2] % 4);
        let Some(index) = index.checked_rem(pages.len()) else {
            return;
        };
        let (number, page) = pages[index];
        if page.share.is_some_and(|share| self.model.is_fading(share)) {
            return;
        }
        let address = number * PAGE_SIZE;
        self.touched.insert(number);
        if let Some(cell) = page.cell {
            assert!(self.world.get(who, address) == self.model.cells[cell]);
            if page.access == Access::ReadWrite {
                self.world.put(who, address, value);
                self.model.cells[cell] = value;
            } else {
                assert!(!self.world.subject.write(who, address, value));
            }
        } else if !self.is_scarce(1) && who != 1 {
            // The share has ended.
            let can_write = page.access == Access::ReadWrite && self.model.fits(who, 1);
            let goes_on = self.world.reach(who, address, Access::ReadWrite);
            assert_eq!(goes_on, can_write, "{who} at {address:#x}");
            if goes_on {
                assert!(self.world.subject.write(who, address, value));
                let cell = Some(self.model.new_cell(value));
                let late = Page {
                    cell,
                    is_late: true,
                    ..page
                };
                self.model.at(who).body.pages.insert(number, late);
            } else {
                self.model.end(who, [2 + 256 * 14, address, START]);
            }
        }
        self.note_events(None);
    }

    fn watch(&mut self, who: u8, dice: u8) {
        let who = self.asker(who);
        let other = self.any_number(dice);
        let creator = self.model.programs.get(&other).map(|other| other.creator);
        let of_client = creator.is_some_and(|creator| {
            let creator = self.model.programs.get(&creator);
            creator.is_some_and(|creator| creator.servers.contains(&who))
        });
        // Nobody can say when a client that ends stops being one.
        if of_client && !self.model.runs(creator.unwrap()) {
            return;
        }
        let is_new = self.model.life(other) == Some(Life::New);
        let is_there =
            self.model.is_partner(who, other) || (of_client && (is_new || self.model.runs(other)));
        let verdict = Verdict::new().fails_if(!is_there, Error::NotFound);
        if self.ask(who, watch(other), verdict).is_some() {
            self.model.at(who).watched.insert(other);
        }
    }

    fn next_gone(&mut self, who: u8) {
        let who = self.asker(who);
        let words = self.ask(who, Request::NextGone, Verdict::new()).unwrap();
        let program = self.model.at(who);
        if words[0] == 0 {
            let watched = program.watched.clone();
            for one in watched {
                let is_over = matches!(self.model.life(one), None | Some(Life::Ended));
                let is_hidden = self.model.hidden.contains_key(&one);
                assert!(!is_over || is_hidden, "{who} does not hear of {one}");
            }
        } else {
            assert!(
                program.watched.remove(&words[0]),
                "{who} hears of {}",
                words[0]
            );
            let memory = self.world.seen().memory;
            assert!(!memory.contains(&words[0]), "{} is not gone", words[0]);
        }
    }

    /// Compares what `init` can find out about every program, and who else can look.
    fn look(&mut self, who: u8) {
        let who = self.asker(who);
        let inspects = self.model.programs[&who].inspects;
        let verdict = Verdict::new().fails_if(!inspects, Error::NotAllowed);
        self.send(who, 0x2_0028, [0; 4], verdict);
        for (number, program) in self.model.programs.clone() {
            // The page says what holds before and after `become`, but not in the middle.
            if !matches!(program.life, Life::New | Life::Running) {
                continue;
            }
            let marked = self.world.send(1, 0x2_0033, [number, 0, 0, 0]).words[0];
            let creator = self.model.programs.get(&program.creator);
            let is_late = creator.is_some_and(|creator| creator.is_untrusted);
            // A New one gets the mark of its creator at its `begin` at the latest.
            if program.life != Life::New || !is_late {
                assert_eq!(marked == 1, program.is_untrusted, "{number}");
            }
            let words = self.world.send(1, 0x2_0027, [number, 0, 0, 0]).words;
            let expected = program.name.map_or([0; 4], |text| {
                let [first, second, third] = name(text).words();
                [first, second, third, 0]
            });
            assert_eq!(words, expected, "the name of {number}");
        }
    }

    /// Ends everything, and compares what is left with the start.
    fn finish(mut self, is_sudden: bool) {
        if !is_sudden {
            for child in self.model.children(1) {
                self.ask(1, stop(child), Verdict::new());
                self.model.end(child, [1, 0, 0]);
                self.follow();
            }
            self.settle();
            for ended in self.model.ended.clone() {
                let words = self.ask(1, wait_now(ended), Verdict::new()).unwrap();
                self.compare_result(ended, words);
                self.model.forget(ended);
                self.follow();
            }
            let mut first = CHOICE_START / PAGE_SIZE;
            while self.model.programs[&1]
                .body
                .pages
                .keys()
                .any(|page| *page >= first)
            {
                let words = [first * PAGE_SIZE, 256, 0, 0];
                self.send(1, 0x1_0011, words, Verdict::new());
                first += 256;
            }
            self.model.at(1).body.pages.clear();
            self.model.shares.clear();
            self.follow();
            assert_eq!(self.model.programs.len(), 1);
            assert_eq!(self.world.usage(1), (INIT_PAGES, 0));
            assert_eq!(self.world.seen().free, self.free, "RAM is lost");
            // Every place can be used again.
            while self.create(1, 80, 0, false).is_some() {
                self.follow();
            }
        }
        self.world.exit(1, 0);
        self.world.settle();
        let seen = self.world.seen();
        assert!(seen.memory.is_empty() && seen.threads.is_empty());
        assert_eq!(seen.free, self.world.computer.pages, "RAM is lost");
    }
}

fn is_handled_by_init(model: &Model, signal: u64) -> bool {
    let handled = model.programs[&1].handled;
    Signal::new(signal).is_none_or(|signal| signal.get() == 17 || handled.has(signal))
}

/// How often a test runs. `ROOT_CASES` can ask for more.
fn cases(default: u32) -> ProptestConfig {
    let wanted = std::env::var("ROOT_CASES").ok();
    let cases = wanted.and_then(|wanted| wanted.parse().ok());
    ProptestConfig {
        cases: cases.unwrap_or(default),
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

/// A computer with few places. A quarter of them have so little RAM that it runs out before the
/// limits do, and half of them can protect others from untrusted programs or have AVX-512.
fn few_places() -> impl Strategy<Value = Computer> {
    let numbers = (4_u64..13, 200_u64..700, 1500_u64..6000, any::<[bool; 4]>());
    numbers.prop_map(
        |(places, chunks, given, [avx512, protects, is_small, is_tiny])| {
            let is_scarce = is_small && is_tiny;
            let pages = if is_scarce { 4 * chunks } else { 6000 };
            Computer {
                avx512,
                protects,
                places,
                ..computer(pages, given)
            }
        },
    )
}

proptest! {
    #![proptest_config(cases(200))]

    #[test]
    fn copies_behave_like_the_model(
        steps in steps(1..120),
        computer in few_places(),
        start: [u8; 4],
        is_sudden in proptest::bool::weighted(0.2),
    ) {
        library::with(computer, |subject| {
            let mut run = Run::new(subject, computer);
            run.follow();
            if start[3] < 240 {
                run.prepare(start);
            }
            for step in &steps {
                run.go(step);
            }
            run.finish(is_sudden);
        });
    }
}
