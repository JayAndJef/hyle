//! What time it is, and how long something has to wait.

use protocol::clock::Moment;
use protocol::programs::ClockRate;

use crate::chip;

/// The devices that the server needs.
pub trait Device {
    /// Reads a register of the chip.
    fn read(&mut self, register: u8) -> u8;

    /// Asks the kernel for one signal with the badge [`TIMER`], at the earliest after this many
    /// billionths of a second, instead of the one asked for before. After an hour, it comes in
    /// any case. With 0, none comes.
    ///
    /// Returns how many billionths of a second have passed since boot, rounded down.
    fn set_timer(&mut self, nanoseconds: u64) -> u64;

    /// Reads the counter of the processor.
    fn counter(&mut self) -> u64;
}

/// The bit that the timer sets.
pub const TIMER: u64 = 1 << 1;

/// How many billionths a second has.
const BILLION: u128 = 1_000_000_000;

/// How many thousandths of a second there are.
const THOUSAND: u128 = 1_000;

/// The end of a pause: how much must have [`passed`](Time::passed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pause(u128);

impl Pause {
    /// Returns whether it is over.
    pub const fn is_over(self, passed: u128) -> bool {
        self.0 <= passed
    }
}

/// The date and the pauses.
///
/// With a steady counter, both come from it. Otherwise, the date comes from the chip each time,
/// and the kernel says how much time has passed. Only [`read`](Self::read) knows the difference:
/// all pauses are computed in the same way, in counts of the counter or in billionths of a second.
#[derive(Debug)]
pub struct Time<D> {
    /// The chip, the timer and the counter.
    device: D,
    /// How fast the counter runs.
    rate: ClockRate,
    /// The date at the start, in seconds since 1970.
    start: u64,
    /// What the counter showed then.
    start_counter: u64,
    /// The latest moment that somebody has got. The next one is never earlier.
    last: Moment,
    /// What [`read`](Self::read) has returned last.
    now: u128,
    /// What will have [`passed`](Self::passed) at the signal for which the server has asked.
    /// `None` if none comes.
    signal: Option<u128>,
}

impl<D: Device> Time<D> {
    /// Reads the date. Without a valid one, time begins at 0.
    pub fn new(mut device: D, rate: ClockRate) -> Self {
        let start = chip::read_date(&mut device).and_then(|date| date.seconds());
        let start_counter = device.counter();
        Self {
            device,
            rate,
            start: start.unwrap_or(0),
            start_counter,
            last: Moment::default(),
            now: 0,
            signal: None,
        }
    }

    /// Returns the date and time.
    pub fn now(&mut self) -> Moment {
        let now = if self.rate.is_steady {
            let passed = self.counted();
            let rate = u128::from(self.rate.per_second.max(1));
            let seconds = u64::try_from(passed / rate).unwrap_or(u64::MAX);
            // Less than a second, so it is below a billion.
            let rest = u64::try_from(passed % rate * BILLION / rate).unwrap_or(0);
            Moment::new(self.start.saturating_add(seconds), rest)
        } else {
            let date = chip::read_date(&mut self.device).and_then(|date| date.seconds());
            date.and_then(|seconds| Moment::new(seconds, 0))
        };
        self.last = self.last.max(now.unwrap_or(self.last));
        self.last
    }

    /// Returns when a pause ends that begins now. Without a steady counter, this also asks for a
    /// signal at its end, instead of the one asked for before.
    pub fn pause(&mut self, milliseconds: u32) -> Pause {
        let length = u128::from(milliseconds) * u128::from(self.speed());
        // Rounded up, because nobody may wake too early.
        let length = length.div_ceil(THOUSAND) + self.hidden();
        Pause(self.read(length) + length)
    }

    /// Returns how much time has passed. Without a steady counter, this ends the time for which
    /// the server has asked, so [`signal_at`](Self::signal_at) must follow.
    pub fn passed(&mut self) -> u128 {
        self.read(0)
    }

    /// Reads how much time has passed: the counter if it is steady, and the kernel's time
    /// otherwise. The kernel tells it only to those who set the timer. So this then asks for a
    /// signal after `length`, or for none with 0.
    fn read(&mut self, length: u128) -> u128 {
        self.now = if self.rate.is_steady {
            self.counted()
        } else {
            let now = u128::from(self.device.set_timer(nanoseconds(length, self.speed())));
            self.signal = (length > 0).then_some(now + length);
            now
        };
        self.now
    }

    /// Returns how much [`passed`](Self::passed) grows in a second.
    fn speed(&self) -> u64 {
        if self.rate.is_steady {
            self.rate.per_second.max(1)
        } else {
            BILLION as u64
        }
    }

    /// Returns by how much [`read`](Self::read) can be behind the real time. The kernel rounds
    /// down to whole billionths of a second, so up to one of them can have passed already when a
    /// pause begins. The counter hides nothing.
    fn hidden(&self) -> u128 {
        u128::from(!self.rate.is_steady)
    }

    /// Returns how much the counter has counted since the start.
    fn counted(&mut self) -> u128 {
        // It takes over a century until it starts again at 0.
        u128::from(self.device.counter().saturating_sub(self.start_counter))
    }

    /// Notes that the timer has signalled. So no signal comes until the server asks for the next
    /// one.
    pub fn has_signalled(&mut self) {
        // A signal can be older than the time that runs now. The only harm is that the server
        // asks once more.
        self.signal = None;
    }

    /// Makes sure that the timer signals when a pause is over, or before. After the signal, the
    /// server must call this again if somebody still waits.
    ///
    /// This counts from the last [`pause`](Self::pause) or [`passed`](Self::passed), which must
    /// belong to the same request or signal.
    pub fn signal_at(&mut self, Pause(end): Pause) {
        // One that comes earlier is left alone, also if nobody needs it any more.
        if self.signal.is_some_and(|signal| signal <= end) {
            return;
        }
        // Never 0, which would ask for nothing.
        let left = end.saturating_sub(self.now).max(1);
        self.device.set_timer(nanoseconds(left, self.speed()));
        self.signal = Some(self.now + left);
    }
}

/// Returns how many billionths of a second a length has, rounded up, if a second has `speed`.
fn nanoseconds(length: u128, speed: u64) -> u64 {
    // The longest pause has only 50 days. The kernel signals after an hour in any case.
    u64::try_from((length * BILLION).div_ceil(speed.into())).unwrap_or(u64::MAX)
}
