//! Tests who runs and who pays, against a model that does the same on paper.
//!
//! The model is written from `docs/spec/processor-time.md`, and as differently from the
//! code as possible. It knows no rings, tickets or places: each queue is one plain list,
//! and each server names the Thread that is its client. So the place in a chain is found by
//! counting the callers above.

extern crate std;

use std::collections::BTreeMap;
use std::vec;
use std::vec::Vec;

use crate::addr::PhysAddr;
use crate::cap::ObjectType;
use crate::invariants::check_running;
use crate::machine::REGISTERS;
use crate::message;
use crate::ops::Progress;
use crate::request;
use crate::share::{Amount, Number};
use crate::testing::{MACHINE, Numbers, Program, SHARES, steps, with_program};
use crate::thread::{Priority, State, load_state};

/// How many Threads there are. The longest chain needs ten.
const THREADS: usize = 14;
/// How many Endpoints there are, and as many Notifications.
const PLACES: usize = 7;
/// How many shares the Threads use.
const USED: usize = 3;
/// Where the slots of the Threads, Endpoints, Replies and Notifications begin.
const THREAD: u64 = 5;
const ENDPOINT: u64 = 20;
const REPLY: u64 = 30;
const NOTIFICATION: u64 = 45;

/// A period, in ticks.
const PERIOD: u64 = MACHINE.ticks_per_second / 10;

/// A share, and how often it had been set at that moment.
type Use = (usize, u64);

/// What a Thread does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Doing {
    Stopped,
    Ready,
    Running,
    /// In `call` or with a fault, in the queue of this Endpoint.
    Asking {
        at: usize,
        is_fault: bool,
    },
    /// Until somebody answers through the Reply with this number.
    Awaiting {
        via: usize,
        reply: usize,
        is_fault: bool,
    },
    /// In `recv`, with its own Reply unless that has died.
    Receiving {
        at: usize,
        has_reply: bool,
    },
    /// In `wait` at this Notification.
    Waiting {
        at: usize,
    },
}

/// The request that a Thread works on.
#[derive(Clone, Copy, Debug)]
struct Job {
    caller: usize,
    /// Whose share pays, and which one that was.
    client: usize,
    noted: Option<Use>,
    pays_itself: bool,
}

#[derive(Clone, Copy, Debug)]
struct Worker {
    doing: Doing,
    priority: u64,
    turn: u64,
    own: Option<Use>,
    job: Option<Job>,
    /// Who paid when it became Ready: the share, and whether that is a client's.
    ring: Option<(usize, bool)>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Account {
    amount: u64,
    left: u64,
    used: u64,
    times_set: u64,
    is_unfinished: bool,
}

/// The whole model.
struct Paper {
    workers: Vec<Worker>,
    shares: [Account; USED],
    /// The Ready Threads of each priority.
    queues: BTreeMap<u64, Vec<usize>>,
    /// Who waits at each Endpoint, and whose message came through it.
    waiting: Vec<Vec<usize>>,
    callers: Vec<Vec<usize>>,
    bits: [bool; PLACES],
    current: Option<usize>,
    now: u64,
    /// How often each thing has happened.
    seen: BTreeMap<&'static str, u32>,
}

impl Paper {
    fn new(priorities: &[u64]) -> Self {
        let worker = |priority: &u64| Worker {
            doing: Doing::Stopped,
            priority: *priority,
            turn: 0,
            own: None,
            job: None,
            ring: None,
        };
        Self {
            workers: priorities.iter().map(worker).collect(),
            shares: [Account::default(); USED],
            queues: BTreeMap::new(),
            waiting: vec![Vec::new(); PLACES],
            callers: vec![Vec::new(); PLACES],
            bits: [false; PLACES],
            current: None,
            now: 0,
            seen: BTreeMap::new(),
        }
    }

    fn note(&mut self, what: &'static str) {
        *self.seen.entry(what).or_default() += 1;
    }

    /// Returns the share if `set_share` has not taken it away.
    fn right(&self, stored: Option<Use>) -> Option<usize> {
        let (share, times_set) = stored?;
        (self.shares[share].times_set == times_set).then_some(share)
    }

    /// Returns the share that stands for a Thread, and whether it is a client's.
    fn payer(&self, who: usize) -> Option<(usize, bool)> {
        let worker = self.workers[who];
        let client = worker.job.filter(|job| !job.pays_itself);
        if let Some(share) = client.and_then(|job| self.right(job.noted)) {
            return Some((share, true));
        }
        Some((self.right(worker.own)?, false))
    }

    /// A Ready server that is still to be moved is not covered, whatever share it has
    /// itself.
    fn is_covered(&self, who: usize) -> bool {
        let payer = match self.workers[who].doing {
            Doing::Ready => self.workers[who].ring,
            _ => self.payer(who),
        };
        payer.is_some_and(|(share, _)| self.shares[share].left > 0)
    }

    fn decide(&mut self, who: usize) {
        if let Some(job) = self.workers[who].job {
            let client = self.right(job.noted);
            let can_pay = client.is_some_and(|share| self.shares[share].left > 0);
            self.workers[who].job = Some(Job {
                pays_itself: !can_pay,
                ..job
            });
        }
    }

    /// Returns which place a server has in the chain of its client.
    fn place(&self, who: usize) -> u64 {
        let job = self.workers[who].job.unwrap();
        if job.caller == job.client {
            1
        } else {
            1 + self.place(job.caller)
        }
    }

    // The queues.

    fn join(&mut self, who: usize, is_front: bool) {
        self.workers[who].doing = Doing::Ready;
        self.workers[who].ring = self.payer(who);
        let queue = self.queues.entry(self.workers[who].priority).or_default();
        queue.insert(if is_front { 0 } else { queue.len() }, who);
    }

    fn leave(&mut self, who: usize) {
        let queue = self.queues.get_mut(&self.workers[who].priority).unwrap();
        queue.retain(|other| *other != who);
        self.workers[who].ring = None;
    }

    fn move_to_front(&mut self, who: usize) {
        self.leave(who);
        self.decide(who);
        self.join(who, true);
    }

    fn new_turn(&mut self, who: usize) {
        self.workers[who].turn = MACHINE.turn;
        self.join(who, false);
    }

    fn wake(&mut self, who: usize) {
        self.decide(who);
        if self.workers[who].turn == 0 {
            self.new_turn(who);
        } else {
            self.join(who, true);
        }
    }

    /// Returns all Ready Threads from the highest priority down whose ring this is.
    fn in_ring(&self, ring: (usize, bool)) -> Vec<usize> {
        let all = self.queues.values().rev().flatten().copied();
        all.filter(|who| self.workers[*who].ring == Some(ring))
            .collect()
    }

    /// The servers go to the front of their queues, in the order that they had.
    fn move_servers(&mut self, share: usize, most: usize) -> usize {
        let mut servers = self.in_ring((share, true));
        servers.reverse();
        // The highest priority first, and there the last one first.
        servers.sort_by_key(|who| 64 - self.workers[*who].priority);
        servers.truncate(most);
        for who in &servers {
            self.note("a server moves");
            self.move_to_front(*who);
        }
        servers.len()
    }

    // Requests.

    fn begin(&mut self, server: usize, caller: usize) {
        let above = self.workers[caller].job;
        let shared = above.filter(|job| self.right(job.noted).is_some());
        let (client, noted) = match shared {
            Some(job) if self.place(caller) < 8 => (job.client, job.noted),
            _ => {
                if shared.is_some() {
                    self.note("a ninth server");
                }
                let own = self.workers[caller].own;
                (caller, own.filter(|_| self.right(own).is_some()))
            }
        };
        if above.is_some_and(|job| job.pays_itself) && client != caller {
            self.note("a caller pays for itself, and has a client");
        }
        self.workers[server].job = Some(Job {
            caller,
            client,
            noted,
            pays_itself: false,
        });
        self.decide(server);
    }

    /// Returns the server that works for a Thread.
    fn server_of(&self, caller: usize) -> Option<usize> {
        let is_server = |worker: &Worker| worker.job.is_some_and(|job| job.caller == caller);
        self.workers.iter().position(is_server)
    }

    fn end(&mut self, who: usize) {
        let Some(job) = self.workers[who].job.take() else {
            return;
        };
        let own = self.workers[who].own;
        let own = own.filter(|_| self.right(own).is_some());
        let mut length = 0;
        let mut below = self.server_of(who);
        while let Some(server) = below {
            let work = self.workers[server].job.as_mut().unwrap();
            if work.client != job.client {
                self.note("a walk ends in the middle of a chain");
                break;
            }
            (work.client, work.noted) = (who, own);
            length += 1;
            match self.workers[server].doing {
                Doing::Ready => {
                    self.note("a walk ends at a Ready server");
                    self.move_to_front(server);
                }
                Doing::Running => {
                    self.note("a walk ends at the running server");
                    self.decide(server);
                }
                _ => self.note("a walk meets a server that waits"),
            }
            below = self.server_of(server);
        }
        if length > 1 {
            self.note("a walk of several steps");
        }
        if self.workers[who].doing == Doing::Ready {
            self.note("a Ready server is done");
            self.move_to_front(who);
        }
    }

    // Waiting.

    /// Takes a Thread out of whatever it waits for. It is Stopped then.
    fn leave_wait(&mut self, who: usize) {
        if let Doing::Awaiting { .. } = self.workers[who].doing
            && let Some(server) = self.server_of(who)
        {
            self.end(server);
        }
        for list in self.waiting.iter_mut().chain(&mut self.callers) {
            list.retain(|other| *other != who);
        }
        self.workers[who].doing = Doing::Stopped;
    }

    fn stop(&mut self, who: usize) {
        self.end(who);
        match self.workers[who].doing {
            Doing::Stopped => {}
            Doing::Ready => self.leave(who),
            Doing::Running => self.current = None,
            _ => self.leave_wait(who),
        }
        self.workers[who].doing = Doing::Stopped;
    }

    /// The wait ends because its object has died.
    fn cancel(&mut self, who: usize) {
        let doing = self.workers[who].doing;
        self.leave_wait(who);
        if let Doing::Asking { is_fault: true, .. } | Doing::Awaiting { is_fault: true, .. } = doing
        {
            self.stop(who);
        } else {
            self.wake(who);
        }
    }

    /// The caller has left the queue or the processor, and the message arrives.
    fn pass(&mut self, server: usize, caller: usize, at: usize, is_fault: bool, has_reply: bool) {
        if has_reply {
            self.begin(server, caller);
        }
        if self.workers[server].doing != Doing::Running {
            self.wake(server);
        }
        if has_reply {
            self.workers[caller].doing = Doing::Awaiting {
                via: at,
                reply: server,
                is_fault,
            };
            self.callers[at].push(caller);
            self.current = self.current.filter(|current| *current != caller);
        } else if is_fault {
            self.stop(caller);
        } else if self.current != Some(caller) {
            self.wake(caller);
        }
    }

    fn ask(&mut self, caller: usize, at: usize, is_fault: bool) {
        let first = self.waiting[at].first().copied();
        let receiver = first.and_then(|first| match self.workers[first].doing {
            Doing::Receiving { has_reply, .. } => Some((first, has_reply)),
            _ => None,
        });
        if let Some((server, has_reply)) = receiver {
            self.leave_wait(server);
            self.pass(server, caller, at, is_fault, has_reply);
        } else {
            self.workers[caller].doing = Doing::Asking { at, is_fault };
            self.waiting[at].push(caller);
            self.current = None;
        }
    }

    fn receive(&mut self, server: usize, at: usize, has_reply: bool) {
        self.end(server);
        let first = self.waiting[at].first().copied();
        let sender = first.and_then(|first| match self.workers[first].doing {
            Doing::Asking { is_fault, .. } => Some((first, is_fault)),
            _ => None,
        });
        if let Some((caller, is_fault)) = sender {
            self.leave_wait(caller);
            self.pass(server, caller, at, is_fault, has_reply);
        } else {
            self.workers[server].doing = Doing::Receiving { at, has_reply };
            self.waiting[at].push(server);
            self.current = None;
        }
    }

    fn caller_of(&self, reply: usize) -> Option<(usize, bool)> {
        let mut workers = self.workers.iter().enumerate();
        workers.find_map(|(who, worker)| match worker.doing {
            Doing::Awaiting {
                reply: other,
                is_fault,
                ..
            } if other == reply => Some((who, is_fault)),
            _ => None,
        })
    }

    fn answer(&mut self, caller: usize, is_fault: bool, label: u64) {
        self.leave_wait(caller);
        if is_fault && label != 0 {
            self.stop(caller);
        } else {
            self.wake(caller);
        }
    }

    fn kill_reply(&mut self, reply: usize) {
        if let Some((caller, _)) = self.caller_of(reply) {
            self.note("a Reply dies with a caller");
            self.cancel(caller);
        } else if let Doing::Receiving { at, .. } = self.workers[reply].doing {
            let has_reply = false;
            self.workers[reply].doing = Doing::Receiving { at, has_reply };
        }
    }

    fn kill_endpoint(&mut self, at: usize) {
        let mut all = self.waiting[at].clone();
        if !self.callers[at].is_empty() {
            self.note("an Endpoint dies with callers");
        }
        all.extend(&self.callers[at]);
        for who in all {
            // The wait of one can end that of nobody else.
            self.cancel(who);
        }
    }

    // The clock and the shares.

    fn advance(&mut self, now: u64) {
        let before = self.now;
        let used = (now - before).max(1);
        self.now = now;
        if let Some(who) = self.current {
            self.workers[who].turn = self.workers[who].turn.saturating_sub(used);
            let payer = self.payer(who);
            if let Some((share, _)) = payer {
                let account = &mut self.shares[share];
                account.used += used;
                account.left = account.left.saturating_sub(used);
            }
            let is_client = payer.is_some_and(|(_, is_client)| is_client);
            if self.workers[who].job.is_some() && !self.is_covered(who) {
                self.decide(who);
                let is_client_now = self.payer(who).is_some_and(|(_, is_client)| is_client);
                if is_client != is_client_now {
                    self.note(if is_client {
                        "the share of a client is used up"
                    } else {
                        "a client pays again"
                    });
                }
            }
        }
        for share in 0..USED {
            if self.shares[share].left == 0 {
                self.move_servers(share, THREADS);
            }
        }
        if now / PERIOD > before / PERIOD {
            for share in &mut self.shares {
                share.left = share.amount * PERIOD / 1000;
            }
        }
    }

    fn use_share(&mut self, who: usize, share: usize) {
        self.workers[who].own = Some((share, self.shares[share].times_set));
        if self.workers[who].doing == Doing::Ready {
            if self.workers[who]
                .ring
                .is_some_and(|(_, is_client)| is_client)
            {
                self.note("a client goes on paying");
            } else {
                self.leave(who);
                self.join(who, false);
            }
        }
    }

    fn set_share(&mut self, share: usize, amount: u64, most: usize) -> Progress {
        self.shares[share] = Account {
            times_set: self.shares[share].times_set + 1,
            is_unfinished: true,
            ..Account::default()
        };
        let left = most - self.move_servers(share, most);
        let own = self.in_ring((share, false));
        let is_done = self.in_ring((share, true)).is_empty() && own.len() <= left;
        for who in own.into_iter().take(left) {
            self.leave(who);
            self.join(who, false);
        }
        if !is_done {
            self.note("a `set_share` in several steps");
            return Progress::Unfinished;
        }
        let account = &mut self.shares[share];
        account.is_unfinished = false;
        account.amount = amount;
        account.left = amount * PERIOD / 1000;
        Progress::Done
    }

    fn schedule(&mut self) {
        if let Some(who) = self.current
            && self.workers[who].turn == 0
        {
            self.current = None;
            self.new_turn(who);
        }
        let all: Vec<usize> = self.queues.values().rev().flatten().copied().collect();
        let covered = all.iter().find(|who| self.is_covered(**who));
        let Some(next) = covered.or(all.first()).copied() else {
            return;
        };
        let rank = |who: usize| (self.is_covered(who), self.workers[who].priority);
        if let Some(current) = self.current {
            if rank(next) <= rank(current) {
                return;
            }
            self.join(current, true);
        }
        self.leave(next);
        self.workers[next].doing = Doing::Running;
        self.current = Some(next);
    }
}

/// The kernel and the model side by side.
struct Both {
    program: Program,
    paper: Paper,
    objects: Vec<PhysAddr>,
}

impl Both {
    fn new(mut program: Program, numbers: &mut Numbers) -> Self {
        program.add_shares();
        program.core.stop(program.slot(2)).unwrap();
        // Few priorities, so that queues get long.
        let priorities: Vec<u64> = (0..THREADS).map(|_| 5 + numbers.below(3)).collect();
        let places = u64::try_from(PLACES).unwrap();
        program.retype(ObjectType::Endpoint, places, ENDPOINT);
        program.retype(ObjectType::Notification, places, NOTIFICATION);
        program.retype(ObjectType::Reply, THREADS as u64, REPLY);
        let mut objects = Vec::new();
        for (slot, priority) in (THREAD..).zip(&priorities) {
            objects.push(program.make_thread(slot, *priority));
            let handler = program.slot(ENDPOINT + slot % places);
            program.core.attach(program.slot(slot), 3, handler).unwrap();
        }
        let paper = Paper::new(&priorities);
        let mut both = Self {
            program,
            paper,
            objects,
        };
        match numbers.below(3) {
            0 => both.prepare(THREADS - 1, true),
            1 => both.prepare(PLACES, false),
            _ => {}
        }
        for who in 0..THREADS {
            both.start(who);
        }
        both.schedule();
        both
    }

    fn start(&mut self, who: usize) {
        let thread = self.program.slot(THREAD + who as u64);
        self.program.core.start(thread).unwrap();
        if self.paper.workers[who].doing == Doing::Stopped {
            let own = self.paper.workers[who].own;
            if let Some(current) = self.paper.current
                && self.paper.right(own).is_none()
            {
                self.paper.workers[who].own = self.paper.workers[current].own;
            }
            self.paper.new_turn(who);
        }
    }

    /// Does one thing in both.
    fn step(&mut self, numbers: &mut Numbers, answers: u64) {
        let who = usize::try_from(numbers.below(THREADS as u64)).unwrap();
        let at = usize::try_from(numbers.below(PLACES as u64)).unwrap();
        let share = usize::try_from(numbers.below(USED as u64)).unwrap();
        let thread = self.program.slot(THREAD + who as u64);
        match (numbers.below(200), self.paper.current) {
            (0..=3, _) => {
                self.program.core.stop(thread).unwrap();
                self.paper.stop(who);
            }
            (4..=18, _) => {
                self.start(who);
            }
            (19..=28, _) => self.use_share(who, share),
            (29..=37, _) => {
                let amount = numbers.one_of(&[0, 3, 10, 30, 30, 100, 1000]);
                let most = u32::try_from(1 + numbers.below(2)).unwrap();
                self.set_share(share, amount, most);
            }
            (38..=42, _) => self.set_priority(who, 5 + numbers.below(3)),
            (43..=44, _) => {
                let slot = REPLY + who as u64;
                let reply = self.program.slot(slot);
                self.program.core.delete(reply);
                self.program.retype(ObjectType::Reply, 1, slot);
                self.paper.kill_reply(who);
            }
            (45, _) => {
                let slot = ENDPOINT + at as u64;
                // The Threads name it as their handler too.
                let old = self.program.slot(slot);
                let run = self.program.core.revoke(old, &mut steps(1000));
                assert_eq!(run, Ok(Progress::Done));
                self.program.core.delete(old);
                while self.program.core.sweep(&mut steps(100)) == Progress::Unfinished {}
                self.program.retype(ObjectType::Endpoint, 1, slot);
                for other in (THREAD..).take(THREADS) {
                    if other % PLACES as u64 == at as u64 {
                        let [thread, handler] = [other, slot].map(|index| self.program.slot(index));
                        self.program.core.attach(thread, 3, handler).unwrap();
                    }
                }
                self.paper.kill_endpoint(at);
            }
            (46..=58, Some(_)) => {
                let bell = self.program.slot(NOTIFICATION + at as u64);
                self.program.core.signal(bell).unwrap();
                let waits = |worker: &Worker| worker.doing == Doing::Waiting { at };
                match self.paper.workers.iter().position(waits) {
                    Some(waiter) => {
                        self.paper.leave_wait(waiter);
                        self.paper.wake(waiter);
                    }
                    None => self.paper.bits[at] = true,
                }
            }
            (chance, Some(current)) => self.call(numbers, answers, (chance, current, at)),
            (_, None) => {}
        }
    }

    /// Lets the current Thread make a call that can wait.
    fn call(
        &mut self,
        numbers: &mut Numbers,
        answers: u64,
        (chance, current, at): (u64, usize, usize),
    ) {
        let mut registers = [0; REGISTERS];
        let label = numbers.below(2);
        registers[MACHINE.registers.label] = label;
        let core = &mut self.program.core;
        core.save_registers(&registers);
        let is_free = |worker: &Worker| worker.doing == Doing::Waiting { at };
        match chance {
            59..=70 => {
                core.yield_now();
                self.paper.current = None;
                self.paper.new_turn(current);
            }
            // Only one Thread waits at each Notification, so the first one is clear.
            71..=76 if !self.paper.workers.iter().any(is_free) => {
                let bell = self.program.slot(NOTIFICATION + at as u64);
                self.program.core.wait(bell).unwrap();
                if !std::mem::take(&mut self.paper.bits[at]) {
                    self.paper.workers[current].doing = Doing::Waiting { at };
                    self.paper.current = None;
                }
            }
            77..=82 => {
                assert!(core.fault([14, 0, 0, 0]));
                let handler = usize::try_from(THREAD).unwrap() + current;
                self.paper.ask(current, handler % PLACES, true);
            }
            // A Thread without work asks for some about half of the time.
            _ if numbers.below(100) < if self.has_job(current) { answers } else { 50 } => {
                self.answer(numbers, current, at, label);
            }
            _ => {
                // Prefers an Endpoint where somebody receives, so that chains get long.
                let receives = |at: &usize| {
                    let first = self.paper.waiting[*at].first();
                    first.is_some_and(|first| {
                        matches!(self.paper.workers[*first].doing, Doing::Receiving { .. })
                    })
                };
                let at = (at..at + PLACES).map(|at| at % PLACES).find(receives);
                match at {
                    Some(at) => self.ask(current, at),
                    None => {
                        let at = pick_place(numbers);
                        self.answer(numbers, current, at, label);
                    }
                }
            }
        }
    }

    /// Lets the current Thread call the one that receives at this Endpoint.
    fn ask(&mut self, current: usize, at: usize) {
        let endpoint = self.program.slot(ENDPOINT + at as u64);
        // A server without a Reply gives the caller an error.
        let first = self.paper.waiting[at][0];
        let is_live = matches!(
            self.paper.workers[first].doing,
            Doing::Receiving { has_reply, .. } if has_reply
        );
        let result = self.program.core.call(endpoint, None);
        assert_eq!(result.is_ok(), is_live);
        self.paper.ask(current, at, false);
    }

    /// Lets the first `servers` Threads receive. Then lets the others call, one after the
    /// other, as many as there are Endpoints. If `is_chain`, each server calls the next one
    /// at once. Otherwise all servers are Ready in the end.
    fn prepare(&mut self, servers: usize, is_chain: bool) {
        for who in 0..THREADS {
            self.set_priority(who, if who < servers { 7 } else { 5 });
            self.use_share(who, who % USED);
            self.start(who);
        }
        self.program.core.save_registers(&[0; REGISTERS]);
        self.schedule();
        while let Some(who) = self.paper.current.filter(|who| *who < servers) {
            self.program.core.save_registers(&[0; REGISTERS]);
            let slots = [ENDPOINT + (who % PLACES) as u64, REPLY + who as u64];
            let [endpoint, reply] = slots.map(|slot| self.program.slot(slot));
            self.program.core.recv(endpoint, Some(reply), None).unwrap();
            self.paper.receive(who, who % PLACES, true);
            self.schedule();
        }
        for share in 0..USED {
            self.set_share(share, 200, 100);
        }
        for who in 0..THREADS {
            self.use_share(who, if is_chain { who % USED } else { 0 });
            self.set_priority(who, if who < servers && !is_chain { 5 } else { 6 });
        }
        self.schedule();
        self.compare();
        for at in 0..servers {
            if let Some(current) = self.paper.current {
                self.program.core.save_registers(&[0; REGISTERS]);
                self.ask(current, at % PLACES);
                self.schedule();
                self.compare();
            }
        }
    }

    fn set_priority(&mut self, who: usize, priority: u64) {
        let thread = self.program.slot(THREAD + who as u64);
        let given = Priority::new(priority).unwrap();
        self.program.core.set_priority(thread, given).unwrap();
        let is_ready = self.paper.workers[who].doing == Doing::Ready;
        if is_ready {
            self.paper.leave(who);
        }
        self.paper.workers[who].priority = priority;
        if is_ready {
            self.paper.join(who, false);
        }
    }

    fn use_share(&mut self, who: usize, share: usize) {
        let [thread, shares] = [THREAD + who as u64, SHARES].map(|slot| self.program.slot(slot));
        self.program
            .core
            .use_share(thread, shares, share as u64)
            .unwrap();
        self.paper.use_share(who, share);
    }

    /// Makes one run of the call, with at most this many steps.
    fn set_share(&mut self, share: usize, amount: u64, most: u32) {
        let shares = self.program.slot(SHARES);
        let given = Amount::new(amount).unwrap();
        let budget = &mut steps(most);
        let core = &mut self.program.core;
        let run = core.set_share(shares, share as u64, given, budget);
        let expected = self.paper.set_share(share, amount, most as usize);
        assert_eq!(run, Ok(expected));
    }

    fn has_job(&self, who: usize) -> bool {
        self.paper.workers[who].job.is_some()
    }

    /// Lets the current Thread answer or receive, or both.
    fn answer(&mut self, numbers: &mut Numbers, current: usize, at: usize, label: u64) {
        // Sometimes it uses the Reply of another one.
        let other = usize::try_from(numbers.below(THREADS as u64)).unwrap();
        let reply = if numbers.below(4) == 0 {
            other
        } else {
            current
        };
        let slot = self.program.slot(REPLY + reply as u64);
        let own = self.program.slot(REPLY + current as u64);
        let endpoint = self.program.slot(ENDPOINT + at as u64);
        let caller = self.paper.caller_of(reply);
        let core = &mut self.program.core;
        if numbers.below(5) == 0 {
            let result = core.reply(slot, None);
            assert_eq!(result.is_ok(), caller.is_some());
            if let Some((caller, is_fault)) = caller {
                self.paper.answer(caller, is_fault, label);
            }
            return;
        }
        let owned = self.paper.caller_of(current);
        if numbers.below(4) == 0 {
            // It can keep its own Reply, and answer later.
            core.recv(endpoint, None, None).unwrap();
            if owned.is_some() && self.has_job(current) {
                self.paper.note("a server keeps its Reply");
            }
            self.paper.receive(current, at, false);
        } else if owned.is_some() && numbers.below(6) == 0 {
            // It fails, so the request goes on.
            assert!(core.recv(endpoint, Some(own), None).is_err());
        } else {
            core.reply_recv(endpoint, own, None, None).unwrap();
            if let Some((caller, is_fault)) = owned {
                self.paper.answer(caller, is_fault, label);
            }
            self.paper.receive(current, at, true);
        }
    }

    /// Lets time pass, and chooses who runs next.
    fn pass_time(&mut self, numbers: &mut Numbers) {
        let most = numbers.one_of(&[5, 5, 20, 20, 100, 300, 2000, 12_000]);
        let now = self.paper.now + numbers.below(most);
        self.program.core.advance(now);
        self.paper.advance(now);
    }

    fn schedule(&mut self) {
        let chosen = self.program.core.schedule();
        self.paper.schedule();
        assert_eq!(chosen, self.paper.current.map(|who| self.objects[who]));
        assert_eq!(check_running(&self.program.core), Ok(()));
    }

    /// Compares everything that the model knows.
    fn compare(&self) {
        let core = &self.program.core;
        let (mem, threads) = (core.mem(), core.threads());
        for priority in 5..8 {
            let order = threads
                .queues()
                .order(mem, Priority::new(priority).unwrap());
            let expected = self.paper.queues.get(&priority);
            let expected = expected.into_iter().flatten();
            let expected: Vec<PhysAddr> = expected.map(|who| self.objects[*who]).collect();
            assert_eq!(order, expected, "the queue of {priority}");
        }
        for (number, share) in (0..).zip(&self.paper.shares) {
            let number = Number::new(number).unwrap();
            assert_eq!(threads.shares().left(number), share.left);
            let nanoseconds = 1_000_000_000 / MACHINE.ticks_per_second;
            let used = threads.shares().used(number, MACHINE.ticks_per_second);
            let expected = if share.is_unfinished { 0 } else { share.used };
            assert_eq!(used, expected * nanoseconds, "{number:?}");
        }
        for (who, thread) in self.objects.iter().enumerate() {
            let payer = request::payer(mem, threads.shares(), *thread);
            let payer = payer.map(|(share, is_client)| (share.get(), is_client));
            let expected = self.paper.payer(who);
            let expected = expected.map(|(share, is_client)| (share as u64, is_client));
            assert_eq!(payer, expected, "who pays for {who}");
            let request = request::load_raw_request(mem, *thread);
            let Some(job) = self.paper.workers[who].job else {
                assert_eq!(request.reply, 0, "{who} works on no request");
                continue;
            };
            assert_eq!(request.place, self.paper.place(who), "the place of {who}");
            // As many callers above it as its place says, there is the client. All of
            // them wait for an answer.
            let mut client = *thread;
            for _ in 0..request.place {
                let reply = request::load_raw_request(mem, client).reply;
                let caller = message::load_waiting(mem, PhysAddr::new(reply - 1));
                client = caller.unwrap();
                let state = load_state(mem, client);
                assert!(matches!(
                    state,
                    State::AwaitingAnswer | State::AwaitingFaultAnswer
                ));
            }
            assert_eq!(client, self.objects[job.client], "the client of {who}");
        }
    }
}

/// Picks an Endpoint.
fn pick_place(numbers: &mut Numbers) -> usize {
    usize::try_from(numbers.below(PLACES as u64)).unwrap()
}

/// Many Threads ask each other, change their shares and end each other's waits. After each
/// step the kernel and the model agree about every queue, every share, and who pays for
/// whom.
#[test]
fn the_kernel_does_the_same_as_the_model_on_paper() {
    let (seeds, count) = if cfg!(miri) { (1, 40) } else { (250, 50) };
    let mut seen: BTreeMap<&'static str, u32> = BTreeMap::new();
    let mut longest = 0;
    for seed in 1..=seeds {
        with_program(|program| {
            let numbers = &mut Numbers(0x51ab_c0de_77f1_0000 ^ seed);
            let mut both = Both::new(program, numbers);
            // Without answers for a while, chains get long.
            let answers = numbers.one_of(&[5, 10, 20, 50]);
            for step in 0..count {
                both.step(numbers, answers);
                if !cfg!(miri) {
                    let broken = both.program.broken_rule();
                    assert_eq!(broken, None, "seed {seed}, step {step}");
                }
                both.schedule();
                both.compare();
                both.pass_time(numbers);
                both.schedule();
                both.compare();
                let is_server = |who: &usize| both.paper.workers[*who].job.is_some();
                let places = (0..THREADS).filter(is_server);
                let most = places.map(|who| both.paper.place(who)).max();
                longest = longest.max(most.unwrap_or(0));
            }
            for (what, times) in both.paper.seen {
                *seen.entry(what).or_default() += times;
            }
        });
    }
    if !cfg!(miri) {
        assert_eq!(longest, 8);
        for (what, times) in &seen {
            assert!(*times >= 5, "{what}: {times}");
        }
        assert_eq!(seen.len(), 16, "{seen:?}");
    }
}
