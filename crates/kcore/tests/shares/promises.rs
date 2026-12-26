//! What the page promises, against hostile random programs.
//!
//! The hostile Threads do what a program can do that got no Shares: they ask each other and the
//! servers, compute, stop and start each other, and change their priorities. All amounts
//! together are at most 1,000.

use std::cell::Cell;

use crate::numbers::*;
use crate::os::*;

/// How many random programs each test runs. Each runs several times, see [`check`].
const PROGRAMS: u64 = 12;

/// How many periods each program runs for.
const PERIODS: u64 = if cfg!(miri) { 1 } else { 6 };

/// How many Threads there are, without the first program. Each has a Reply of its own.
const COUNT: usize = 8;

/// Where a Thread stands in its last call. All lists have an entry for each Thread.
struct Crowd {
    dice: Dice,
    /// This Thread and all after it are hostile. It never waits, so there is always harm.
    first: usize,
    /// Which Thread waits for an answer through the Reply of each Thread.
    clients: Vec<Option<usize>>,
    /// Whether each Thread waits for an answer.
    is_asking: Vec<bool>,
    /// How often each Thread has called or was stopped. It writes this into its messages, so
    /// an old message is no longer taken for a new one.
    calls: Vec<u64>,
    /// Whether the registers of each Thread show a message when it runs again.
    is_receiving: Vec<bool>,
}

impl Crowd {
    fn new(seed: u64, first: usize) -> Self {
        Self {
            dice: Dice(seed),
            first,
            clients: vec![None; COUNT + 1],
            is_asking: vec![false; COUNT + 1],
            calls: vec![0; COUNT + 1],
            is_receiving: vec![false; COUNT + 1],
        }
    }

    /// Notes what the current Thread sees now.
    fn look(&mut self, os: &Os) {
        let Some(current) = os.seen.current else {
            return;
        };
        self.is_asking[current] = false;
        let has_message = std::mem::take(&mut self.is_receiving[current]);
        if has_message && os.register(FORMAT.number) == 0 {
            let [client, calls] = [0, 1].map(|word| os.register(FORMAT.words[word]));
            let client = usize::try_from(client).unwrap();
            if self.is_asking[client] && self.calls[client] == calls {
                self.clients[current] = Some(client);
            }
        }
    }

    /// The current Thread makes this call. Notes what it changes.
    fn ask(&mut self, os: &mut Os, ask: Ask) {
        let current = os.seen.current.unwrap();
        let number = ask.0[FORMAT.number];
        match (number, Object::in_slot(ask.0[FORMAT.arguments[0]])) {
            (CALL, _) => self.is_asking[current] = true,
            (RECV | REPLY_RECV, _) => self.is_receiving[current] = true,
            (STOP, Some(Object::Thread(thread))) => {
                self.is_asking[thread] = false;
                self.is_receiving[thread] = false;
                self.calls[thread] += 1;
                for client in &mut self.clients {
                    client.take_if(|client| *client == thread);
                }
            }
            _ => {}
        }
        if matches!(number, REPLY | REPLY_RECV)
            && let Some(client) = self.clients[current].take()
        {
            self.is_asking[client] = false;
        }
        os.asks(ask);
        self.look(os);
    }

    /// A call at this Endpoint, with what [`Crowd::look`] needs in the message.
    fn call(&mut self, current: usize, endpoint: usize) -> Ask {
        self.calls[current] += 1;
        let words = [u64::try_from(current).unwrap(), self.calls[current]];
        call(endpoint).saying(words)
    }

    /// The current Thread computes for this time, but at most until the kernel is entered or
    /// the period ends.
    fn compute(&mut self, os: &mut Os, time: u64) {
        let until = os.seen.deadline.unwrap() - os.now;
        let rest = PERIOD - os.now % PERIOD;
        let time = time.min(until).min(rest);
        os.enter(os.now + time, &Cause::Timer, PLENTY);
        self.look(os);
    }

    /// The current Thread is hostile, and does something. The first Endpoints belong to this
    /// many servers of others.
    fn harm(&mut self, os: &mut Os, servers: usize) {
        let current = os.seen.current.unwrap();
        let other = self.first + self.dice.index(COUNT + 1 - self.first);
        let own = current - 1;
        let waits = current != self.first;
        let ask = match self.dice.below(20) {
            0..=2 => {
                let time = self.dice.one_of(&[1, 30, 500, PERIOD]);
                return self.compute(os, time);
            }
            3..=6 if waits => {
                let endpoint = self.dice.index(3);
                self.call(current, endpoint)
            }
            7 if self.clients[current].is_some() => reply(own),
            8..=10 if waits => {
                let endpoint = servers + self.dice.index(3 - servers);
                if self.clients[current].is_some() {
                    reply_recv(endpoint, own)
                } else {
                    recv(endpoint, own)
                }
            }
            11 => yield_now(),
            12 | 13 if other != current && other != self.first => stop(other),
            14 | 15 => set_priority(other, self.dice.one_of(&[0, 10, 20, 30, 62])),
            _ => start(other),
        };
        self.ask(os, ask);
    }
}

/// Divides an amount into three parts.
fn divide(dice: &mut Dice, amount: u64) -> [u64; 3] {
    let first = dice.below(amount + 1);
    let second = dice.below(amount - first + 1);
    [first, second, amount - first - second]
}

/// Thread 1 has this priority and is honest. All others are hostile.
fn against_the_crowd(dice: &mut Dice, priority: u64) -> Scene {
    let mut priorities = vec![priority];
    priorities.extend((1..COUNT).map(|_| dice.one_of(&[10, 20, 30])));
    let mut scene = scene(&priorities);
    scene.replies = COUNT;
    scene
}

/// "If all amounts together are at most 1,000: a share of which one Thread is always Ready or
/// Running gets its whole amount in each period, whatever all others do."
#[test]
fn a_thread_that_is_always_ready_gets_its_whole_share() {
    const HONEST: usize = 1;
    for seed in some(0..PROGRAMS) {
        let mut dice = Dice(seed);
        let priority = dice.one_of(&[0, 20, 63]);
        let scene = against_the_crowd(&mut dice, priority);
        let amount = dice.one_of(&[1, 50, 200, 500, 1000]);
        let [second, third, fourth] = divide(&mut dice, 1000 - amount);
        let shares = [(1, amount), (2, second), (3, third), (4, fourth)];
        let mut threads = vec![(HONEST, Some(1))];
        for hostile in 2..=COUNT {
            threads.push((hostile, dice.one_of(&[None, Some(2), Some(3), Some(4)])));
        }
        threads.sort_by_key(|(_, share)| share.is_some());
        check(&scene, |os| {
            os.begin(&shares, &threads);
            let mut crowd = Crowd::new(seed, 2);
            for period in 0..PERIODS {
                os.runs.clear();
                while os.time() < (period + 1) * PERIOD {
                    if os.seen.current != Some(HONEST) {
                        crowd.harm(os, 0);
                        continue;
                    }
                    // It stays Ready all the time.
                    match crowd.dice.below(4) {
                        0 => crowd.ask(os, signal(2)),
                        1 => crowd.ask(os, yield_now()),
                        _ => crowd.compute(os, 700),
                    }
                }
                let of_honest = os.runs.iter().filter(|(thread, _)| *thread == Some(HONEST));
                let got: u64 = of_honest.map(|(_, time)| time).sum();
                assert!(
                    got >= amount * PART,
                    "seed {seed}: {got} of {amount} in {period}"
                );
            }
        });
    }
}

/// "A server can always go on, although slowly if its own share is small." In each whole period
/// it can work for its own amount at least, even if its clients stop, or use up their shares.
/// So it finishes work for two and a half amounts before the fourth whole period begins.
#[test]
fn a_server_with_an_amount_always_finishes() {
    const SERVER: usize = 1;
    let finished = Cell::new(0);
    for seed in some(0..PROGRAMS) {
        let mut dice = Dice(1000 + seed);
        let priority = dice.one_of(&[0, 20, 40]);
        let scene = against_the_crowd(&mut dice, priority);
        let amount = dice.one_of(&[1, 20, 100, 200]);
        let [second, third, fourth] = divide(&mut dice, 1000 - amount);
        let shares = [(1, amount), (2, second), (3, third), (4, fourth)];
        let mut threads = vec![(SERVER, Some(1))];
        for hostile in 2..=COUNT {
            threads.push((hostile, Some(dice.one_of(&[2, 3, 4]))));
        }
        check(&scene, |os| {
            os.begin(&shares, &threads);
            let mut crowd = Crowd::new(seed, 2);
            let work = amount * PART * 5 / 2;
            // When the request came, and how long the server has worked on it.
            let mut request: Option<(u64, u64)> = None;
            let mut is_first = true;
            while os.time() < PERIODS * PERIOD {
                if let Some((begun, done)) = request {
                    let whole = (os.time() / PERIOD).saturating_sub(begun.div_ceil(PERIOD));
                    assert!(
                        whole <= 3,
                        "seed {seed}: {done} of {work} done since {begun}"
                    );
                }
                if os.seen.current != Some(SERVER) {
                    crowd.harm(os, 1);
                    continue;
                }
                let (begun, done) = match request {
                    Some(request) => request,
                    None if is_first => {
                        is_first = false;
                        crowd.ask(os, recv(0, 0));
                        continue;
                    }
                    None => (os.time(), 0),
                };
                if done < work {
                    let before = os.now;
                    crowd.compute(os, work - done);
                    request = Some((begun, done + os.now - before));
                } else {
                    request = None;
                    finished.set(finished.get() + 1);
                    // Its caller can be gone. Then this returns an error, and the server
                    // receives again without an answer.
                    crowd.ask(os, reply(0));
                    is_first = true;
                }
            }
        });
    }
    assert!(
        cfg!(miri) || finished.get() > 0,
        "nobody has asked the server"
    );
}

/// "So nobody pays for a server any more after getting the answer." Each Thread has a share of
/// its own here. That may only pay while the Thread itself runs, or waits for an answer.
#[test]
fn nobody_pays_for_a_server_after_the_answer() {
    for seed in some(0..PROGRAMS) {
        let mut dice = Dice(2000 + seed);
        let scene = against_the_crowd(&mut dice, 20);
        let amount = dice.one_of(&[1, 20, 120]);
        let shares: Vec<(u64, u64)> = (1..=8).map(|share| (share, amount)).collect();
        let threads: Vec<(usize, Option<u64>)> = (1..=COUNT)
            .zip(1..)
            .map(|(thread, share)| (thread, Some(share)))
            .collect();
        check(&scene, |os| {
            os.begin(&shares, &threads);
            let mut crowd = Crowd::new(seed, 1);
            let mut most = [0; COUNT + 1];
            for step in 0..if cfg!(miri) { 20 } else { 600 } {
                let (current, before) = (os.seen.current.unwrap(), os.now);
                let mut may_pay = crowd.is_asking.clone();
                may_pay[current] = true;
                let thread = 1 + step / 10 % COUNT;
                let is_question = step % 10 == 9;
                if is_question {
                    crowd.ask(os, time_used(u64::try_from(thread).unwrap()));
                } else {
                    crowd.harm(os, 0);
                }
                for (most, _) in most.iter_mut().zip(may_pay).filter(|(_, may_pay)| *may_pay) {
                    *most += os.now - before;
                }
                if is_question && os.seen.current == Some(current) {
                    let used = os.register(FORMAT.badge) / TICK;
                    let most = most[thread];
                    assert!(
                        used <= most,
                        "seed {seed}: {thread} pays for {used} of {most}"
                    );
                }
            }
        });
    }
}
