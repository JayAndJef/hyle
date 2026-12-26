//! The time of the driver: the counter of the processor, and an alarm at the clock.
//!
//! The program can have one alarm at `clock`, which signals once. If the clock ends, the root
//! program signals instead, because the program watches it.
//!
//! **On some computers, the counter stands still while the processor sleeps.** Then the time of an
//! alarm says how long the program has slept. But the signal of an old alarm can come after a new
//! one was set, and nobody can tell which one it was. So there, a long alarm consists of many
//! short ones, and such a signal makes the time wrong by a tenth of a second at most.

use abi::SlotName;
use protocol::ProgramNumber;
use protocol::clock::{Answer, Request, SERVICE};
use protocol::programs::ClockRate;
use runtime::client::Connection;
use runtime::root::{Root, RootCalls};

use crate::calls::connect;

/// How long an alarm is at most if the counter can stand still, in thousandths of a second.
const STEP: u32 = 100;

/// The counter of the processor. The program has the real one, and a test an imitation.
pub trait Counter {
    /// Reads it.
    fn read(&mut self) -> u64;

    /// Lets others run for a moment.
    fn rest(&mut self);
}

/// The alarm that is set.
#[derive(Clone, Copy, Debug)]
struct Alarm {
    /// When all of it is over.
    end: u64,
    /// When the clock signals next.
    step: u64,
}

/// Measures time, and wakes the program.
#[derive(Debug)]
pub struct Clock<T, C> {
    /// The counter.
    counter: T,
    /// Finds the clock.
    root: Root<C>,
    /// How fast the counter runs.
    rate: ClockRate,
    /// The slot for the capability of the clock. Nobody else uses it.
    slot: SlotName,
    /// The capability that goes to the clock.
    notification: SlotName,
    /// What the counter has shown at the start.
    start: u64,
    /// How much time has passed while the counter stood still, in millionths of a second.
    slept: u64,
    /// The clock to which the program is connected.
    server: Option<ProgramNumber>,
    /// The alarm that is set.
    alarm: Option<Alarm>,
}

impl<T: Counter, C: RootCalls> Clock<T, C> {
    /// Asks nobody for anything yet.
    ///
    /// - `slot` is an empty slot for the capability of the clock.
    /// - `notification` is a capability for the Notification of the program, with the badge that
    ///   stands for the alarm.
    pub fn new(
        root: Root<C>,
        mut counter: T,
        rate: ClockRate,
        slot: SlotName,
        notification: SlotName,
    ) -> Self {
        let start = counter.read();
        Self {
            counter,
            root,
            rate,
            slot,
            notification,
            start,
            slept: 0,
            server: None,
            alarm: None,
        }
    }

    /// Returns how much time has passed since the start, in millionths of a second.
    pub fn now(&mut self) -> u64 {
        let counted = u128::from(self.counter.read().saturating_sub(self.start));
        let passed = counted * 1_000_000 / u128::from(self.rate.per_second.max(1));
        let passed = u64::try_from(passed).unwrap_or(u64::MAX);
        passed.saturating_add(self.slept)
    }

    /// Notes that at least this time has come, whatever the counter shows.
    fn has_come(&mut self, time: u64) {
        let now = self.now();
        self.slept = self.slept.saturating_add(time.saturating_sub(now));
    }

    /// Lets at least so many thousandths of a second pass.
    pub fn pause(&mut self, milliseconds: u32) {
        let end = self.now().saturating_add(u64::from(milliseconds) * 1_000);
        if self.is_connected() {
            if self.ask(&Request::Sleep { milliseconds }).is_some() {
                self.has_come(end);
                return;
            }
            self.lose();
        }
        // Without a clock, nobody would wake the program. While it does not sleep, the counter
        // runs.
        while self.now() < end {
            self.counter.rest();
        }
    }

    /// Sets the alarm, in thousandths of a second from now. 0 ends it. Returns `false` if there is
    /// no clock.
    pub fn set_alarm(&mut self, milliseconds: u32) -> bool {
        // The clock can have ended since the last request. The second attempt is for its successor.
        for _ in 0..2 {
            if !self.is_connected() {
                return false;
            }
            let now = self.now();
            let step = self.step(milliseconds);
            let alarm = Request::Alarm { milliseconds: step };
            if self.ask(&alarm).is_some() {
                let after = |time: u32| now.saturating_add(u64::from(time) * 1_000);
                self.alarm = (milliseconds != 0).then(|| Alarm {
                    end: after(milliseconds),
                    step: after(step),
                });
                return true;
            }
            self.lose();
        }
        false
    }

    /// Returns how much of an alarm the clock gets at once.
    fn step(&self, milliseconds: u32) -> u32 {
        if self.rate.is_steady {
            milliseconds
        } else {
            milliseconds.min(STEP)
        }
    }

    /// Takes the signal of the clock, and returns whether the alarm is over. Otherwise it is set
    /// again. If that fails, this returns `true` too, so the driver sets it again itself.
    pub fn hear_alarm(&mut self) -> bool {
        let Some(alarm) = self.alarm else {
            return false;
        };
        if !self.rate.is_steady {
            self.has_come(alarm.step);
        }
        let rest = alarm.end.saturating_sub(self.now()).div_ceil(1_000);
        let rest = u32::try_from(rest).unwrap_or(u32::MAX);
        if rest == 0 || !self.set_alarm(rest) {
            self.alarm = None;
            return true;
        }
        false
    }

    /// Takes the signal of the root program that a program has ended. Returns whether it was the
    /// clock.
    pub fn hear_end(&mut self) -> bool {
        // The program watches nobody else. But a signal can come without a reason.
        while let Ok(Some(_)) = self.root.next_gone() {}
        let Some(server) = self.server else {
            return false;
        };
        let has_ended = self.root.watch(server).is_err();
        if has_ended {
            self.lose();
        }
        has_ended
    }

    /// Forgets the clock and its alarm.
    const fn lose(&mut self) {
        self.server = None;
        self.alarm = None;
    }

    /// Returns whether there is a clock. Connects to it if necessary.
    fn is_connected(&mut self) -> bool {
        self.server.is_some() || self.connect().is_some()
    }

    /// Connects to the clock that runs now.
    fn connect(&mut self) -> Option<()> {
        let server = connect(&self.root, SERVICE, self.slot).ok()?;
        // Before the first alarm. Otherwise nobody would say that it does not come any more.
        self.root.watch(server).ok()?;
        let notification = self.notification;
        self.ask(&Request::Listen { notification })?;
        self.server = Some(server);
        Some(())
    }

    /// Asks the clock. `None` if it has ended, or does not do it.
    fn ask(&self, request: &Request) -> Option<Answer> {
        let clock = Connection::with_calls(self.root.calls(), self.slot, None);
        clock.ask(request).ok()
    }
}
