//! Waiting for the disk, but not for ever.
//!
//! Each command has a time of its own, and so has getting ready. They run at the same time.
//!
//! **With a clock,** the server sets one alarm, for the time that ends first. Then it sleeps, in
//! its loop or here. **Without one,** nobody would wake it. So it reads the counter of the
//! processor and looks at the disk again and again, and every 20 ms at whether there is a clock
//! again. That keeps the processor busy, but only while the disk works, and only between the end
//! of one clock and the start of the next.

use abi::SlotName;
use protocol::clock::{Answer, Moment, Request, SERVICE};
use protocol::programs::{self, ClockRate};
use protocol::{Name, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::client::Connection;
use runtime::root::{Root, RootCalls};

use crate::driver::{TAGS, Tag, Until, Wait};
use crate::signals::{ALARM, GONE, INTERRUPT, Signals};

/// How long the disk may take for a command, and to get ready, in thousandths of a second.
pub const TIME_LIMIT: u32 = 5_000;

/// How long a disk may take to get ready that asks for more, in thousandths of a second.
pub const LONGEST_START: u32 = 20_000;

/// The same if the server does nothing but a reset. The disk can still be on its way to being
/// ready because of an earlier driver, and must not be reset until then.
pub(crate) const LONGEST_RESET: u32 = 25_000;

/// How long the server sleeps between two looks at a disk that does not signal, in thousandths
/// of a second.
const STEP: u32 = 10;

/// How long the server goes on without a clock, before it looks for one again, in thousandths of
/// a second.
const SEARCH_STEP: u32 = 20;

/// How many clocks may go while the server waits, and how often one may signal too early. After
/// that, the server believes no clock any more until nothing is in progress, and counts by itself.
/// This is what keeps clocks that crash again and again, or go wrong, from making the time
/// endless.
const MOST_DOUBTS: u32 = 6;

/// How many times can run at once: one for each command, and one for getting ready.
const TIMERS: usize = TAGS + 1;

/// The time for getting ready, and for a reset.
pub(crate) const READY: usize = TAGS;

/// The moment at which a time has begun.
#[derive(Clone, Copy, Debug)]
enum Start {
    /// What the counter showed. It counts on while the server sleeps, or the server does not
    /// sleep.
    Counter(u64),
    /// The date, if the counter stands still while the processor sleeps. The clock may only know
    /// whole seconds.
    Date(Moment),
}

/// A time that runs.
#[derive(Clone, Copy, Debug)]
struct Timer {
    /// When it has begun.
    start: Start,
    /// How long it is, in thousandths of a second.
    limit: u32,
    /// With a date: how much has passed at least, as far as the server has noticed.
    passed: u64,
    /// The same at the moment at which the alarm was set. `None` if the time has begun later.
    before: Option<u64>,
}

/// The alarm that is set at the clock.
#[derive(Clone, Copy, Debug)]
struct Alarm {
    /// After how many thousandths of a second it signals, from when it was set.
    milliseconds: u32,
    /// Whether a time ends with it. Otherwise the server only wants to look at the disk.
    ends_time: bool,
}

/// Whether the server can sleep now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rest {
    /// Yes: whatever happens, something signals in time.
    Sleep,
    /// No, because there is no clock. It must call [`Patience::count`] and look again.
    Look,
}

/// Measures how long the disk takes.
#[derive(Debug)]
pub struct Patience<S, C = SystemCalls> {
    /// The Notification, and the counter.
    signals: S,
    /// Finds the clock.
    root: Root<C>,
    /// How fast the counter runs.
    rate: ClockRate,
    /// The slot for the capability of the clock. Nobody else uses it.
    slot: SlotName,
    /// The capability that goes to the clock.
    notification: SlotName,
    /// The clock to which the server is connected.
    clock: Option<ProgramNumber>,
    /// The times that run.
    timers: [Option<Timer>; TIMERS],
    /// The alarm that is set.
    alarm: Option<Alarm>,
    /// Without a clock: what the counter showed at the last search for one.
    searched: Option<u64>,
    /// How often a clock has gone or was wrong, since nothing was in progress.
    doubts: u32,
    /// Whether a program has ended that the server watches, and nobody has asked which one.
    somebody_ended: bool,
}

impl<S: Signals, C: RootCalls> Patience<S, C> {
    /// Asks nobody for anything yet.
    ///
    /// - `slot` is an empty slot for the capability of the clock.
    /// - `notification` is a capability for the Notification of the server, with the badge
    ///   [`ALARM`].
    pub const fn new(
        root: Root<C>,
        signals: S,
        rate: ClockRate,
        slot: SlotName,
        notification: SlotName,
    ) -> Self {
        Self {
            signals,
            root,
            rate,
            slot,
            notification,
            clock: None,
            timers: [None; TIMERS],
            alarm: None,
            searched: None,
            doubts: 0,
            somebody_ended: false,
        }
    }

    /// Lets the time of a command begin, or that for [`READY`].
    pub(crate) fn begin(&mut self, which: Tag, limit: u32) {
        let start = self.start();
        if let Some(timer) = self.timers.get_mut(which) {
            *timer = Some(Timer {
                start,
                limit,
                passed: 0,
                before: None,
            });
        }
    }

    /// Ends a time.
    pub(crate) fn end(&mut self, which: Tag) {
        if let Some(timer) = self.timers.get_mut(which) {
            *timer = None;
        }
    }

    /// Returns whether this time runs.
    pub(crate) fn runs(&self, which: Tag) -> bool {
        self.timers.get(which).is_some_and(Option::is_some)
    }

    /// Returns which times are over.
    pub(crate) fn over(&mut self) -> [bool; TIMERS] {
        if self.is_idle() {
            return [false; TIMERS];
        }
        let now = self.signals.counter();
        self.timers.map(|timer| {
            timer.is_some_and(|timer| self.passed(&timer, now) >= u64::from(timer.limit))
        })
    }

    /// Returns whether no time runs.
    fn is_idle(&self) -> bool {
        self.timers.iter().all(Option::is_none)
    }

    /// Returns how much of a time has passed at least, in thousandths of a second. `now` is what
    /// the counter shows.
    fn passed(&self, timer: &Timer, now: u64) -> u64 {
        match timer.start {
            Start::Counter(start) => self.counted(start, now),
            Start::Date(_) => timer.passed,
        }
    }

    /// Returns how much time is between two values of the counter, in thousandths of a second.
    fn counted(&self, start: u64, now: u64) -> u64 {
        let counted = now.saturating_sub(start);
        let passed = u128::from(counted) * 1_000 / u128::from(self.rate.per_second.max(1));
        u64::try_from(passed).unwrap_or(u64::MAX)
    }

    /// Returns the moment that it is now.
    fn start(&mut self) -> Start {
        if !self.rate.is_steady && self.has_clock() {
            // The first one may have ended long ago.
            for _ in 0..2 {
                match self.now() {
                    Some(now) => return Start::Date(now),
                    None => self.clock = None,
                }
                if !self.has_clock() {
                    break;
                }
            }
            // Without a date, it cannot sleep.
            self.clock = None;
        }
        Start::Counter(self.signals.counter())
    }

    /// Lets all times begin anew, because there is another clock or none.
    fn begin_anew(&mut self) {
        if self.is_idle() {
            return;
        }
        let start = self.start();
        for timer in self.timers.iter_mut().flatten() {
            timer.start = start;
            timer.passed = 0;
            timer.before = None;
        }
    }

    /// Makes sure that the server looks at the disk again in time: when the first time is over,
    /// and for [`Until::Change`] after 10 ms. If no time runs, this ends the alarm.
    pub(crate) fn prepare(&mut self, until: Until) -> Rest {
        if self.is_idle() {
            self.doubts = 0;
            self.searched = None;
            if self.alarm.take().is_some() {
                // If the clock has ended, so has its alarm.
                let _ = self.ask(&Request::Alarm { milliseconds: 0 });
            }
            return Rest::Sleep;
        }
        while self.searched.is_none() {
            let had_clock = self.clock.is_some();
            if !self.has_clock() {
                self.searched = Some(self.signals.counter());
                break;
            }
            if !had_clock && !self.rate.is_steady {
                // The dates of two clocks need not agree, and before, there was perhaps none.
                self.begin_anew();
            }
            if self.clock.is_some() && self.set_alarm(until) {
                return Rest::Sleep;
            }
            self.lose_clock();
        }
        Rest::Look
    }

    /// Sets the alarm, unless the one that is set comes early enough. Returns `false` if the clock
    /// does not do it.
    fn set_alarm(&mut self, until: Until) -> bool {
        let now = self.signals.counter();
        let running = self.timers.iter().flatten();
        let rests = running.map(|timer| {
            let rest = u64::from(timer.limit).saturating_sub(self.passed(timer, now));
            u32::try_from(rest).unwrap_or(timer.limit)
        });
        let rest = rests.min().unwrap_or(TIME_LIMIT).max(1);
        let (milliseconds, ends_time) = match until {
            Until::Change if rest > STEP => (STEP, false),
            _ => (rest, true),
        };
        // A time that has begun after the alarm was set can end before it only if it is shorter.
        let shortest = self.timers.iter().flatten().map(|timer| timer.limit).min();
        let latest = match until {
            Until::Change => milliseconds,
            Until::Interrupt => shortest.unwrap_or(milliseconds),
        };
        if self.alarm.is_some_and(|alarm| alarm.milliseconds <= latest) {
            return true;
        }
        if self.ask(&Request::Alarm { milliseconds }).is_none() {
            return false;
        }
        for timer in self.timers.iter_mut().flatten() {
            timer.before = Some(timer.passed);
        }
        self.alarm = Some(Alarm {
            milliseconds,
            ends_time,
        });
        true
    }

    /// Takes signals that have come. Every signal of the server must arrive here, whoever has
    /// waited for it.
    pub(crate) fn hear(&mut self, bits: u64) {
        if bits & INTERRUPT != 0 {
            self.signals.acknowledge();
        }
        if bits & GONE != 0 {
            self.somebody_ended = true;
            // The answer says at once whether the clock is the one.
            if self
                .clock
                .is_some_and(|clock| self.root.watch(clock).is_err())
            {
                self.lose_clock();
            }
        }
        if bits & ALARM != 0
            && let Some(alarm) = self.alarm.take()
            && !self.rate.is_steady
            && self.take_dates(alarm).is_none()
        {
            self.lose_clock();
        }
    }

    /// Finds out from the date how much of each time has passed. `alarm` seems to have come.
    /// `None` if the clock has gone.
    fn take_dates(&mut self, alarm: Alarm) -> Option<()> {
        if self.is_idle() {
            return Some(());
        }
        let now = self.now()?;
        let (mut fits, mut is_early) = (false, false);
        for timer in self.timers.iter_mut().flatten() {
            let Start::Date(start) = timer.start else {
                continue;
            };
            let seconds = now.seconds().saturating_sub(start.seconds());
            // Both dates can have left out nearly a second.
            let at_least = seconds.saturating_sub(1).saturating_mul(1_000);
            let less_than = seconds.saturating_add(1).saturating_mul(1_000);
            timer.passed = timer.passed.max(at_least);
            // The alarm says it more exactly. But a signal can come without a reason, for example
            // after `listen`. Then the date does not fit.
            if let Some(before) = timer.before.take().filter(|_| alarm.ends_time) {
                let passed = before.saturating_add(alarm.milliseconds.into());
                if passed < less_than {
                    timer.passed = timer.passed.max(passed);
                    fits = true;
                } else {
                    is_early = true;
                }
            }
        }
        if is_early && !fits {
            self.doubt();
        }
        Some(())
    }

    /// Notes that a clock was wrong or has gone. After too many times, the server goes on without
    /// one.
    fn doubt(&mut self) {
        self.doubts = self.doubts.saturating_add(1);
        if self.doubts == MOST_DOUBTS {
            // The dates mean nothing without a clock.
            self.clock = None;
            self.alarm = None;
            self.begin_anew();
        }
    }

    /// Forgets the clock, because it has gone or does not answer. All times begin anew, with
    /// another clock or without.
    fn lose_clock(&mut self) {
        self.clock = None;
        self.alarm = None;
        if self.doubts < MOST_DOUBTS {
            self.doubt();
        }
        if self.doubts < MOST_DOUBTS {
            self.begin_anew();
        }
    }

    /// Lets others run for a moment, while there is no clock.
    pub(crate) fn count(&mut self) {
        self.signals.rest();
        let now = self.signals.counter();
        let is_time = self
            .searched
            .is_none_or(|searched| self.counted(searched, now) >= SEARCH_STEP.into());
        if is_time && self.doubts < MOST_DOUBTS {
            self.searched = Some(now);
            if self.has_clock() {
                self.searched = None;
                // The page wants the full time after a change of the clock.
                self.begin_anew();
            }
        }
    }

    /// Waits a moment for the disk, outside of the loop of the server.
    pub(crate) fn pause(&mut self, until: Until) {
        match self.prepare(until) {
            Rest::Sleep => match self.signals.wait() {
                Some(bits) => self.hear(bits),
                None => {
                    self.doubts = MOST_DOUBTS;
                    self.clock = None;
                    self.alarm = None;
                    self.begin_anew();
                }
            },
            Rest::Look => self.count(),
        }
    }

    /// Returns whether a program has ended that the server watches, since the last call. The
    /// signal for it is used up.
    pub(crate) const fn take_ended(&mut self) -> bool {
        core::mem::replace(&mut self.somebody_ended, false)
    }

    /// Returns whether there is a clock. Connects to it if necessary.
    fn has_clock(&mut self) -> bool {
        self.doubts < MOST_DOUBTS && (self.clock.is_some() || self.connect().is_some())
    }

    /// Connects to the clock that runs now.
    fn connect(&mut self) -> Option<()> {
        // After the end of the clock, the slot is empty already.
        { self.root.calls() }.delete(self.slot);
        let name = Name::new(SERVICE)?;
        let request = programs::Request::Connect { name };
        let root = self.root.connection();
        let answer = root.ask_for_capability(&request, self.slot).ok()?;
        let programs::Answer::Connect { server, .. } = answer else {
            return None;
        };
        // Before the first alarm. Otherwise nobody would say that it does not come any more.
        self.root.watch(server).ok()?;
        let notification = self.notification;
        self.ask(&Request::Listen { notification })?;
        self.clock = Some(server);
        Some(())
    }

    /// Asks the clock. `None` if it has ended, or does not do it.
    fn ask(&self, request: &Request) -> Option<Answer> {
        let clock = Connection::with_calls(self.root.calls(), self.slot, None);
        clock.ask(request).ok()
    }

    /// Asks the clock for the date.
    fn now(&self) -> Option<Moment> {
        match self.ask(&Request::Now)? {
            Answer::Now(moment) => Some(moment),
            _ => None,
        }
    }
}

/// Waits for [`READY`].
impl<S: Signals, C: RootCalls> Wait for Patience<S, C> {
    fn wait(&mut self, until: Until) -> bool {
        self.pause(until);
        let [.., is_over] = self.over();
        !is_over
    }
}
