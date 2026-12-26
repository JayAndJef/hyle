//! The time: how much of it has passed, an alarm that ends a wait, and the date.
//!
//! The counter of the processor says how much has passed, and `clock` wakes the server. The counter
//! of some processors stands still while they sleep. Then only the alarms say more: when one comes,
//! at least its time has passed. So a limit can end late there, but never too early.
//!
//! **Without a clock, nobody wakes the server.** It connects anew each time that it needs one. So
//! it finds a clock that `init` has started again. If a driver hangs meanwhile, the server notices
//! that only when the next message comes.

use abi::SlotName;
use protocol::clock::{Answer, Moment, Request, SERVICE};
use protocol::programs::{self, ClockRate};
use protocol::{Name, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::client::Connection;
use runtime::root::{Root, RootCalls};

/// The bit for the end of a program that the server watches.
pub const GONE: u64 = 1 << 0;

/// The bit for the alarm at the clock.
pub const ALARM: u64 = 1 << 1;

/// What the server needs to know about time.
pub trait Time {
    /// Returns the time in thousandths of a second, since any moment. It never goes back.
    fn now(&mut self) -> u64;

    /// Makes sure that somebody signals [`ALARM`] after at most so many thousandths of a second.
    /// Returns whether that will happen.
    fn wake_in(&mut self, milliseconds: u32) -> bool;

    /// Takes signals that have come.
    fn hear(&mut self, bits: u64);

    /// Returns the seconds since 1970, if there is a clock, and how many minutes local time is
    /// ahead.
    fn date(&mut self) -> (Option<u64>, i16);
}

/// An alarm that is set.
#[derive(Clone, Copy, Debug)]
struct Alarm {
    /// When it comes, in thousandths of a second as from [`Time::now`].
    due: u64,
    /// Whether nothing else can have signalled since then that looks the same.
    is_certain: bool,
}

/// The server `clock`, and the counter of the processor.
#[derive(Debug)]
pub struct Watch<N, C = SystemCalls> {
    /// Finds the clock.
    root: Root<C>,
    /// Reads the counter.
    counter: N,
    /// How fast it runs.
    rate: ClockRate,
    /// What it has shown last.
    counted: u64,
    /// How many of its steps have passed at least.
    passed: u128,
    /// The slot for the capability of the clock. Nobody else uses it.
    slot: SlotName,
    /// The capability that goes to the clock.
    notification: SlotName,
    /// The clock to which the server is connected.
    clock: Option<ProgramNumber>,
    /// Whether this clock has signalled already. It does so once by itself at the start.
    has_signalled: bool,
    /// The alarm.
    alarm: Option<Alarm>,
}

impl<N: FnMut() -> u64, C: RootCalls> Watch<N, C> {
    /// Asks nobody for anything yet. The server must hear of the end of other programs already.
    ///
    /// - `counter` reads the counter, which runs as `rate` says.
    /// - `slot` is an empty slot for the capability of the clock.
    /// - `notification` is a capability for the Notification of the server, with the badge
    ///   [`ALARM`].
    pub fn new(
        root: Root<C>,
        mut counter: N,
        rate: ClockRate,
        slot: SlotName,
        notification: SlotName,
    ) -> Self {
        Self {
            root,
            counted: counter(),
            counter,
            rate,
            passed: 0,
            slot,
            notification,
            clock: None,
            has_signalled: false,
            alarm: None,
        }
    }

    /// Returns how many steps the counter makes in a second.
    fn steps(&self) -> u128 {
        u128::from(self.rate.per_second.max(1))
    }

    /// Forgets the clock, and its alarm with it.
    const fn lose_clock(&mut self) {
        self.clock = None;
        self.alarm = None;
    }

    /// Connects to the clock that runs now, unless there is one already.
    fn connect(&mut self) -> Option<()> {
        if self.clock.is_some() {
            return Some(());
        }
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
        self.ask_now(&Request::Listen { notification })?;
        self.clock = Some(server);
        self.has_signalled = false;
        Some(())
    }

    /// Asks the clock to which the server is connected.
    fn ask_now(&self, request: &Request) -> Option<Answer> {
        let clock = Connection::with_calls(self.root.calls(), self.slot, None);
        clock.ask(request).ok()
    }

    /// Asks the clock. If it has ended, asks the next one. `None` if there is none.
    fn ask(&mut self, request: &Request) -> Option<Answer> {
        for _ in 0..2 {
            self.connect()?;
            if let Some(answer) = self.ask_now(request) {
                return Some(answer);
            }
            self.lose_clock();
        }
        None
    }
}

impl<N: FnMut() -> u64, C: RootCalls> Time for Watch<N, C> {
    fn now(&mut self) -> u64 {
        let counted = (self.counter)();
        let more = counted.saturating_sub(self.counted);
        self.counted = counted;
        self.passed = self.passed.saturating_add(more.into());
        let milliseconds = self.passed.saturating_mul(1_000).checked_div(self.steps());
        u64::try_from(milliseconds.unwrap_or(0)).unwrap_or(u64::MAX)
    }

    fn wake_in(&mut self, milliseconds: u32) -> bool {
        let due = self.now().saturating_add(milliseconds.into());
        if self.alarm.is_some_and(|alarm| alarm.due <= due) {
            // The server looks again then, and sets the next one.
            return true;
        }
        // 0 would end the alarm.
        let milliseconds = milliseconds.max(1);
        if self.ask(&Request::Alarm { milliseconds }).is_none() {
            return false;
        }
        self.alarm = Some(Alarm {
            due,
            is_certain: self.has_signalled,
        });
        true
    }

    fn hear(&mut self, bits: u64) {
        // The answer says at once whether the clock is the one that has ended.
        if bits & GONE != 0
            && let Some(clock) = self.clock
            && self.root.watch(clock).is_err()
        {
            self.lose_clock();
        }
        if bits & ALARM == 0 {
            return;
        }
        self.has_signalled = true;
        let alarm = self.alarm.take();
        if let Some(Alarm { due, .. }) = alarm.filter(|alarm| alarm.is_certain)
            && !self.rate.is_steady
        {
            let steps = u128::from(due).saturating_mul(self.steps());
            self.passed = self.passed.max(steps.div_ceil(1_000));
        }
    }

    fn date(&mut self) -> (Option<u64>, i16) {
        let seconds = match self.ask(&Request::Now) {
            Some(Answer::Now(moment)) => Some(Moment::seconds(moment)),
            _ => None,
        };
        let minutes = match self.ask(&Request::Zone) {
            Some(Answer::Zone(zone)) => zone.minutes(),
            _ => 0,
        };
        (seconds, minutes)
    }
}
