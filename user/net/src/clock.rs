//! The time: the counter of the processor, and one alarm at the server `clock`.
//!
//! The counter says how much time has passed, and `clock` wakes the server. The counter of some
//! processors stands still while they sleep. Then only the alarms say more: when one comes, at
//! least its time has passed.
//!
//! **Without a clock, the time stands still,** because no time limit works then. The server looks for
//! a new one at each message and each signal, so it finds a clock that `init` has started again.

use abi::SlotName;
use protocol::clock::{Answer, Request, SERVICE};
use protocol::programs::{self, ClockRate};
use protocol::{Name, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::client::Connection;
use runtime::root::{Root, RootCalls};

/// The bit for the end of a program that the server watches.
pub const GONE: u64 = 1 << 0;

/// The bit for the alarm at the clock.
pub const ALARM: u64 = 1 << 1;

/// How many millionths a second has.
pub(crate) const SECOND: u64 = 1_000_000;

/// How many of them a thousandth of a second has.
pub(crate) const MILLISECOND: u64 = 1_000;

/// The latest time that this can show: about 146,000 years. The library for TCP/IP adds to the
/// time, and would panic if the sum did not fit into 63 bits.
const LATEST: u64 = 1 << 62;

/// An alarm that is set.
#[derive(Clone, Copy, Debug)]
struct Alarm {
    /// When it comes, as from [`Clock::now`].
    due: u64,
    /// Whether nothing else can have signalled since then that looks the same.
    is_certain: bool,
}

/// The time of the server. `N` reads the counter of the processor, so a test sets the time with
/// it. `C` is the kernel, or its stand-in in a test.
#[derive(Debug)]
pub struct Clock<N, C = SystemCalls> {
    /// Finds the server `clock`.
    root: Root<C>,
    /// Reads the counter.
    counter: N,
    /// How fast it runs.
    rate: ClockRate,
    /// What it has shown last.
    counted: u64,
    /// How many of its steps have passed at least.
    passed: u128,
    /// How much of the time there was no clock, up to the start of the one that runs now.
    lost: u64,
    /// When the last clock was found to be gone, as from [`real`](Self::real).
    gone_at: u64,
    /// The slot for the capability of the clock. Nobody else uses it.
    slot: SlotName,
    /// The capability that goes to the clock.
    notification: SlotName,
    /// The clock to which the server is connected.
    server: Option<ProgramNumber>,
    /// Whether this clock is one that the server does not know of yet.
    is_new: bool,
    /// Whether this clock has signalled already. It does so once by itself at the start.
    has_signalled: bool,
    /// The alarm.
    alarm: Option<Alarm>,
}

impl<N: FnMut() -> u64, C: RootCalls> Clock<N, C> {
    /// Asks nobody for anything yet. The time begins with 0.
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
            lost: 0,
            gone_at: 0,
            slot,
            notification,
            server: None,
            is_new: false,
            has_signalled: false,
            alarm: None,
        }
    }

    /// Returns how many steps the counter makes in a second.
    fn steps(&self) -> u128 {
        u128::from(self.rate.per_second.max(1))
    }

    /// Returns the time for everything that has a limit, in millionths of a second. It never goes
    /// back, and stands still as long as there is no clock.
    pub(crate) fn now(&mut self) -> u64 {
        let real = match self.server {
            Some(_) => self.real(),
            None => self.gone_at,
        };
        real.saturating_sub(self.lost)
    }

    /// Looks for a clock if there is none. Returns whether there is a new one since the last call.
    /// All limits begin again then.
    pub(crate) fn look(&mut self) -> bool {
        // Without one, the time goes on standing still.
        let _ = self.connect();
        core::mem::take(&mut self.is_new)
    }

    /// Returns the time since the start, in millionths of a second. It never goes back either. It is
    /// for measuring, and goes on without a clock.
    pub(crate) fn real(&mut self) -> u64 {
        let counted = (self.counter)();
        let more = counted.saturating_sub(self.counted);
        self.counted = self.counted.max(counted);
        self.passed = self.passed.saturating_add(more.into());
        let time = self.passed.saturating_mul(u128::from(SECOND));
        let time = time.checked_div(self.steps()).unwrap_or(0);
        u64::try_from(time).unwrap_or(LATEST).min(LATEST)
    }

    /// Makes sure that somebody signals [`ALARM`] at this time or before, if there is a clock.
    pub(crate) fn wake_at(&mut self, due: u64) {
        if self.alarm.is_some_and(|alarm| alarm.due <= due) {
            // The server looks again then, and sets the next one.
            return;
        }
        let now = self.now();
        // Rounded up, and never 0, which would end the alarm.
        let milliseconds = due.saturating_sub(now).div_ceil(MILLISECOND).max(1);
        let milliseconds = u32::try_from(milliseconds).unwrap_or(u32::MAX);
        if self.ask(&Request::Alarm { milliseconds }).is_none() {
            return;
        }
        let due = u64::from(milliseconds)
            .saturating_mul(MILLISECOND)
            .saturating_add(now);
        self.alarm = Some(Alarm {
            due,
            is_certain: self.has_signalled,
        });
    }

    /// Returns whether this program is the clock to which there is a connection.
    pub(crate) fn is_server(&self, program: ProgramNumber) -> bool {
        self.server == Some(program)
    }

    /// Takes signals that have come.
    pub(crate) fn hear(&mut self, bits: u64) {
        // The answer says at once whether the clock is the one that has ended.
        if bits & GONE != 0
            && let Some(server) = self.server
            && self.root.watch(server).is_err()
        {
            self.lose();
        }
        if bits & ALARM == 0 {
            return;
        }
        self.has_signalled = true;
        let alarm = self.alarm.take();
        if let Some(Alarm { due, .. }) = alarm.filter(|alarm| alarm.is_certain)
            && !self.rate.is_steady
        {
            let due = due.saturating_add(self.lost);
            let steps = u128::from(due).saturating_mul(self.steps());
            self.passed = self.passed.max(steps.div_ceil(u128::from(SECOND)));
        }
    }

    /// Forgets the clock, and its alarm with it.
    fn lose(&mut self) {
        self.gone_at = self.real();
        self.server = None;
        self.alarm = None;
    }

    /// Asks the clock. If it has ended, asks the next one. `None` if there is none.
    fn ask(&mut self, request: &Request) -> Option<Answer> {
        for _ in 0..2 {
            self.connect()?;
            if let Some(answer) = self.ask_now(request) {
                return Some(answer);
            }
            self.lose();
        }
        None
    }

    /// Asks the clock to which the server is connected.
    fn ask_now(&self, request: &Request) -> Option<Answer> {
        let clock = Connection::with_calls(self.root.calls(), self.slot, None);
        clock.ask(request).ok()
    }

    /// Connects to the clock that runs now, unless there is a connection already.
    fn connect(&mut self) -> Option<()> {
        if self.server.is_some() {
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
        let away = self.real().saturating_sub(self.gone_at);
        self.lost = self.lost.saturating_add(away);
        self.server = Some(server);
        self.is_new = true;
        self.has_signalled = false;
        Some(())
    }
}
