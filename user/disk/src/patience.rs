//! Waiting for the device, but not for ever.
//!
//! **With a clock,** the server sets an alarm and sleeps until something signals. **Without one,**
//! it reads the counter of the processor and looks at the disk again and again, and every 20 ms
//! at whether there is a clock again. That keeps the processor busy, but only for the length of
//! one request, and only between the end of one clock and the start of the next.

use abi::SlotName;
use protocol::clock::{Answer, Moment, Request, SERVICE};
use protocol::programs::{self, ClockRate};
use protocol::{Name, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::client::Connection;
use runtime::root::{Root, RootCalls};

use crate::hardware::{ALARM, GONE, INTERRUPT, Signals};

/// How long the disk may take for a request, in thousandths of a second.
pub const TIME_LIMIT: u32 = 5_000;

/// How long the server sleeps between two looks at a disk that does not signal, in thousandths
/// of a second.
const STEP: u32 = 10;

/// How long the server goes on without a clock, before it looks for one again, in thousandths of
/// a second.
const SEARCH_STEP: u32 = 20;

/// How long all alarms of one request may be together, in thousandths of a second. After that, the
/// server believes no clock any more, and counts by itself. This is what keeps clocks that crash
/// again and again, or go wrong, from making a request endless.
const MOST_ALARMS: u32 = 6 * TIME_LIMIT;

/// How much of that a clock costs that has gone, in thousandths of a second.
const LOST_CLOCK: u32 = 1_000;

/// What the server waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    /// An interrupt.
    Interrupt,
    /// Something of which the device does not tell, so the server looks at it every 10 ms.
    Change,
}

/// The moment at which the time of a request has begun.
#[derive(Clone, Copy, Debug)]
enum Start {
    /// What the counter showed, if it is steady.
    Counter(u64),
    /// The date. The clock may only know whole seconds.
    Date(Moment),
}

/// How the time of a request is measured.
#[derive(Clone, Copy, Debug)]
enum Measure {
    /// With alarms.
    Alarms(Start),
    /// With the counter alone, which then runs, because the processor never sleeps meanwhile.
    Counter {
        /// What it showed at the start.
        start: u64,
        /// What it showed at the last search for a clock.
        searched: u64,
    },
}

/// Waits for the device, for 5 seconds at most in each request.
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
    /// How the time of the request is measured. `None` before the server has waited.
    measure: Option<Measure>,
    /// The alarm that is set, and for what.
    alarm: Option<Until>,
    /// How long all alarms of the request are together, in thousandths of a second.
    alarms: u32,
    /// Whether a program has ended that the server watches.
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
            measure: None,
            alarm: None,
            alarms: 0,
            somebody_ended: false,
        }
    }

    /// Waits until the disk may have changed. Returns `false` if the time of the request is over.
    /// The caller then looks at the disk once more.
    ///
    /// It can return `true` without a reason, but not for ever. The time of a request begins with
    /// the first call after [`end`](Self::end).
    pub fn wait(&mut self, until: Until) -> bool {
        let measure = match self.measure {
            Some(measure) => measure,
            None => self.begin(),
        };
        match measure {
            Measure::Alarms(start) => {
                let result = self.sleep(start, until);
                // The clock has gone. The time begins anew, with another one or without.
                result.unwrap_or_else(|| {
                    self.clock = None;
                    self.alarm = None;
                    self.measure = None;
                    self.alarms = self.alarms.saturating_add(LOST_CLOCK);
                    true
                })
            }
            Measure::Counter { start, searched } => self.count(start, searched),
        }
    }

    /// Ends the time of a request, and its alarm. The next request has all of its time again.
    pub fn end(&mut self) {
        if self.alarm.take().is_some() {
            // If the clock has ended, so has its alarm.
            let _ = self.ask(&Request::Alarm { milliseconds: 0 });
        }
        self.measure = None;
        self.alarms = 0;
    }

    /// Returns whether a program has ended that the server watches, since the last call. The
    /// signal for it is used up.
    pub const fn take_ended(&mut self) -> bool {
        core::mem::replace(&mut self.somebody_ended, false)
    }

    /// Allows the next interrupt.
    pub fn acknowledge(&mut self) {
        self.signals.acknowledge();
    }

    /// Starts to measure the time.
    fn begin(&mut self) -> Measure {
        let start = (self.alarms < MOST_ALARMS).then(|| self.begin_with_clock());
        let measure = match start.flatten() {
            Some(start) => Measure::Alarms(start),
            None => {
                let now = self.signals.counter();
                Measure::Counter {
                    start: now,
                    searched: now,
                }
            }
        };
        self.measure = Some(measure);
        measure
    }

    /// Connects to the clock if necessary, and returns what time it is. `None` without a clock.
    fn begin_with_clock(&mut self) -> Option<Start> {
        if self.clock.is_none() {
            self.connect()?;
        }
        if self.rate.is_steady {
            return Some(Start::Counter(self.signals.counter()));
        }
        // The first one may have ended long ago.
        let now = self.now().or_else(|| {
            self.connect()?;
            self.now()
        });
        now.map(Start::Date)
    }

    /// Connects to the clock that runs now.
    fn connect(&mut self) -> Option<()> {
        self.clock = None;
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

    /// Sleeps until something signals. Returns whether there is time left, or `None` if the clock
    /// has gone.
    fn sleep(&mut self, start: Start, until: Until) -> Option<bool> {
        if self.alarm.is_none() {
            let (at_least, _) = self.passed(start)?;
            let rest = u64::from(TIME_LIMIT).saturating_sub(at_least);
            let rest = u32::try_from(rest).unwrap_or(TIME_LIMIT);
            if rest == 0 {
                return Some(false);
            }
            let milliseconds = match until {
                Until::Interrupt => rest,
                Until::Change => rest.min(STEP),
            };
            self.alarms = self.alarms.saturating_add(milliseconds);
            if self.alarms > MOST_ALARMS {
                return None;
            }
            self.ask(&Request::Alarm { milliseconds })?;
            self.alarm = Some(until);
        }

        let bits = self.signals.wait()?;
        if bits & INTERRUPT != 0 {
            self.signals.acknowledge();
        }
        if bits & GONE != 0 {
            self.somebody_ended = true;
            // The answer says at once whether the clock is the one.
            if self
                .clock
                .is_none_or(|clock| self.root.watch(clock).is_err())
            {
                return None;
            }
        }
        if bits & ALARM != 0 {
            // A signal can come without a reason, for example after `listen`.
            let alarm = self.alarm.take();
            let (at_least, less_than) = self.passed(start)?;
            let limit = u64::from(TIME_LIMIT);
            let is_alarm = alarm == Some(Until::Interrupt) && less_than > limit;
            return Some(at_least < limit && !is_alarm);
        }
        // A disk that interrupts all the time gets no more time for it. With a counter that is
        // not steady, the alarm must do.
        Some(match start {
            Start::Counter(start) => self.counted(start) < TIME_LIMIT.into(),
            Start::Date(_) => true,
        })
    }

    /// Returns how much time has passed at least, and less than how much, in thousandths of a
    /// second. `None` if the clock has gone.
    fn passed(&mut self, start: Start) -> Option<(u64, u64)> {
        Some(match start {
            Start::Counter(start) => {
                let passed = self.counted(start);
                (passed, passed.saturating_add(1))
            }
            Start::Date(start) => {
                let seconds = self.now()?.seconds().saturating_sub(start.seconds());
                // Both dates can have left out nearly a second.
                let in_thousandths = |seconds: u64| seconds.saturating_mul(1_000);
                (
                    in_thousandths(seconds.saturating_sub(1)),
                    in_thousandths(seconds.saturating_add(1)),
                )
            }
        })
    }

    /// Returns how much time the counter has counted since `start`, in thousandths of a second.
    fn counted(&mut self, start: u64) -> u64 {
        let counted = self.signals.counter().saturating_sub(start);
        let passed = u128::from(counted) * 1_000 / u128::from(self.rate.per_second.max(1));
        u64::try_from(passed).unwrap_or(u64::MAX)
    }

    /// Lets others run for a moment. Returns whether there is time left.
    fn count(&mut self, start: u64, searched: u64) -> bool {
        self.signals.rest();
        if self.counted(start) >= TIME_LIMIT.into() {
            return false;
        }
        if self.counted(searched) >= SEARCH_STEP.into() {
            let searched = self.signals.counter();
            self.measure = Some(Measure::Counter { start, searched });
            if self.alarms < MOST_ALARMS
                && let Some(start) = self.begin_with_clock()
            {
                self.measure = Some(Measure::Alarms(start));
            }
        }
        true
    }
}
