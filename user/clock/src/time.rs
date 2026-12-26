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
    /// any case.
    fn set_timer(&mut self, nanoseconds: u64);

    /// Reads the counter of the processor.
    fn counter(&mut self) -> u64;
}

/// The bit that the timer sets.
pub const TIMER: u64 = 1 << 1;

/// How many ticks are in a second. They count the time if the counter is not steady. A pause is
/// then too long by up to two of them, which is 8 ms: one because its length is rounded up, and
/// one because the tick that runs has begun before.
const TICKS: u64 = 250;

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
/// and the server asks for one tick after the other while somebody waits, and counts them.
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
    /// How many ticks there were. They stand still while nobody waits.
    ticks: u64,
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
            ticks: 0,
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

    /// Returns when a pause ends that begins now.
    pub fn pause(&mut self, milliseconds: u32) -> Pause {
        let length = u128::from(milliseconds) * u128::from(self.speed());
        // Rounded up, because nobody may wake too early.
        let length = length.div_ceil(THOUSAND);
        // A tick that runs already can end at once.
        let first = u128::from(!self.rate.is_steady && self.signal.is_some());
        Pause(self.passed() + length + first)
    }

    /// Returns how much has passed: what the counter has counted, or how many ticks there were.
    pub fn passed(&mut self) -> u128 {
        if self.rate.is_steady {
            self.counted()
        } else {
            u128::from(self.ticks)
        }
    }

    /// Returns how much [`passed`](Self::passed) grows in a second.
    const fn speed(&self) -> u64 {
        if self.rate.is_steady {
            self.rate.per_second
        } else {
            TICKS
        }
    }

    /// Returns how much the counter has counted since the start.
    fn counted(&mut self) -> u128 {
        // It takes over a century until it starts again at 0.
        u128::from(self.device.counter().saturating_sub(self.start_counter))
    }

    /// Notes that the timer has signalled. So no signal comes until the next
    /// [`signal_at`](Self::signal_at).
    pub fn has_signalled(&mut self) {
        // A signal can be older than the time that runs now. With a steady counter, the only
        // harm is that the server asks once more. Ticks never replace each other.
        self.signal = None;
        if !self.rate.is_steady {
            self.ticks = self.ticks.saturating_add(1);
        }
    }

    /// Makes sure that the timer signals when a pause is over, or before. After the signal, the
    /// server must call this again if somebody still waits.
    pub fn signal_at(&mut self, Pause(end): Pause) {
        // One that comes earlier is left alone, also if nobody needs it any more.
        if self.signal.is_some_and(|signal| signal <= end) {
            return;
        }
        let next = self.passed() + 1;
        // Without a steady counter, only whole ticks can be counted.
        let signal = if self.rate.is_steady {
            end.max(next)
        } else {
            next
        };
        let left = signal - (next - 1);
        let nanoseconds = (left * BILLION).div_ceil(self.speed().max(1).into());
        // The longest pause has only 50 days. The kernel signals after an hour in any case.
        let nanoseconds = u64::try_from(nanoseconds).unwrap_or(u64::MAX);
        self.device.set_timer(nanoseconds);
        self.signal = Some(signal);
    }
}
