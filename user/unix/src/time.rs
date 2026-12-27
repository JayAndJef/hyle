//! The time, pauses and the alarm.
//!
//! The layer reads the counter of the processor itself, so asking for the time costs no request.
//! Only the difference to the time of the day comes from the server `clock`, once. Nobody can set
//! the clock, so it never changes. If the counter does not run steadily, the server is asked each
//! time.

use protocol::clock::{Answer as ClockAnswer, Request};
use protocol::programs::ClockRate;
use protocol::start_page::Alarm;
use protocol::{Failure, Name, ProgramNumber};
use runtime::root::RootCalls;

use crate::caller::Caller;
use crate::errno::{About, Answer, Errno};
use crate::layer::{Layer, Machine, Progress, Step};
use crate::numbers::request;

/// How many billionths a second has.
pub const BILLION: u64 = 1_000_000_000;

/// How many billionths a thousandth has.
pub const MILLION: u64 = 1_000_000;

/// `CLOCK_REALTIME`.
const REAL: u64 = 0;
/// `CLOCK_MONOTONIC`.
const MONOTONIC: u64 = 1;
/// `TIMER_ABSTIME`.
const ABSOLUTE: u64 = 1;

/// After how many billionths of a second a program that only uses memory looks for signals.
const LOOK_EVERY: u64 = 10 * MILLION;

/// What the layer remembers about the time. All times are in nanoseconds since the start of the
/// computer, if nothing else is said.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    /// How fast the counter runs, once somebody has asked.
    rate: Option<ClockRate>,
    /// How much later the time of the day is, once somebody has asked.
    offset: Option<u64>,
    /// The alarm that the program has got from the one before `exec`, in the time of the day.
    inherited: Option<Alarm>,
    /// When the alarm is due.
    due: Option<u64>,
    /// After which time it comes again, or 0.
    interval: u64,
    /// Whether the server knows the Notification.
    listens: Option<ProgramNumber>,
    /// For which time the server has been asked.
    asked_for: Option<u64>,
}

/// A time as the library has it: seconds and billionths.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timespec {
    /// Whole seconds.
    pub seconds: i64,
    /// Billionths on top.
    pub nanoseconds: i64,
}

impl Timespec {
    /// Makes one from billionths.
    #[must_use]
    pub fn new(nanoseconds: u64) -> Self {
        let part = |number: u64| i64::try_from(number).unwrap_or(i64::MAX);
        Self {
            seconds: part(nanoseconds / BILLION),
            nanoseconds: part(nanoseconds % BILLION),
        }
    }

    /// Returns it in billionths. A time that is too long counts as very long.
    ///
    /// # Errors
    /// `EINVAL` if it is negative, or if there is a whole second or more on top.
    pub fn whole(self) -> Result<u64, Errno> {
        let seconds = u64::try_from(self.seconds).map_err(|_| Errno::EINVAL)?;
        let rest = u64::try_from(self.nanoseconds).map_err(|_| Errno::EINVAL)?;
        if rest >= BILLION {
            return Err(Errno::EINVAL);
        }
        Ok(seconds.saturating_mul(BILLION).saturating_add(rest))
    }
}

/// Returns `ticks` of a counter in nanoseconds.
#[must_use]
pub fn nanoseconds(ticks: u64, per_second: u64) -> u64 {
    // With 128 bits, the product never overflows, and the result fits for 584 years.
    let product = u128::from(ticks).saturating_mul(u128::from(BILLION));
    let time = product.checked_div(u128::from(per_second)).unwrap_or(0);
    u64::try_from(time).unwrap_or(u64::MAX)
}

impl Clock {
    /// Knows nothing yet but the alarm.
    #[must_use]
    pub const fn new(inherited: Option<Alarm>, interval: u64) -> Self {
        Self {
            rate: None,
            offset: None,
            inherited,
            due: None,
            interval,
            listens: None,
            asked_for: None,
        }
    }

    /// Ends the alarm, and forgets that the server knows this program. A copy begins so.
    pub const fn forget_alarm(&mut self) {
        self.inherited = None;
        self.due = None;
        self.interval = 0;
        self.listens = None;
        self.asked_for = None;
    }
}

/// Returns the name of the server.
fn service() -> Result<Name, Errno> {
    Name::new("clock").ok_or(Errno::EIO)
}

/// Turns a failure of the server into an error.
fn error(failure: Failure) -> Errno {
    About::Other.errno(failure)
}

impl<C: RootCalls, M: Machine> Layer<C, M> {
    /// Sends a request to the clock.
    fn ask_clock(&self, request: &Request) -> Result<ClockAnswer, Errno> {
        self.link(service()?)?.ask(request).map_err(error)
    }

    /// Asks the clock for the time of the day, in nanoseconds since 1970.
    fn ask_time(&self) -> Result<u64, Errno> {
        let ClockAnswer::Now(moment) = self.ask_clock(&Request::Now)? else {
            return Err(Errno::EIO);
        };
        let whole = moment.seconds().saturating_mul(BILLION);
        Ok(whole.saturating_add(moment.nanoseconds().into()))
    }

    /// Returns how fast the counter runs.
    fn rate(&mut self) -> Result<ClockRate, Errno> {
        if let Some(rate) = self.clock.rate {
            return Ok(rate);
        }
        let rate = self.root.clock_rate().map_err(error)?;
        self.clock.rate = Some(rate);
        Ok(rate)
    }

    /// Returns the time since the start of the computer in nanoseconds.
    ///
    /// # Errors
    /// Those of the server `clock`, if the counter does not run steadily.
    pub fn now(&mut self) -> Result<u64, Errno> {
        let rate = self.rate()?;
        if !rate.is_steady {
            return self.ask_time();
        }
        Ok(nanoseconds(self.machine.counter(), rate.per_second))
    }

    /// Returns how much later the time of the day is than that since the start.
    ///
    /// # Errors
    /// Those of the server `clock`.
    pub fn offset(&mut self) -> Result<u64, Errno> {
        if let Some(offset) = self.clock.offset {
            return Ok(offset);
        }
        // Both must be asked in this order. Otherwise a file could get a time that is later
        // than what `clock_gettime` says afterwards.
        let day = self.ask_time()?;
        let offset = day.saturating_sub(self.now()?);
        self.clock.offset = Some(offset);
        Ok(offset)
    }

    /// Returns the time of a clock of POSIX.
    fn time_of(&mut self, clock: u64) -> Result<u64, Errno> {
        match clock {
            // 5 and 6 are the coarse ones of Linux, and 7 counts while the computer sleeps, which
            // it never does here.
            REAL | 5 => Ok(self.now()?.saturating_add(self.offset()?)),
            MONOTONIC | 4 | 6 | 7 => self.now(),
            _ => Err(Errno::EINVAL),
        }
    }

    /// `clock_gettime`.
    pub(crate) fn clock_gettime(&mut self, caller: Caller, clock: u64, to: u64) -> Answer {
        let time = self.time_of(clock)?;
        caller.write(to, Timespec::new(time));
        Ok(0)
    }

    /// `clock_getres`.
    pub(crate) fn clock_getres(&mut self, caller: Caller, clock: u64, to: u64) -> Answer {
        self.time_of(clock)?;
        caller.write_some(to, Timespec::new(1));
        Ok(0)
    }

    /// `gettimeofday`.
    pub(crate) fn gettimeofday(&mut self, caller: Caller, to: u64) -> Answer {
        let mut time = Timespec::new(self.time_of(REAL)?);
        time.nanoseconds /= 1_000;
        caller.write_some(to, time);
        Ok(0)
    }

    /// `nanosleep` and `clock_nanosleep`: `[clock, flags, time, rest]`.
    pub(crate) fn sleep(
        &mut self,
        caller: Caller,
        [clock, flags, time, rest]: [u64; 4],
        progress: &mut Progress,
    ) -> Step {
        let is_absolute = flags & ABSOLUTE != 0;
        let try_it = || {
            let now = self.now()?;
            if !progress.has_begun {
                let time = caller.read::<Timespec>(time).whole()?;
                let start = self.time_of(clock)?;
                let left = if is_absolute {
                    time.saturating_sub(start)
                } else {
                    time
                };
                progress.deadline = Some(now.saturating_add(left));
                progress.has_begun = true;
            }
            let deadline = progress.deadline.unwrap_or(now);
            if !is_absolute {
                let left = deadline.saturating_sub(now);
                caller.write_some(rest, Timespec::new(left));
            }
            Ok(deadline)
        };
        match { try_it }() {
            Err(errno) => Step::Done(Err(errno)),
            Ok(deadline) => match self.now() {
                Ok(now) if now >= deadline => Step::Done(Ok(0)),
                _ => Step::Wait(Some(deadline)),
            },
        }
    }

    /// Returns when the alarm is due, after it has been worked out from the time of the day.
    fn due(&mut self) -> Option<u64> {
        if let Some(alarm) = self.clock.inherited.take() {
            let day = alarm.seconds.saturating_mul(BILLION);
            let day = day.saturating_add(alarm.nanoseconds);
            let offset = self.offset().unwrap_or(0);
            self.clock.due = Some(day.saturating_sub(offset));
        }
        self.clock.due
    }

    /// Returns whether the alarm has come, and prepares the next one.
    pub fn take_alarm(&mut self) -> bool {
        let Some(due) = self.due() else {
            return false;
        };
        let Ok(now) = self.now() else {
            return false;
        };
        if now < due {
            return false;
        }
        let interval = self.clock.interval;
        // If the program has not looked for a long time, that is only one signal.
        self.clock.due = now
            .saturating_sub(due)
            .checked_div(interval)
            .map(|missed| due.saturating_add(interval.saturating_mul(missed.saturating_add(1))));
        true
    }

    /// Returns the alarm for the start page of the next program.
    pub(crate) fn alarm_for_exec(&mut self) -> (Option<Alarm>, u64) {
        let Some(due) = self.due() else {
            return (None, 0);
        };
        let day = due.saturating_add(self.offset().unwrap_or(0));
        let alarm = Alarm {
            seconds: day / BILLION,
            nanoseconds: day % BILLION,
        };
        (Some(alarm), self.clock.interval)
    }

    /// Asks the clock for a signal at the alarm or at `deadline`, whichever comes first.
    /// Returns whether it will come, or none is needed.
    pub fn set_alarm(&mut self, deadline: Option<u64>) -> bool {
        let due = self.due();
        let Some(next) = [due, deadline].into_iter().flatten().min() else {
            return true;
        };
        self.ask_for_alarm(next).is_ok()
    }

    /// Asks the clock for a signal at this time, unless it knows that already.
    fn ask_for_alarm(&mut self, next: u64) -> Result<(), Errno> {
        let service = service()?;
        self.note_end(service);
        let now = self.now()?;
        if self.clock.listens.is_none() || self.clock.listens != self.link(service)?.server() {
            // This server does not know the program yet.
            self.clock.asked_for = None;
            let notification = self.notification;
            self.ask_clock(&Request::Listen { notification })?;
            self.clock.listens = self.link(service)?.server();
        }
        if self.clock.asked_for == Some(next) && next > now {
            return Ok(());
        }
        // It never comes too early, so it is rounded up. The longest pause of the server is 49
        // days. The layer then wakes up for nothing, and asks again.
        let pause = next.saturating_sub(now).div_ceil(MILLION).max(1);
        let milliseconds = u32::try_from(pause);
        self.clock.asked_for = None;
        self.ask_clock(&Request::Alarm {
            milliseconds: milliseconds.unwrap_or(u32::MAX),
        })?;
        self.clock.asked_for = milliseconds.is_ok().then_some(next);
        Ok(())
    }

    /// Returns the alarm as `getitimer` has it: the interval and what is left, in seconds and
    /// millionths.
    fn timer(&mut self) -> Result<[i64; 4], Errno> {
        let Some(due) = self.due() else {
            return Ok([0; 4]);
        };
        // An alarm that is due now still has a little left. 0 would mean that there is none.
        let left = due.saturating_sub(self.now()?).max(1_000);
        let interval = Timespec::new(self.clock.interval);
        let left = Timespec::new(left);
        Ok([
            interval.seconds,
            interval.nanoseconds / 1_000,
            left.seconds,
            left.nanoseconds / 1_000,
        ])
    }

    /// `getitimer`.
    pub(crate) fn getitimer(&mut self, caller: Caller, which: u64, to: u64) -> Answer {
        if which != 0 {
            return Err(Errno::EINVAL);
        }
        let timer = self.timer()?;
        caller.write(to, timer);
        Ok(0)
    }

    /// `setitimer`.
    pub(crate) fn setitimer(&mut self, caller: Caller, which: u64, new: u64, old: u64) -> Answer {
        if which != 0 {
            return Err(Errno::EINVAL);
        }
        let before = self.timer()?;
        let time = |seconds: i64, millionths: i64| {
            if !(0..1_000_000).contains(&millionths) {
                return Err(Errno::EINVAL);
            }
            let nanoseconds = millionths.saturating_mul(1_000);
            Timespec {
                seconds,
                nanoseconds,
            }
            .whole()
        };
        let [seconds, millionths, first_seconds, first_millionths] =
            caller.read_some::<[i64; 4]>(new).unwrap_or_default();
        let interval = time(seconds, millionths)?;
        let first = time(first_seconds, first_millionths)?;
        self.clock.inherited = None;
        self.clock.due = if first == 0 {
            None
        } else {
            Some(self.now()?.saturating_add(first))
        };
        self.clock.interval = if first == 0 { 0 } else { interval };
        caller.write_some(old, before);
        Ok(0)
    }

    /// `__hyle_look`: returns after how many steps of the counter to look again.
    pub(crate) fn look(&mut self) -> Answer {
        let per_second = self.rate()?.per_second;
        Ok(per_second / (BILLION / LOOK_EVERY))
    }

    /// Writes the zone of the user in the form of `TZ`, such as `<+0130>-01:30`.
    pub(crate) fn zone(&mut self, caller: Caller, to: u64, size: u64) -> Answer {
        use core::fmt::Write;

        let ClockAnswer::Zone(zone) = self.ask_clock(&Request::Zone)? else {
            return Err(Errno::EIO);
        };
        let mut text = alloc::string::String::new();
        let minutes = zone.minutes();
        if minutes == 0 {
            text.push_str("UTC0");
        } else {
            // In `TZ`, places east of Greenwich have a minus. In names, they have a plus.
            let (name, value) = if minutes > 0 { ('+', '-') } else { ('-', '+') };
            let (hours, rest) = (minutes.unsigned_abs() / 60, minutes.unsigned_abs() % 60);
            // Writing into a text never fails.
            let _ = if rest == 0 {
                write!(text, "<{name}{hours:02}>{value}{hours}")
            } else {
                write!(text, "<{name}{hours:02}{rest:02}>{value}{hours}:{rest:02}")
            };
        }
        text.push('\0');
        let place = caller.bytes(to, size).get_mut(..text.len());
        place.ok_or(Errno::ERANGE)?.copy_from_slice(text.as_bytes());
        Ok(0)
    }

    /// Carries out the requests of this part. `None` if the number belongs to another one.
    pub(crate) fn attempt_time(
        &mut self,
        caller: Caller,
        number: u64,
        [a, b, c, d, ..]: [u64; 6],
        progress: &mut Progress,
    ) -> Option<Step> {
        Some(Step::Done(match number {
            request::CLOCK_GETTIME => self.clock_gettime(caller, a, b),
            request::CLOCK_GETRES => self.clock_getres(caller, a, b),
            request::GETTIMEOFDAY => self.gettimeofday(caller, a),
            request::NANOSLEEP => return Some(self.sleep(caller, [MONOTONIC, 0, a, b], progress)),
            request::CLOCK_NANOSLEEP => return Some(self.sleep(caller, [a, b, c, d], progress)),
            request::GETITIMER => self.getitimer(caller, a, b),
            request::SETITIMER => self.setitimer(caller, a, b, c),
            request::CLOCK_SETTIME | request::SETTIMEOFDAY => Err(Errno::EPERM),
            request::HYLE_LOOK => self.look(),
            request::HYLE_ZONE => self.zone(caller, a, b),
            _ => return None,
        }))
    }
}
