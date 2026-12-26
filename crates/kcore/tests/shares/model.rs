//! The kernel as `docs/spec/processor-time.md` describes it, as simple as possible: a plain
//! list for each priority, and the rules as they stand on the page.
//!
//! **Where the page leaves something open,** the model asks [`Pick`]. [`Model::after`] returns
//! one model for every possible answer, and a kernel is right if it behaves like one of them.
//! Each of these places has a comment that starts with `OPEN`.
//!
//! **To test the tests,** [`Broken`] lists rules that a kernel could get wrong. A model with
//! one of them stands in for such a kernel, and the random sequences must notice it.

use std::collections::BTreeMap;

use crate::numbers::*;

/// Answers to the questions that the page leaves open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pick {
    /// The answers, each with the number of possible ones.
    script: Vec<(usize, usize)>,
    /// How many of them have been used.
    next: usize,
    /// If there are any, they answer what the script does not. Otherwise the answer is 0.
    dice: Option<Dice>,
}

impl Pick {
    /// Answers all questions with the first possibility.
    pub fn first() -> Self {
        Self::default()
    }

    /// Answers all questions by chance.
    pub fn random(dice: Dice) -> Self {
        Self {
            dice: Some(dice),
            ..Self::default()
        }
    }

    /// Returns a number below `count`.
    fn choose(&mut self, count: usize) -> usize {
        if count < 2 {
            return 0;
        }
        if self.next == self.script.len() {
            let answer = self.dice.as_mut().map_or(0, |dice| dice.index(count));
            self.script.push((answer, count));
        }
        self.next += 1;
        self.script[self.next - 1].0
    }

    /// Goes on to the next list of answers, as a counter does. Returns false after the last.
    fn advance(&mut self) -> bool {
        self.next = 0;
        while let Some((answer, count)) = self.script.pop() {
            if answer + 1 < count {
                self.script.push((answer + 1, count));
                return true;
            }
        }
        false
    }
}

/// A rule that a kernel gets wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    // Shares and periods.
    /// The priority decides before the share.
    PriorityComesFirst,
    /// A share keeps what it did not use before.
    UnusedTimeIsKept,
    /// The periods stand still while the processor sleeps.
    PeriodsSleep,
    /// Sleep is paid for by the Thread that runs next.
    SleepIsPaid,
    /// The new period begins before the time is taken.
    PeriodBeforeTime,
    /// The new period begins after the time is taken, but before the limits.
    PeriodBeforeLimits,
    /// A period that begins late counts from then on.
    PeriodsDrift,
    /// The part of the time that lies in the new period is taken from the new amount.
    TimeIsSplit,
    /// `time_used` leaves out spare time.
    SpareTimeIsNotCounted,
    /// `set_share` leaves the share with its Threads.
    UsersKeepTheShare,
    /// `set_share` does not start `time_used` afresh.
    UsedTimeStays,
    /// `set_share` gives the amount only from the next period on.
    AmountComesLater,
    /// A share with the amount 0 covers its Threads.
    ZeroCovers,
    /// `start` gives no share.
    StartGivesNothing,
    /// `start` gives the share of the client.
    StartGivesTheClients,
    /// `start` replaces a share.
    StartReplaces,
    /// `use_share` does not move a Ready Thread.
    UseShareKeepsPlace,
    /// `use_share` moves a server for which its client pays.
    UseShareMovesServers,
    /// `use_share` of a client counts for its server at once.
    UseShareChangesClients,
    /// Ready Threads that lose their share keep their places.
    LosersKeepPlace,

    // Turns.
    /// A Thread that is displaced goes to the back.
    DisplacedToTheBack,
    /// A Thread that is displaced gets a new turn.
    DisplacedGetsATurn,
    /// If its turn ends with its share, a Thread goes to the front.
    EndOfBothToTheFront,
    /// A Thread goes to the back when its share is used up.
    EndOfShareToTheBack,
    /// Only the end of a turn displaces a Thread whose share is used up.
    EndOfShareIsNotSeen,
    /// The start of a period displaces nobody.
    PeriodDisplacesNobody,

    // Requests.
    /// Nobody works on requests.
    ServersPay,
    /// The direct caller is always the client.
    CallerIsClient,
    /// A server that its client does not pay for hands on no client.
    OnlyPayersAreClients,
    /// Only 7 servers in a chain have the same client.
    ShortChain,
    /// 9 servers in a chain have the same client.
    LongChain,
    /// A fault is no request.
    FaultsAreFree,
    /// The client pays also if nothing is left of its share.
    EmptyShareIsCharged,
    /// `recv` does not end a request.
    RecvEndsNothing,
    /// `recv` ends a request although it fails.
    FailedRecvEnds,
    /// Stopping the caller does not end the request.
    StopEndsNothing,
    /// The end of the Reply or the Endpoint does not end the request.
    DeathEndsNothing,
    /// A server whose request ends keeps its place.
    EndKeepsPlace,
    /// The caller goes behind the server.
    CallerBehindServer,
    /// The servers further down keep the client that has its answer.
    OldClientStays,
    /// Only the next server gets the new client.
    OnlyOneGetsTheNewClient,
    /// The last server pays for itself after the client has changed.
    NewClientPaysLater,
    /// The last server keeps its place after the client has changed.
    NewClientKeepsPlace,
    /// Servers of a share that is used up keep their places.
    UsedUpKeepsPlace,
    /// Servers of a share that is used up get their places in the wrong order.
    UsedUpReversed,
    /// It is not decided again when a server stops waiting.
    WaitDecidesNothing,
    /// It is not decided again when the own share of a server is used up.
    OwnShareDecidesNothing,
    /// The client pays again as soon as a period begins.
    PeriodDecides,
    /// It is decided again only if the running server has used up its own share itself.
    OnlyOwnUseDecides,
    /// It is not decided again for a running server without a share.
    NoShareDecidesNothing,
    /// Everything is decided again for a server that was the client already.
    SameClientDecides,
    /// A client without a share stays the client of the servers further down.
    ClientWithoutShareStays,

    // More about shares and periods.
    /// An entry at the same time as the last one costs nothing.
    SameTimeIsFree,
    /// `time_used` counts between two steps of `set_share`.
    UnfinishedIsCounted,
    /// A server for which a client pays goes to the back when it loses its own share.
    PaidLosersMove,
    /// The same only if its client loses this share too.
    SameShareGoesToTheBack,
    /// Whoever gets the share between two steps of `set_share` keeps it.
    LateUsersKeepTheShare,

    // Many servers. See [`Broken::OF_MANY`].
    /// The first ones in a queue are moved first.
    FirstAreMovedFirst,
    /// Those with the lowest priority are moved first.
    LowestAreMovedFirst,
    /// All are moved in one entry.
    AllAreMoved,
    /// The steps of `set_share` move at most 64 servers too.
    StepsAreLimited,
}

impl Broken {
    /// Those that only a scene with more than 64 servers can show.
    pub const OF_MANY: [Self; 4] = [
        Self::FirstAreMovedFirst,
        Self::LowestAreMovedFirst,
        Self::AllAreMoved,
        Self::StepsAreLimited,
    ];

    /// All others.
    pub const ALL: [Self; 57] = [
        Self::PriorityComesFirst,
        Self::UnusedTimeIsKept,
        Self::PeriodsSleep,
        Self::SleepIsPaid,
        Self::PeriodBeforeTime,
        Self::PeriodBeforeLimits,
        Self::PeriodsDrift,
        Self::TimeIsSplit,
        Self::SpareTimeIsNotCounted,
        Self::UsersKeepTheShare,
        Self::UsedTimeStays,
        Self::AmountComesLater,
        Self::ZeroCovers,
        Self::StartGivesNothing,
        Self::StartGivesTheClients,
        Self::StartReplaces,
        Self::UseShareKeepsPlace,
        Self::UseShareMovesServers,
        Self::UseShareChangesClients,
        Self::LosersKeepPlace,
        Self::DisplacedToTheBack,
        Self::DisplacedGetsATurn,
        Self::EndOfBothToTheFront,
        Self::EndOfShareToTheBack,
        Self::EndOfShareIsNotSeen,
        Self::PeriodDisplacesNobody,
        Self::ServersPay,
        Self::CallerIsClient,
        Self::OnlyPayersAreClients,
        Self::ShortChain,
        Self::LongChain,
        Self::FaultsAreFree,
        Self::EmptyShareIsCharged,
        Self::RecvEndsNothing,
        Self::FailedRecvEnds,
        Self::StopEndsNothing,
        Self::DeathEndsNothing,
        Self::EndKeepsPlace,
        Self::CallerBehindServer,
        Self::OldClientStays,
        Self::OnlyOneGetsTheNewClient,
        Self::NewClientPaysLater,
        Self::NewClientKeepsPlace,
        Self::UsedUpKeepsPlace,
        Self::UsedUpReversed,
        Self::WaitDecidesNothing,
        Self::OwnShareDecidesNothing,
        Self::PeriodDecides,
        Self::OnlyOwnUseDecides,
        Self::NoShareDecidesNothing,
        Self::SameClientDecides,
        Self::ClientWithoutShareStays,
        Self::SameTimeIsFree,
        Self::UnfinishedIsCounted,
        Self::PaidLosersMove,
        Self::SameShareGoesToTheBack,
        Self::LateUsersKeepTheShare,
    ];
}

/// What the kernel keeps for a share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Share {
    /// In thousandths.
    amount: u64,
    /// In ticks, as all times here.
    left: u64,
    used: u64,
    /// How often `set_share` has finished.
    set: u32,
    /// A `set_share` has begun and is not finished.
    is_unfinished: bool,
}

/// A share that a Thread uses, or that pays for a request. It means nothing any more once the
/// share has been set again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Use {
    number: usize,
    set: u32,
}

/// The request on which a Thread works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Work {
    /// The Reply that is connected to the caller.
    reply: usize,
    client: usize,
    /// The share that the client used when this was decided.
    share: Option<Use>,
    /// The place in the chain of this client, from 1 on.
    place: u32,
    /// Whether the client pays, and not the server.
    client_pays: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Send,
    Call,
    Fault,
}

/// For what a Thread waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    /// That somebody receives its message.
    Pass {
        endpoint: usize,
        kind: Kind,
    },
    /// An answer to a message that came through this Endpoint.
    Answer {
        endpoint: usize,
        reply: usize,
        is_fault: bool,
    },
    Receive {
        endpoint: usize,
        reply: Option<usize>,
        bell: Option<usize>,
    },
    Signal {
        bell: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Stopped,
    Ready,
    Running,
    Waiting(Wait),
    /// Its last capability is gone.
    Dead,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Thread {
    state: State,
    priority: u64,
    /// What is left of its turn.
    turn: u64,
    share: Option<Use>,
    /// The share that a Ready Thread has lost, until a step of `set_share` moves the Thread.
    lost: Option<usize>,
    work: Option<Work>,
    registers: Registers,
    /// The words of the message about its fault.
    fault: [u64; 4],
    /// Where its faults go.
    handler: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Endpoint {
    is_dying: bool,
    /// Threads that all send, or all receive.
    queue: Vec<usize>,
    /// Those that wait for an answer.
    callers: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Bell {
    is_dying: bool,
    bits: u64,
    queue: Vec<usize>,
    receiver: Option<usize>,
}

/// A capability for Shares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    first: u64,
    count: u64,
    /// The slot from which it was made.
    parent: Option<u64>,
}

/// What a slot holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Nothing,
    Object(Object),
    Range(Range),
    /// Something that these tests only name by mistake.
    Other,
}

/// The state of the kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    broken: Option<Broken>,
    now: u64,
    /// When the current period has begun.
    period: u64,
    shares: Vec<Share>,
    threads: Vec<Thread>,
    /// The Ready Threads of each priority. The first one is next.
    queues: Vec<Vec<usize>>,
    current: Option<usize>,
    endpoints: Vec<Endpoint>,
    bells: Vec<Bell>,
    /// How many Replies the scene has.
    replies: usize,
    /// The slots of objects that have been emptied.
    empty: Vec<u64>,
    /// The capabilities for Shares, by their slots.
    ranges: BTreeMap<u64, Range>,
    /// How long the processor has slept, for a kernel that lets somebody pay for that.
    slept: u64,
    /// How many servers have been moved in this entry.
    moved: usize,
    pick: Pick,
}

fn place(number: u64) -> usize {
    usize::try_from(number).unwrap()
}

impl Model {
    /// The kernel when the first program has made all objects.
    pub fn new(scene: &Scene, broken: Option<Broken>) -> Self {
        let thread = |priority| Thread {
            state: State::Stopped,
            priority,
            turn: TURN,
            share: None,
            lost: None,
            work: None,
            registers: FORMAT.initial,
            fault: [0; 4],
            handler: None,
        };
        let mut threads = vec![thread(63)];
        threads[0].state = State::Running;
        threads.extend(scene.threads.iter().map(|priority| thread(*priority)));
        for (faulting, endpoint) in &scene.handlers {
            threads[*faulting].handler = Some(*endpoint);
        }
        let all = Range {
            first: 0,
            count: SHARE_COUNT,
            parent: None,
        };
        Self {
            broken,
            now: 0,
            period: 0,
            shares: vec![Share::default(); place(SHARE_COUNT)],
            threads,
            queues: vec![Vec::new(); 64],
            current: Some(0),
            endpoints: vec![Endpoint::default(); scene.endpoints],
            bells: vec![Bell::default(); scene.bells],
            replies: scene.replies,
            empty: Vec::new(),
            ranges: BTreeMap::from([(SHARES, all)]),
            slept: 0,
            moved: 0,
            pick: Pick::first(),
        }
    }

    /// Returns every state in which the kernel can be after this entry.
    pub fn after(&self, now: u64, cause: &Cause) -> Vec<Self> {
        let mut all = Vec::new();
        let mut pick = Pick::first();
        loop {
            let (mut next, used) = self.enter(now, cause, pick);
            next.pick = Pick::first();
            if !all.contains(&next) {
                all.push(next);
            }
            pick = used;
            if !pick.advance() {
                return all;
            }
        }
    }

    /// Returns the state after this entry with these answers, and the answers that were used.
    pub fn enter(&self, now: u64, cause: &Cause, pick: Pick) -> (Self, Pick) {
        let mut next = self.clone();
        next.pick = pick;
        next.moved = 0;
        next.look_at_the_time(now);
        match cause {
            Cause::Call(registers) => next.call(registers),
            Cause::Fault(words) => next.fault(*words),
            Cause::Interrupt => next.interrupt(),
            Cause::Timer => {}
            Cause::Sweep => next.sweep(),
        }
        next.schedule();
        let used = std::mem::take(&mut next.pick);
        (next, used)
    }

    /// Returns what programs and the timer see.
    pub fn seen(&self) -> Seen {
        let registers = |thread: usize| Box::new(self.threads[thread].registers);
        Seen {
            current: self.current,
            registers: self.current.map(registers),
            deadline: self.latest_look(),
        }
    }

    /// Reports whether a kernel in this state can look like this.
    pub fn allows(&self, seen: &Seen) -> bool {
        if seen.current != self.current {
            return false;
        }
        let Some(current) = self.current else {
            return seen.deadline.is_none();
        };
        let registers = &self.threads[current].registers;
        let actual = seen.registers.as_ref().unwrap();
        *registers == **actual && self.allows_deadline(seen.deadline)
    }

    /// "Sets the timer to the next moment at which something changes." So the deadline must
    /// be such a moment, and not after the first one that matters.
    fn allows_deadline(&self, deadline: Option<u64>) -> bool {
        let (Some(deadline), Some(latest)) = (deadline, self.latest_look()) else {
            return false;
        };
        let current = self.current.unwrap();
        let ends = [
            Some(self.now + self.threads[current].turn),
            self.payer(current)
                .map(|share| self.now + self.shares[share].left),
            Some(self.period + PERIOD),
        ];
        let is_soon = self.has_unmoved() && deadline <= self.now + LOOK;
        self.now < deadline && deadline <= latest && (ends.contains(&Some(deadline)) || is_soon)
    }

    // Time.

    fn is(&self, rule: Broken) -> bool {
        self.broken == Some(rule)
    }

    /// Returns the number of a share, unless it has been set again.
    fn valid(&self, used: Option<Use>) -> Option<usize> {
        let used = used.filter(|used| self.shares[used.number].set == used.set)?;
        Some(used.number)
    }

    /// Returns the share that stands for a Thread: "its own share, or that of a client if the
    /// Thread works on a request".
    fn payer(&self, thread: usize) -> Option<usize> {
        let thread = &self.threads[thread];
        match thread.work {
            Some(work) if work.client_pays => self.valid(work.share),
            _ => self.valid(thread.share),
        }
    }

    fn has_time(&self, share: Option<usize>) -> bool {
        share.is_some_and(|share| {
            let is_zero = self.shares[share].amount == 0;
            self.shares[share].left > 0 || (is_zero && self.is(Broken::ZeroCovers))
        })
    }

    /// "A Thread is covered if the share that stands for it has time left."
    fn is_covered(&self, thread: usize) -> bool {
        self.has_time(self.payer(thread))
    }

    /// "It first takes the time that has passed, then looks at the limits, and only then
    /// begins a new period."
    fn look_at_the_time(&mut self, now: u64) {
        let start = self.period;
        if self.is(Broken::PeriodsSleep) && self.current.is_none() {
            // The period ends later by as much as the processor has slept.
            self.period += now - self.now;
        }
        if self.is(Broken::PeriodBeforeTime) {
            self.begin_period(now);
        }
        let boundary = start + PERIOD;
        if self.is(Broken::TimeIsSplit) && self.now < boundary && boundary < now {
            self.take_time(boundary);
            self.begin_period(boundary);
        }
        self.take_time(now);
        self.begin_period(now);
    }

    fn begin_period(&mut self, now: u64) {
        if now < self.period + PERIOD {
            return;
        }
        self.period = if self.is(Broken::PeriodsDrift) {
            now
        } else {
            now - (now - self.period) % PERIOD
        };
        let is_kept = self.is(Broken::UnusedTimeIsKept);
        for share in &mut self.shares {
            let kept = if is_kept { share.left } else { 0 };
            share.left = share.amount * PART + kept;
        }
        if self.is(Broken::PeriodDecides) {
            for thread in 0..self.threads.len() {
                self.decide(thread);
            }
        }
    }

    /// Takes the time that has passed from the turn of the current Thread and from the share
    /// that stands for it, and then looks at the limits.
    fn take_time(&mut self, now: u64) {
        // "But at least one tick of its clock."
        let least = u64::from(!self.is(Broken::SameTimeIsFree));
        let passed = (now - self.now).max(least);
        self.now = now;
        let Some(current) = self.current else {
            // "Nobody pays while the processor sleeps."
            if self.is(Broken::SleepIsPaid) {
                self.slept += passed;
            }
            return;
        };
        let turn = &mut self.threads[current].turn;
        *turn = turn.saturating_sub(passed);
        let payer = self.payer(current);
        let was_covered = self.is_covered(current);
        if let Some(payer) = payer {
            // "It counts spare time too."
            // "Between two steps, `time_used` returns 0."
            let is_between =
                self.shares[payer].is_unfinished && !self.is(Broken::UnfinishedIsCounted);
            if !is_between && (was_covered || !self.is(Broken::SpareTimeIsNotCounted)) {
                self.shares[payer].used += passed;
            }
            let left = &mut self.shares[payer].left;
            *left = left.saturating_sub(passed);
        }
        if self.is(Broken::PeriodBeforeLimits) {
            self.begin_period(now);
        }
        let is_used_up = was_covered && !self.is_covered(current);
        self.move_servers();
        let thread = &self.threads[current];
        let own = self.valid(thread.share);
        // "It is also decided again whenever the kernel is entered and finds that a running
        // server pays for itself, but has no share or one with nothing left."
        let is_decided = !self.has_time(own)
            && thread.work.is_some_and(|work| !work.client_pays)
            && match self.broken {
                Some(Broken::OwnShareDecidesNothing) => false,
                Some(Broken::OnlyOwnUseDecides) => own.is_none() || (is_used_up && payer == own),
                Some(Broken::NoShareDecidesNothing) => own.is_some(),
                _ => true,
            };
        if is_decided {
            self.decide(current);
        }
    }

    /// Reports whether a server must pay for itself because nothing is left of the share of
    /// its client.
    fn must_move(&self, thread: usize) -> bool {
        let work = self.threads[thread].work;
        !self.is(Broken::EmptyShareIsCharged)
            && work.is_some_and(|work| work.client_pays && !self.has_time(self.valid(work.share)))
    }

    fn has_unmoved(&self) -> bool {
        self.queues.iter().flatten().any(|t| self.must_move(*t))
    }

    /// "If the client's share is used up, every server for which it pays at that moment and
    /// that is Running or Ready pays for itself from then on. The Ready ones go to the front of
    /// their queues, in the order that they had. The kernel moves 64 of them each time it is
    /// entered, or all if there are fewer. It begins with the highest priority, and there with
    /// the last one in the queue."
    fn move_servers(&mut self) {
        if let Some(current) = self.current
            && self.must_move(current)
        {
            self.pay_for_itself(current);
        }
        for step in 0..64 {
            let is_upward = self.is(Broken::LowestAreMovedFirst);
            let priority = if is_upward { step } else { 63 - step };
            let queue = self.queues[priority].iter().copied();
            let mut moving: Vec<usize> = queue.filter(|t| self.must_move(*t)).collect();
            let most = if self.is(Broken::AllAreMoved) {
                usize::MAX
            } else {
                MOST_MOVED - self.moved
            };
            if self.is(Broken::FirstAreMovedFirst) {
                moving.truncate(most);
            } else {
                moving.drain(..moving.len().saturating_sub(most));
            }
            self.moved += moving.len();
            for server in &moving {
                self.pay_for_itself(*server);
            }
            if self.is(Broken::UsedUpKeepsPlace) {
                continue;
            }
            if !self.is(Broken::UsedUpReversed) {
                moving.reverse();
            }
            for server in moving {
                self.move_to_front(server);
            }
        }
    }

    fn pay_for_itself(&mut self, server: usize) {
        if let Some(work) = &mut self.threads[server].work {
            work.client_pays = false;
        }
    }

    // Who runs.

    fn leave_queue(&mut self, thread: usize) {
        for queue in &mut self.queues {
            queue.retain(|other| *other != thread);
        }
        self.threads[thread].lost = None;
    }

    fn move_to_front(&mut self, thread: usize) {
        self.leave_queue(thread);
        self.threads[thread].state = State::Ready;
        self.queues[place(self.threads[thread].priority)].insert(0, thread);
    }

    fn move_to_back(&mut self, thread: usize) {
        self.leave_queue(thread);
        self.threads[thread].state = State::Ready;
        self.queues[place(self.threads[thread].priority)].push(thread);
    }

    /// "A covered Thread is better than one that is not. If both are covered, or neither is,
    /// the one with the higher priority is better."
    fn rank(&self, thread: usize) -> (bool, u64, bool) {
        let priority = self.threads[thread].priority;
        let is_covered = self.is_covered(thread);
        if self.is(Broken::PriorityComesFirst) {
            (false, priority, is_covered)
        } else {
            (is_covered, priority, false)
        }
    }

    /// Returns the best Ready Thread, and among equal ones the first.
    fn best(&self) -> Option<usize> {
        let ready = self.queues.iter().flatten().copied();
        // `max_by_key` returns the last of several equal ones.
        ready.rev().max_by_key(|thread| self.rank(*thread))
    }

    fn schedule(&mut self) {
        let best = self.best();
        if let Some(current) = self.current {
            let is_better = best.is_some_and(|best| {
                let (best, own) = (self.rank(best), self.rank(current));
                let ignores_shares = self.is(Broken::EndOfShareIsNotSeen);
                let was_covered = self.valid(self.threads[current].share).is_some();
                if ignores_shares && was_covered && !own.0 {
                    best > (true, own.1, own.2)
                } else if self.is(Broken::PeriodDisplacesNobody) && self.now == self.period {
                    false
                } else {
                    best > own
                }
            });
            let is_covered = self.is_covered(current);
            let has_ended = self.threads[current].turn == 0;
            if has_ended {
                self.threads[current].turn = TURN;
                let ends_both = is_better && !is_covered && self.payer(current).is_some();
                if self.is(Broken::EndOfBothToTheFront) && ends_both {
                    self.move_to_front(current);
                } else {
                    self.move_to_back(current);
                }
            } else if is_better {
                if self.is(Broken::DisplacedGetsATurn) {
                    self.threads[current].turn = TURN;
                }
                let used_up = self.is(Broken::EndOfShareToTheBack)
                    && !is_covered
                    && self.payer(current).is_some();
                if self.is(Broken::DisplacedToTheBack) || used_up {
                    self.move_to_back(current);
                } else {
                    self.move_to_front(current);
                }
            } else {
                return;
            }
        }
        self.current = self.best();
        if let Some(next) = self.current {
            self.leave_queue(next);
            self.threads[next].state = State::Running;
            let slept = std::mem::take(&mut self.slept);
            if let Some(payer) = self.payer(next).filter(|_| slept > 0) {
                self.shares[payer].used += slept;
                self.shares[payer].left = self.shares[payer].left.saturating_sub(slept);
            }
        }
    }

    /// Returns the first moment after now at which the kernel must do something.
    fn latest_look(&self) -> Option<u64> {
        let current = self.current?;
        let mut latest = self.now + self.threads[current].turn;
        let payer = self.payer(current);
        if self.is_covered(current) {
            latest = latest.min(self.now + self.shares[payer?].left.max(1));
        }
        if self.has_unmoved() {
            latest = latest.min(self.now + LOOK);
        }
        // Does it matter when the next period begins?
        let is_full = |share: usize| self.shares[share].left == self.shares[share].amount * PART;
        let gets_time = |thread| {
            let share = self.payer(thread);
            share.is_some_and(|share| self.shares[share].amount > 0)
        };
        let later = |thread: usize| (gets_time(thread), self.threads[thread].priority);
        let mut ready = self.queues.iter().flatten();
        if payer.is_some_and(|payer| !is_full(payer))
            || ready.any(|thread| later(*thread) > later(current))
        {
            latest = latest.min(self.period + PERIOD);
        }
        Some(latest)
    }

    // Requests.

    /// Returns a share that a Thread uses, if it still means something.
    fn usable(&self, used: Option<Use>) -> Option<Use> {
        used.filter(|_| self.valid(used).is_some())
    }

    /// "The client pays if its share has time left at that moment, and otherwise the server
    /// pays for itself."
    fn decide(&mut self, server: usize) {
        let Some(work) = self.threads[server].work else {
            return;
        };
        let share = self.valid(work.share);
        let pays =
            self.has_time(share) || (self.is(Broken::EmptyShareIsCharged) && share.is_some());
        self.threads[server].work = Some(Work {
            client_pays: pays,
            ..work
        });
    }

    /// Rule 1: a Thread receives a message from a `call`.
    fn begin_request(&mut self, server: usize, caller: usize, reply: usize) {
        if self.is(Broken::ServersPay) {
            return;
        }
        let longest = match self.broken {
            Some(Broken::ShortChain) => LONGEST_CHAIN - 1,
            Some(Broken::LongChain) => LONGEST_CHAIN + 1,
            _ => LONGEST_CHAIN,
        };
        let of_caller = self.threads[caller].work.filter(|work| {
            work.place < longest
                && !self.is(Broken::CallerIsClient)
                && (work.client_pays || !self.is(Broken::OnlyPayersAreClients))
        });
        // "The caller is the client, with its own share, if it works on no request, if no share
        // was noted because that client used none, or if the noted share has lost its users."
        let shared = of_caller.filter(|work| match work.share {
            Some(_) => self.usable(work.share).is_some(),
            None => self.is(Broken::ClientWithoutShareStays),
        });
        let (client, share, place) = match shared {
            Some(work) => (work.client, work.share, work.place + 1),
            None => (caller, self.usable(self.threads[caller].share), 1),
        };
        self.threads[server].work = Some(Work {
            reply,
            client,
            share,
            place,
            client_pays: false,
        });
        self.decide(server);
    }

    /// Returns the Thread that works on the request of this Reply.
    fn server_of(&self, reply: usize) -> Option<usize> {
        let works = |thread: &Thread| thread.work.is_some_and(|work| work.reply == reply);
        self.threads.iter().position(works)
    }

    /// Rule 2: the caller that is connected to this Reply stops waiting.
    fn end_request(&mut self, reply: usize) {
        let Some(server) = self.server_of(reply) else {
            return;
        };
        let Some(ended) = self.threads[server].work.take() else {
            return;
        };
        match self.threads[server].state {
            State::Ready if !self.is(Broken::EndKeepsPlace) => self.move_to_front(server),
            State::Waiting(Wait::Answer { reply, .. }) => self.change_client(server, reply, ended),
            _ => {}
        }
    }

    /// "If the server itself waits for the answer of another one then, it is the client from
    /// now on: for that one, and for all further down that had the same client."
    fn change_client(&mut self, client: usize, first: usize, ended: Work) {
        if self.is(Broken::OldClientStays) {
            return;
        }
        let Some(work) = self
            .server_of(first)
            .and_then(|next| self.threads[next].work)
        else {
            return;
        };
        let (old, before) = if work.client == client {
            // "Where it was the client already, nothing changes."
            if !self.is(Broken::SameClientDecides) {
                return;
            }
            (client, 0)
        } else {
            (ended.client, ended.place)
        };
        let share = self.usable(self.threads[client].share);
        let mut next = self.server_of(first);
        let mut last = None;
        let mut place = 1;
        while let Some(server) = next {
            let work = self.threads[server].work.unwrap();
            if work.client != old || work.place != before + place {
                break;
            }
            self.threads[server].work = Some(Work {
                client,
                share,
                place,
                ..work
            });
            place += 1;
            last = Some(server);
            next = match self.threads[server].state {
                State::Waiting(Wait::Answer { reply, .. }) => self.server_of(reply),
                _ => None,
            };
            if self.is(Broken::OnlyOneGetsTheNewClient) {
                break;
            }
        }
        // "The last one of them can be Running or Ready. Then it is decided at once who pays
        // for it, and a Ready one goes to the front of its queue."
        let Some(last) = last else { return };
        if !matches!(self.threads[last].state, State::Ready | State::Running) {
            return;
        }
        if self.is(Broken::NewClientPaysLater) {
            self.pay_for_itself(last);
        } else {
            self.decide(last);
        }
        if self.threads[last].state == State::Ready && !self.is(Broken::NewClientKeepsPlace) {
            self.move_to_front(last);
        }
    }

    // Waiting.

    /// The current Thread waits.
    fn wait_for(&mut self, thread: usize, wait: Wait) {
        self.threads[thread].state = State::Waiting(wait);
        if self.current == Some(thread) {
            self.current = None;
        }
    }

    /// A Thread stops waiting. "It goes to the front of its queue and keeps the rest of its
    /// turn. If nothing is left of it, the Thread goes to the back with a new turn." The
    /// Running Thread goes on.
    fn go_on(&mut self, thread: usize) {
        if self.threads[thread].state == State::Running {
            return;
        }
        if !self.is(Broken::WaitDecidesNothing) {
            self.decide(thread);
        }
        if self.threads[thread].turn == 0 {
            self.threads[thread].turn = TURN;
            self.move_to_back(thread);
        } else {
            self.move_to_front(thread);
        }
    }

    /// Puts a message, an answer or a signal into the registers of a Thread.
    fn arrive(&mut self, thread: usize, badge: u64, label: u64, words: [u64; 4], what: u64) {
        let registers = &mut self.threads[thread].registers;
        registers[FORMAT.number] = 0;
        registers[FORMAT.badge] = badge;
        registers[FORMAT.label] = label;
        for (at, word) in FORMAT.words.into_iter().zip(words) {
            registers[at] = word;
        }
        registers[FORMAT.capability] = 0;
        registers[FORMAT.arrived] = what;
    }

    fn set_result(&mut self, thread: usize, result: u64) {
        self.threads[thread].registers[FORMAT.number] = result;
    }

    /// Passes a message from one Thread to another. One of them is Running.
    fn pass(
        &mut self,
        sender: usize,
        receiver: usize,
        endpoint: usize,
        kind: Kind,
        reply: Option<usize>,
    ) {
        let registers = self.threads[sender].registers;
        let (label, words, what) = if kind == Kind::Fault {
            (FAULT, self.threads[sender].fault, 0)
        } else {
            let words = FORMAT.words.map(|at| registers[at]);
            let target = self.threads[receiver].registers[FORMAT.target];
            let what = self.pass_capability(registers[FORMAT.capability], target);
            (registers[FORMAT.label], words, what)
        };
        self.arrive(receiver, 0, label, words, what);
        match (kind, reply) {
            (Kind::Send, _) => {
                self.set_result(sender, 0);
                self.go_on(sender);
            }
            (_, Some(reply)) => {
                let is_fault = kind == Kind::Fault;
                self.wait_for(
                    sender,
                    Wait::Answer {
                        endpoint,
                        reply,
                        is_fault,
                    },
                );
                self.endpoints[endpoint].callers.push(sender);
                if !is_fault || !self.is(Broken::FaultsAreFree) {
                    self.begin_request(receiver, sender, reply);
                }
            }
            // "The caller gets `NoReply` at once. So there is no request."
            (Kind::Call, None) => {
                self.set_result(sender, NO_REPLY);
                self.go_on(sender);
            }
            (Kind::Fault, None) => self.halt(sender),
        }
        self.go_on(receiver);
    }

    /// Copies a capability for Shares to the receiver. Returns what `r15` says.
    fn pass_capability(&mut self, source: u64, target: u64) -> u64 {
        match (self.held(source), self.held(target)) {
            (Held::Range(range), Held::Nothing) if (1..=LAST).contains(&target) => {
                let parent = Some(source);
                self.ranges.insert(target, Range { parent, ..range });
                1
            }
            _ => 0,
        }
    }

    /// Takes a Thread out of the place where it waits.
    fn leave_wait(&mut self, thread: usize, wait: Wait) {
        let others = |waiting: &mut Vec<usize>| waiting.retain(|other| *other != thread);
        match wait {
            Wait::Pass { endpoint, .. } => others(&mut self.endpoints[endpoint].queue),
            Wait::Answer { endpoint, .. } => others(&mut self.endpoints[endpoint].callers),
            Wait::Receive { endpoint, bell, .. } => {
                others(&mut self.endpoints[endpoint].queue);
                if let Some(bell) = bell {
                    self.bells[bell].receiver = None;
                }
            }
            Wait::Signal { bell } => others(&mut self.bells[bell].queue),
        }
    }

    /// Ends a wait early, as the table under "When waiting ends early" says. Returns whether
    /// the Thread goes on: one that waits because of a fault does not. A kernel that gets the
    /// rule `wrong` forgets the request.
    fn cancel(&mut self, thread: usize, wait: Wait, wrong: Broken) -> bool {
        self.leave_wait(thread, wait);
        match wait {
            Wait::Answer {
                reply, is_fault, ..
            } => {
                if !self.is(wrong) {
                    self.end_request(reply);
                }
                if !is_fault {
                    self.set_result(thread, NO_REPLY);
                }
                !is_fault
            }
            Wait::Pass {
                kind: Kind::Fault, ..
            } => false,
            _ => {
                self.set_result(thread, CANCELLED);
                true
            }
        }
    }

    /// Makes a Thread Stopped that is in no queue and waits for nothing. "A Stopped or dying
    /// Thread, and one that waits to receive, works on no request."
    fn halt(&mut self, thread: usize) {
        self.leave_queue(thread);
        self.threads[thread].state = State::Stopped;
        self.threads[thread].work = None;
        if self.current == Some(thread) {
            self.current = None;
        }
    }

    fn stop(&mut self, thread: usize) {
        if let State::Waiting(wait) = self.threads[thread].state {
            self.cancel(thread, wait, Broken::StopEndsNothing);
        }
        self.halt(thread);
    }

    /// Returns the Thread that waits for the answer of a Reply.
    fn caller_of(&self, reply: usize) -> Option<usize> {
        self.threads.iter().position(|thread| {
            matches!(thread.state, State::Waiting(Wait::Answer { reply: own, .. }) if own == reply)
        })
    }

    /// Returns the Thread that waits to receive with a Reply.
    fn receiver_with(&self, wanted: usize) -> Option<usize> {
        self.threads.iter().position(|thread| {
            matches!(thread.state, State::Waiting(Wait::Receive { reply, .. }) if reply == Some(wanted))
        })
    }

    /// Answers a caller with the message in the registers of `sender`.
    fn answer(&mut self, sender: usize, caller: usize) {
        let State::Waiting(wait) = self.threads[caller].state else {
            return;
        };
        let Wait::Answer {
            reply, is_fault, ..
        } = wait
        else {
            return;
        };
        self.leave_wait(caller, wait);
        let registers = self.threads[sender].registers;
        let label = registers[FORMAT.label];
        // "If the caller is woken too, it goes in front of the server."
        if !self.is(Broken::CallerBehindServer) {
            self.end_request(reply);
        }
        if !is_fault {
            let target = self.threads[caller].registers[FORMAT.target];
            let what = self.pass_capability(registers[FORMAT.capability], target);
            let words = FORMAT.words.map(|at| registers[at]);
            self.arrive(caller, 0, label, words, what);
        }
        if is_fault && label != 0 {
            self.halt(caller);
        } else {
            self.go_on(caller);
        }
        self.end_request(reply);
    }

    // Slots.

    fn held(&self, slot: u64) -> Held {
        if let Some(range) = self.ranges.get(&slot) {
            return Held::Range(*range);
        }
        if (SPARE..SPARE + 10).contains(&slot) || slot == 0 || slot == SHARES {
            return Held::Nothing;
        }
        match Object::in_slot(slot) {
            Some(_) if self.empty.contains(&slot) => Held::Nothing,
            Some(object) if !self.exists(object) => Held::Nothing,
            Some(object) => Held::Object(object),
            None => Held::Other,
        }
    }

    fn exists(&self, object: Object) -> bool {
        match object {
            Object::Thread(number) => number < self.threads.len(),
            Object::Endpoint(number) => number < self.endpoints.len(),
            Object::Reply(number) => number < self.replies,
            Object::Bell(number) => number < self.bells.len(),
        }
    }

    /// Finds the slot with this name.
    fn find(&self, name: u64) -> Result<u64, u64> {
        let (table, index) = (name >> 32, name & 0xffff_ffff);
        if table > LAST {
            return Err(INVALID_SLOT);
        }
        // The value 0 means the caller's own table, which `TABLE` names too.
        if table > TABLE {
            return Err(match self.held(table) {
                Held::Nothing => EMPTY_SLOT,
                _ => WRONG_KIND,
            });
        }
        if index == 0 || index > LAST {
            return Err(INVALID_SLOT);
        }
        Ok(index)
    }

    fn object(&self, slot: u64) -> Result<Object, u64> {
        match self.held(slot) {
            Held::Object(object) => Ok(object),
            Held::Nothing => Err(EMPTY_SLOT),
            _ => Err(WRONG_KIND),
        }
    }

    fn thread(&self, slot: u64) -> Result<usize, u64> {
        match self.object(slot)? {
            Object::Thread(thread) => Ok(thread),
            _ => Err(WRONG_KIND),
        }
    }

    fn endpoint(&self, slot: u64) -> Result<usize, u64> {
        match self.object(slot)? {
            Object::Endpoint(endpoint) => Ok(endpoint),
            _ => Err(WRONG_KIND),
        }
    }

    fn reply_in(&self, slot: u64) -> Result<usize, u64> {
        match self.object(slot)? {
            Object::Reply(reply) => Ok(reply),
            _ => Err(WRONG_KIND),
        }
    }

    fn bell(&self, slot: u64) -> Result<usize, u64> {
        match self.object(slot)? {
            Object::Bell(bell) => Ok(bell),
            _ => Err(WRONG_KIND),
        }
    }

    /// Returns the share with this number, if the slot allows it.
    fn share(&self, slot: u64, number: u64) -> Result<usize, u64> {
        match self.held(slot) {
            Held::Range(range) if range.has(number, 1) => Ok(place(number)),
            Held::Range(_) => Err(OUT_OF_RANGE),
            Held::Nothing => Err(EMPTY_SLOT),
            _ => Err(WRONG_KIND),
        }
    }

    // Calls.

    fn call(&mut self, registers: &Registers) {
        let Some(caller) = self.current else { return };
        self.threads[caller].registers = *registers;
        self.set_result(caller, 0);
        let result = self.carry_out(caller, registers);
        if let Err(error) = result {
            self.set_result(caller, error);
        }
    }

    fn carry_out(&mut self, caller: usize, registers: &Registers) -> Result<(), u64> {
        let [one, two, three, four, _] = FORMAT.arguments.map(|at| registers[at]);
        let number = registers[FORMAT.number];
        match number {
            COPY => {
                let (source, target) = (self.find(one)?, self.find(two)?);
                self.copy(source, target, four)
            }
            MOVE => {
                let (source, target) = (self.find(one)?, self.find(two)?);
                self.move_range(source, target)
            }
            DELETE => {
                let slot = self.find(one)?;
                self.delete(slot);
                Ok(())
            }
            REVOKE => {
                let slot = self.find(one)?;
                self.revoke(slot)?;
                self.end_run(caller, registers);
                Ok(())
            }
            SET_PRIORITY => {
                if two > self.threads[caller].priority {
                    return Err(INVALID_PRIORITY);
                }
                let thread = self.thread(self.find(one)?)?;
                self.threads[thread].priority = two;
                if self.threads[thread].state == State::Ready {
                    self.move_to_back(thread);
                }
                Ok(())
            }
            START => {
                let thread = self.thread(self.find(one)?)?;
                self.start(caller, thread);
                Ok(())
            }
            STOP => {
                let thread = self.thread(self.find(one)?)?;
                self.stop(thread);
                Ok(())
            }
            YIELD => {
                self.threads[caller].turn = TURN;
                self.current = None;
                self.move_to_back(caller);
                Ok(())
            }
            SEND..=REPLY_RECV => self.pass_message(caller, registers),
            SIGNAL => {
                let bell = self.bell(self.find(one)?)?;
                self.signal(bell);
                Ok(())
            }
            WAIT => {
                let bell = self.bell(self.find(one)?)?;
                self.wait(caller, bell)
            }
            NARROW => {
                if four == 0 {
                    return Err(INVALID_COUNT);
                }
                let (source, target) = (self.find(one)?, self.find(two)?);
                self.narrow(source, target, three, four)
            }
            SET_SHARE => {
                if three > MOST_AMOUNT {
                    return Err(INVALID_AMOUNT);
                }
                let share = self.share(self.find(one)?, two)?;
                self.set_share(caller, registers, share, three);
                Ok(())
            }
            USE_SHARE => {
                let (thread, shares) = (self.find(one)?, self.find(two)?);
                let thread = self.thread(thread)?;
                let share = self.share(shares, three)?;
                self.use_share(thread, share);
                Ok(())
            }
            TIME_USED => {
                let share = self.share(self.find(one)?, two)?;
                self.threads[caller].registers[FORMAT.badge] = self.shares[share].used * TICK;
                Ok(())
            }
            _ => panic!("the model does not know the call {number}"),
        }
    }

    /// A long call has done its work, and may need another run all the same.
    fn end_run(&mut self, caller: usize, registers: &Registers) {
        // OPEN: how much a long call does in one run.
        if self.pick.choose(2) == 1 {
            self.repeat(caller, registers);
        }
    }

    /// "The kernel returns to the program at the `syscall` instruction itself."
    fn repeat(&mut self, caller: usize, registers: &Registers) {
        self.threads[caller].registers = *registers;
        self.threads[caller].registers[FORMAT.instruction] -= FORMAT.call_length;
    }

    fn start(&mut self, caller: usize, thread: usize) {
        if self.threads[thread].state != State::Stopped {
            return;
        }
        let has_share = self.valid(self.threads[thread].share).is_some();
        if (!has_share && !self.is(Broken::StartGivesNothing)) || self.is(Broken::StartReplaces) {
            let of_client = self.threads[caller].work.and_then(|work| work.share);
            let given = match of_client {
                Some(share) if self.is(Broken::StartGivesTheClients) => Some(share),
                _ => self.threads[caller].share,
            };
            self.threads[thread].share = self.usable(given);
        }
        self.threads[thread].turn = TURN;
        self.move_to_back(thread);
    }

    fn use_share(&mut self, thread: usize, share: usize) {
        let new = Use {
            number: share,
            set: self.shares[share].set,
        };
        self.threads[thread].share = Some(new);
        if self.is(Broken::UseShareChangesClients) {
            for server in &mut self.threads {
                if let Some(work) = &mut server.work
                    && work.client == thread
                {
                    work.share = Some(new);
                }
            }
        }
        let work = self.threads[thread].work;
        let client_pays = work.is_some_and(|work| work.client_pays);
        let stays = client_pays && !self.is(Broken::UseShareMovesServers);
        if self.threads[thread].state == State::Ready
            && !stays
            && !self.is(Broken::UseShareKeepsPlace)
        {
            self.move_to_back(thread);
        }
    }

    /// One run of `set_share`. "All Threads that used it have lost it" from the first step on,
    /// and one "that gets the share between two steps loses it again" with the next one.
    fn set_share(&mut self, caller: usize, registers: &Registers, share: usize, amount: u64) {
        let is_again = self.shares[share].is_unfinished;
        let pays = |model: &Self, thread: usize| {
            let work = model.threads[thread].work.filter(|work| work.client_pays);
            let used = work.and_then(|work| work.share);
            used.is_some_and(|used| used.number == share)
        };
        for thread in self.queues.concat() {
            let work = self.threads[thread].work;
            let goes = if pays(self, thread) {
                // "These go to the front, also if they lose the share themselves."
                self.is(Broken::SameShareGoesToTheBack)
            } else {
                // "Unless a client pays for them."
                !work.is_some_and(|work| work.client_pays) || self.is(Broken::PaidLosersMove)
            };
            if goes && self.valid(self.threads[thread].share) == Some(share) {
                self.threads[thread].lost = Some(share);
            }
        }
        let keeps = self.is(Broken::UsersKeepTheShare)
            || is_again && self.is(Broken::LateUsersKeepTheShare);
        let counts =
            self.is(Broken::UsedTimeStays) || is_again && self.is(Broken::UnfinishedIsCounted);
        // "From its first step on, the share has the amount 0."
        self.shares[share] = Share {
            used: if counts { self.shares[share].used } else { 0 },
            set: self.shares[share].set + u32::from(!keeps),
            is_unfinished: true,
            ..Share::default()
        };
        if let Some(current) = self.current
            && pays(self, current)
        {
            self.pay_for_itself(current);
        }
        // OPEN: how much a long call does in one run, so how many Threads it has moved.
        let is_finished = self.pick.choose(2) == 0;
        let are_all_moved =
            self.move_paid_servers(is_finished, pays) && self.move_losers(is_finished, share);
        if !(are_all_moved && is_finished) {
            return self.repeat(caller, registers);
        }
        let is_late = self.is(Broken::AmountComesLater);
        let stays = self.is(Broken::UsedTimeStays);
        self.shares[share] = Share {
            amount,
            left: if is_late { 0 } else { amount * PART },
            used: if stays { self.shares[share].used } else { 0 },
            set: self.shares[share].set,
            is_unfinished: false,
        };
    }

    /// "The steps of the call move them, before the others." Moves all servers for which the
    /// share of a `set_share` has paid, or any number of them. Returns whether none is left.
    fn move_paid_servers(&mut self, all: bool, pays: impl Fn(&Self, usize) -> bool) -> bool {
        let mut servers: Vec<usize> = Vec::new();
        for queue in self.queues.iter().rev() {
            // The last one goes to the front first, so all keep their order.
            servers.extend(queue.iter().rev().filter(|thread| pays(self, **thread)));
        }
        let count = servers.len();
        if self.is(Broken::StepsAreLimited) {
            servers.truncate(MOST_MOVED);
        } else if !all {
            servers.truncate(self.pick.choose(count + 1));
        }
        let moved = servers.len();
        for server in servers {
            self.pay_for_itself(server);
            let lost = self.threads[server].lost;
            if !self.is(Broken::UsedUpKeepsPlace) {
                self.move_to_front(server);
            }
            // Only a broken rule moves it once more.
            self.threads[server].lost = lost;
        }
        moved == count || self.is(Broken::StepsAreLimited)
    }

    /// "Ready Threads that lose the share go to the back of their queues, in the order that
    /// they had." Moves all, or any number of them. Returns whether none is left.
    fn move_losers(&mut self, all: bool, share: usize) -> bool {
        let mut is_done = true;
        for mut queue in self.queues.clone() {
            queue.retain(|thread| self.threads[*thread].lost == Some(share));
            if !all {
                let moved = self.pick.choose(queue.len() + 1);
                is_done &= moved == queue.len();
                queue.truncate(moved);
            }
            for thread in queue {
                if self.is(Broken::LosersKeepPlace) {
                    self.threads[thread].lost = None;
                } else {
                    self.move_to_back(thread);
                }
            }
        }
        is_done
    }

    // Messages and signals.

    fn pass_message(&mut self, caller: usize, registers: &Registers) -> Result<(), u64> {
        let first = self.find(registers[FORMAT.arguments[0]])?;
        let find_unless_0 = |at: usize| match registers[at] {
            0 => Ok(None),
            name => self.find(name).map(Some),
        };
        match registers[FORMAT.number] {
            SEND | CALL => {
                find_unless_0(FORMAT.capability)?;
                let kind = if registers[FORMAT.number] == SEND {
                    Kind::Send
                } else {
                    Kind::Call
                };
                let endpoint = self.endpoint(first)?;
                self.check_capability(registers)?;
                self.send(caller, endpoint, kind);
                Ok(())
            }
            REPLY => {
                find_unless_0(FORMAT.capability)?;
                let reply = self.reply_in(first)?;
                self.check_capability(registers)?;
                let client = self.caller_of(reply).ok_or(NO_CALLER)?;
                self.answer(caller, client);
                Ok(())
            }
            RECV => {
                let reply = find_unless_0(FORMAT.reply)?;
                let bell = find_unless_0(FORMAT.arrived)?;
                let result = self.recv(caller, first, reply, bell);
                if result.is_err() && self.is(Broken::FailedRecvEnds) {
                    self.threads[caller].work = None;
                }
                result
            }
            _ => {
                // `reply_recv` needs a Reply.
                let reply = self.find(registers[FORMAT.reply])?;
                find_unless_0(FORMAT.capability)?;
                let bell = find_unless_0(FORMAT.arrived)?;
                let endpoint = self.endpoint(first)?;
                let reply = self.reply_in(reply)?;
                self.check_capability(registers)?;
                if self.receiver_with(reply).is_some() {
                    return Err(REPLY_IN_USE);
                }
                let bell = self.free_bell(bell)?;
                if let Some(client) = self.caller_of(reply) {
                    self.answer(caller, client);
                }
                self.receive(caller, endpoint, Some(reply), bell);
                Ok(())
            }
        }
    }

    fn recv(
        &mut self,
        caller: usize,
        endpoint: u64,
        reply: Option<u64>,
        bell: Option<u64>,
    ) -> Result<(), u64> {
        let endpoint = self.endpoint(endpoint)?;
        let reply = reply.map(|slot| self.reply_in(slot)).transpose()?;
        let is_used = |reply| {
            self.caller_of(reply)
                .or(self.receiver_with(reply))
                .is_some()
        };
        if reply.is_some_and(is_used) {
            return Err(REPLY_IN_USE);
        }
        let bell = self.free_bell(bell)?;
        self.receive(caller, endpoint, reply, bell);
        Ok(())
    }

    /// Returns the Notification in this slot, if no Thread waits there in any way.
    fn free_bell(&self, slot: Option<u64>) -> Result<Option<usize>, u64> {
        let Some(slot) = slot else { return Ok(None) };
        let number = self.bell(slot)?;
        let bell = &self.bells[number];
        if bell.receiver.is_some() || !bell.queue.is_empty() {
            return Err(NOTIFICATION_IN_USE);
        }
        Ok(Some(number))
    }

    fn check_capability(&self, registers: &Registers) -> Result<(), u64> {
        let slot = registers[FORMAT.capability];
        if slot != 0 && self.held(slot) == Held::Nothing {
            return Err(EMPTY_SLOT);
        }
        Ok(())
    }

    fn send(&mut self, sender: usize, endpoint: usize, kind: Kind) {
        let first = self.endpoints[endpoint].queue.first().copied();
        if let Some(receiver) = first
            && let State::Waiting(wait) = self.threads[receiver].state
            && let Wait::Receive { reply, .. } = wait
        {
            self.leave_wait(receiver, wait);
            self.pass(sender, receiver, endpoint, kind, reply);
        } else {
            self.wait_for(sender, Wait::Pass { endpoint, kind });
            self.endpoints[endpoint].queue.push(sender);
        }
    }

    fn receive(
        &mut self,
        thread: usize,
        endpoint: usize,
        reply: Option<usize>,
        bell: Option<usize>,
    ) {
        // "It also ends when the server calls `recv` or `reply_recv` again."
        if !self.is(Broken::RecvEndsNothing) {
            self.threads[thread].work = None;
        }
        if let Some(bell) = bell
            && self.bells[bell].bits != 0
        {
            let bits = std::mem::take(&mut self.bells[bell].bits);
            return self.arrive(thread, bits, 0, [0; 4], 2);
        }
        let first = self.endpoints[endpoint].queue.first().copied();
        if let Some(sender) = first
            && let State::Waiting(wait) = self.threads[sender].state
            && let Wait::Pass { kind, .. } = wait
        {
            self.leave_wait(sender, wait);
            self.pass(sender, thread, endpoint, kind, reply);
            return;
        }
        self.wait_for(
            thread,
            Wait::Receive {
                endpoint,
                reply,
                bell,
            },
        );
        self.endpoints[endpoint].queue.push(thread);
        if let Some(bell) = bell {
            self.bells[bell].receiver = Some(thread);
        }
    }

    /// No capability of these tests has a badge, so every signal is bit 0.
    fn signal(&mut self, bell: usize) {
        let receiver = self.bells[bell].receiver;
        let waiting = self.bells[bell].queue.first().copied();
        let Some(thread) = receiver.or(waiting) else {
            self.bells[bell].bits = 1;
            return;
        };
        let State::Waiting(wait) = self.threads[thread].state else {
            return;
        };
        self.leave_wait(thread, wait);
        if receiver.is_some() {
            self.arrive(thread, 1, 0, [0; 4], 2);
        } else {
            self.threads[thread].registers[FORMAT.badge] = 1;
            self.set_result(thread, 0);
        }
        self.go_on(thread);
    }

    fn wait(&mut self, thread: usize, bell: usize) -> Result<(), u64> {
        if self.bells[bell].receiver.is_some() {
            return Err(NOTIFICATION_IN_USE);
        }
        let bits = std::mem::take(&mut self.bells[bell].bits);
        if bits != 0 {
            self.threads[thread].registers[FORMAT.badge] = bits;
        } else {
            self.wait_for(thread, Wait::Signal { bell });
            self.bells[bell].queue.push(thread);
        }
        Ok(())
    }

    fn interrupt(&mut self) {
        if !self.empty.contains(&Object::Bell(0).slot()) {
            self.signal(0);
        }
    }

    fn fault(&mut self, words: [u64; 4]) {
        let Some(current) = self.current else { return };
        self.threads[current].fault = words;
        match self.threads[current].handler {
            Some(endpoint) => self.send(current, endpoint, Kind::Fault),
            None => self.halt(current),
        }
    }

    // Capabilities.

    fn copy(&mut self, source: u64, target: u64, badge: u64) -> Result<(), u64> {
        let range = match self.held(source) {
            Held::Range(range) => range,
            Held::Nothing => return Err(EMPTY_SLOT),
            other => panic!("the model does not copy {other:?}"),
        };
        if badge != 0 {
            return Err(12);
        }
        let parent = Some(source);
        self.put(target, Range { parent, ..range })
    }

    fn put(&mut self, target: u64, range: Range) -> Result<(), u64> {
        if self.held(target) != Held::Nothing {
            return Err(SLOT_IN_USE);
        }
        self.ranges.insert(target, range);
        Ok(())
    }

    fn move_range(&mut self, source: u64, target: u64) -> Result<(), u64> {
        let range = match self.held(source) {
            Held::Range(range) => range,
            Held::Nothing => return Err(EMPTY_SLOT),
            other => panic!("the model does not move {other:?}"),
        };
        self.put(target, range)?;
        self.ranges.remove(&source);
        self.change_parent(source, Some(target));
        Ok(())
    }

    fn change_parent(&mut self, old: u64, new: Option<u64>) {
        for range in self.ranges.values_mut() {
            if range.parent == Some(old) {
                range.parent = new;
            }
        }
    }

    fn narrow(&mut self, source: u64, target: u64, first: u64, count: u64) -> Result<(), u64> {
        match self.held(source) {
            Held::Range(range) if range.has(first, count) => {
                let parent = Some(source);
                self.put(
                    target,
                    Range {
                        first,
                        count,
                        parent,
                    },
                )
            }
            Held::Range(_) => Err(OUT_OF_RANGE),
            Held::Nothing => Err(EMPTY_SLOT),
            _ => Err(WRONG_KIND),
        }
    }

    fn delete(&mut self, slot: u64) {
        match self.held(slot) {
            Held::Nothing => {}
            Held::Range(range) => {
                self.ranges.remove(&slot);
                self.change_parent(slot, range.parent);
            }
            Held::Object(object) => {
                self.empty.push(slot);
                match object {
                    Object::Endpoint(endpoint) => self.endpoints[endpoint].is_dying = true,
                    Object::Bell(bell) => self.bells[bell].is_dying = true,
                    _ => self.finish(object),
                }
            }
            Held::Other => panic!("the model does not delete slot {slot}"),
        }
    }

    fn revoke(&mut self, slot: u64) -> Result<(), u64> {
        match self.held(slot) {
            Held::Nothing => Err(EMPTY_SLOT),
            Held::Range(_) => {
                while let Some((child, _)) =
                    { self.ranges.iter() }.find(|(_, range)| range.parent == Some(slot))
                {
                    let child = *child;
                    self.revoke(child)?;
                    self.ranges.remove(&child);
                }
                Ok(())
            }
            _ => {
                let object = Object::in_slot(slot - UNTYPED_OF).unwrap();
                if !self.empty.contains(&object.slot()) {
                    self.empty.push(object.slot());
                }
                self.finish(object);
                Ok(())
            }
        }
    }

    /// An object dies, and all waits there end.
    fn finish(&mut self, object: Object) {
        match object {
            Object::Thread(thread) => {
                if self.threads[thread].state != State::Dead {
                    self.stop(thread);
                    self.threads[thread].state = State::Dead;
                }
            }
            Object::Reply(reply) => {
                if let Some(receiver) = self.receiver_with(reply)
                    && let State::Waiting(Wait::Receive { reply, .. }) =
                        &mut self.threads[receiver].state
                {
                    *reply = None;
                }
                let caller = self.caller_of(reply);
                self.end_waits(caller.into_iter().collect());
            }
            Object::Endpoint(number) => {
                self.endpoints[number].is_dying = true;
                for thread in &mut self.threads {
                    if thread.handler == Some(number) {
                        thread.handler = None;
                    }
                }
                let endpoint = &self.endpoints[number];
                let waiting = [&endpoint.queue[..], &endpoint.callers].concat();
                self.end_waits(waiting);
            }
            Object::Bell(number) => {
                self.bells[number].is_dying = true;
                if let Some(receiver) = self.bells[number].receiver.take()
                    && let State::Waiting(Wait::Receive { bell, .. }) =
                        &mut self.threads[receiver].state
                {
                    *bell = None;
                }
                self.end_waits(self.bells[number].queue.clone());
            }
        }
    }

    /// Ends the waits of these Threads, one at a time.
    fn end_waits(&mut self, mut waiting: Vec<usize>) {
        while !waiting.is_empty() {
            // OPEN: in which order.
            let thread = waiting.remove(self.pick.choose(waiting.len()));
            let State::Waiting(wait) = self.threads[thread].state else {
                continue;
            };
            let goes_on = self.cancel(thread, wait, Broken::DeathEndsNothing);
            if goes_on {
                self.go_on(thread);
            } else {
                self.halt(thread);
            }
        }
    }

    /// Empties all dying objects.
    fn sweep(&mut self) {
        let mut waiting = Vec::new();
        for endpoint in &self.endpoints {
            if endpoint.is_dying {
                waiting.extend([&endpoint.queue[..], &endpoint.callers].concat());
            }
        }
        for bell in &self.bells {
            if bell.is_dying {
                waiting.extend(&bell.queue);
            }
        }
        self.end_waits(waiting);
    }

    // For choosing what a program does next.

    /// Returns the numbers of the Threads that are Stopped.
    pub fn stopped(&self) -> Vec<usize> {
        let all = 0..self.threads.len();
        all.filter(|thread| self.threads[*thread].state == State::Stopped)
            .collect()
    }

    /// Reports whether the current Thread works on a request.
    pub fn is_serving(&self) -> bool {
        self.current
            .is_some_and(|current| self.threads[current].work.is_some())
    }

    /// Returns the Reply on whose request the current Thread works.
    pub fn request(&self) -> Option<usize> {
        let work = self.threads[self.current?].work?;
        Some(work.reply)
    }

    /// Returns the Threads that wait for an answer, each with its Reply.
    pub fn callers(&self) -> Vec<(usize, usize)> {
        let threads = self.threads.iter().enumerate();
        let callers = threads.filter_map(|(number, thread)| match thread.state {
            State::Waiting(Wait::Answer { reply, .. }) => Some((number, reply)),
            _ => None,
        });
        callers.collect()
    }

    /// Returns the Ready Threads that a client pays for.
    pub fn ready_servers(&self) -> Vec<usize> {
        let threads = self.threads.iter().enumerate();
        let is_paid = |thread: &Thread| thread.work.is_some_and(|work| work.client_pays);
        threads
            .filter(|(_, thread)| thread.state == State::Ready && is_paid(thread))
            .map(|(number, _)| number)
            .collect()
    }

    /// Reports whether the current Thread works on a request for which it pays itself.
    pub fn pays_for_itself(&self) -> bool {
        let work = self.current.and_then(|current| self.threads[current].work);
        work.is_some_and(|work| !work.client_pays)
    }

    /// Returns the own share of a Thread.
    pub fn share_of(&self, thread: usize) -> Option<u64> {
        let share = self.valid(self.threads[thread].share)?;
        u64::try_from(share).ok()
    }

    /// Returns a Reply that no Thread uses.
    pub fn free_reply(&self) -> Option<usize> {
        (0..self.replies).find(|reply| {
            let slot = Object::Reply(*reply).slot();
            !self.empty.contains(&slot)
                && self.caller_of(*reply).is_none()
                && self.receiver_with(*reply).is_none()
        })
    }

    /// Reports whether a dying Endpoint or Notification still holds up a Thread.
    pub fn has_dying(&self) -> bool {
        let endpoints = self.endpoints.iter().any(|endpoint| {
            endpoint.is_dying && !(endpoint.queue.is_empty() && endpoint.callers.is_empty())
        });
        let mut bells = self.bells.iter();
        endpoints || bells.any(|bell| bell.is_dying && !bell.queue.is_empty())
    }

    /// Describes the state for the message of a failure.
    pub fn describe(&self) -> String {
        use std::fmt::Write as _;
        let mut text = format!(
            "at {}, {:?} runs until {:?}",
            self.now,
            self.current,
            self.latest_look()
        );
        for (number, thread) in self.threads.iter().enumerate() {
            let _ = write!(
                text,
                "\n  Thread {number}: {:?}, priority {}, turn {}, share {:?}, {:?}",
                thread.state, thread.priority, thread.turn, thread.share, thread.work
            );
        }
        for (priority, queue) in self.queues.iter().enumerate() {
            if !queue.is_empty() {
                let _ = write!(text, "\n  queue {priority}: {queue:?}");
            }
        }
        for (number, share) in self.shares.iter().enumerate() {
            if *share != Share::default() {
                let _ = write!(text, "\n  share {number}: {share:?}");
            }
        }
        text
    }
}

/// Where the instruction after the `syscall` is.
pub const RETURN: u64 = 0x5000;

impl Range {
    fn has(&self, first: u64, count: u64) -> bool {
        let inside = |number: Option<u64>| number.is_some_and(|n| n <= self.first + self.count);
        self.first <= first && inside(first.checked_add(count))
    }
}

/// A model that stands in for the kernel. It answers the open questions by chance.
pub struct Pretend {
    model: Model,
    dice: Dice,
}

impl Pretend {
    pub fn new(scene: &Scene, broken: Option<Broken>, seed: u64) -> Self {
        Self {
            model: Model::new(scene, broken),
            dice: Dice(seed),
        }
    }

    /// Returns one of the states that can follow, by chance.
    fn any_after(&mut self, now: u64, cause: &Cause) -> Model {
        let dice = Dice(self.dice.below(u64::MAX));
        self.model.enter(now, cause, Pick::random(dice)).0
    }
}

impl Kernel for Pretend {
    fn enter(&mut self, now: u64, cause: &Cause, steps: u32) -> Seen {
        let mut next = self.any_after(now, cause);
        // One step is never enough for `set_share` here.
        let is_short = matches!(cause, Cause::Call(registers)
            if steps == 1 && registers[FORMAT.number] == SET_SHARE);
        for _ in 0..if is_short { 100 } else { 0 } {
            if next.shares.iter().any(|share| share.is_unfinished) {
                break;
            }
            next = self.any_after(now, cause);
        }
        self.model = next;
        self.model.seen()
    }

    fn look(&self) -> Seen {
        self.model.seen()
    }
}
