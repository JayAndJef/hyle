//! The time of a driver that is a client of another server: the counter of the processor, and an
//! alarm at the clock. `usb` and `virtio-net` use it. The tests are in `user/usb/tests/clock.rs`.
//!
//! The program can have one alarm at `clock`, which signals once. If the clock ends, the root
//! program signals instead, because the program watches it.
//!
//! **On some computers, the counter stands still while the processor sleeps.** Then only the
//! signal of an alarm says how much time has passed. So the program must know which alarm it was.
//! Before it sets a new one there, it ends the old one, and drops a signal that has come already.
#![no_std]
#![forbid(unsafe_code)]

use abi::SlotName;
use protocol::clock::{Answer, Request, SERVICE};
use protocol::programs::{self, ClockRate};
use protocol::{Error, Failure, Name, ProgramNumber};
use runtime::client::Connection;
use runtime::root::{Root, RootCalls};

/// The counter of the processor, and the signals of the program. The program has the real ones, and
/// a test imitations.
pub trait Counter {
    /// Reads the counter.
    fn read(&mut self) -> u64;

    /// Lets others run for a moment.
    fn rest(&mut self);

    /// Drops the signal of the clock, if it has come already. All other signals stay.
    fn drop_alarm(&mut self);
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
    /// When the alarm comes that is set.
    alarm: Option<u64>,
    /// Whether the clock can have signalled since the program has heard it the last time.
    can_signal: bool,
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
            can_signal: false,
        }
    }

    /// Returns the counter.
    pub const fn counter(&mut self) -> &mut T {
        &mut self.counter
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
            if self.end_alarm().is_some() {
                let end = self.now().saturating_add(u64::from(milliseconds) * 1_000);
                if self.ask(&Request::Alarm { milliseconds }).is_some() {
                    self.alarm = (milliseconds != 0).then_some(end);
                    self.can_signal = true;
                    return true;
                }
            }
            self.lose();
        }
        false
    }

    /// Makes sure that the next signal is that of the next alarm. With a steady counter, that does
    /// not matter, because it shows whether the alarm is over. `None` if there is no clock any
    /// more.
    fn end_alarm(&mut self) -> Option<()> {
        if self.can_signal && !self.rate.is_steady {
            // After the answer, the clock does not signal any more.
            self.ask(&Request::Alarm { milliseconds: 0 })?;
            self.counter.drop_alarm();
            self.can_signal = false;
        }
        Some(())
    }

    /// Takes the signal of the clock, and returns whether the alarm is over. Otherwise it is set
    /// again. If that fails, this returns `true` too, so the driver sets it again itself.
    pub fn hear_alarm(&mut self) -> bool {
        let Some(end) = self.alarm else {
            return false;
        };
        self.can_signal = false;
        if !self.rate.is_steady {
            self.has_come(end);
        }
        let rest = end.saturating_sub(self.now()).div_ceil(1_000);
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
        // Whoever watches another program asks for that one too, so its number is not needed.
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
        // Whoever listens gets a first signal.
        self.can_signal = true;
        self.server = Some(server);
        Some(())
    }

    /// Asks the clock. `None` if it has ended, or does not do it.
    fn ask(&self, request: &Request) -> Option<Answer> {
        let clock = Connection::with_calls(self.root.calls(), self.slot, None);
        clock.ask(request).ok()
    }
}

/// Connects to the server that offers `service` now, and puts its capability into `slot`. The one
/// that was there goes.
///
/// # Errors
/// [`Error::NotFound`] if there is no such service, and others of the root program.
pub fn connect(
    root: &Root<impl RootCalls>,
    service: &str,
    slot: SlotName,
) -> Result<ProgramNumber, Failure> {
    // After the end of a server, the slot is empty already.
    { root.calls() }.delete(slot);
    let name = Name::new(service).ok_or(Error::NotFound)?;
    let request = programs::Request::Connect { name };
    match root.connection().ask_for_capability(&request, slot)? {
        programs::Answer::Connect { server, .. } => Ok(server),
        _ => Err(Failure::Malformed),
    }
}
