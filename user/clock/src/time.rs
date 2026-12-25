//! What time it is, and how long something has to wait.

use protocol::clock::Moment;
use protocol::programs::ClockRate;

use crate::chip::{self, Device, TICKS};

/// How many billionths a second has.
const BILLION: u128 = 1_000_000_000;

/// How many thousandths of a second there are.
const THOUSAND: u128 = 1_000;

/// The end of a pause: how much must have [`passed`](Time::passed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
/// and pauses count its ticks.
#[derive(Debug)]
pub struct Time<D> {
    /// The chip and the counter.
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
    /// Whether the chip ticks.
    is_ticking: bool,
}

impl<D: Device> Time<D> {
    /// Reads the date. Without a valid one, time begins at 0.
    pub fn new(mut device: D, rate: ClockRate) -> Self {
        chip::stop(&mut device);
        let start = chip::read_date(&mut device).and_then(|date| date.seconds());
        let start_counter = device.counter();
        Self {
            device,
            rate,
            start: start.unwrap_or(0),
            start_counter,
            last: Moment::default(),
            ticks: 0,
            is_ticking: false,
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
        // The first tick can come at once.
        let first = u128::from(!self.rate.is_steady);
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

    /// Counts a tick, if there was one.
    pub fn take_ticks(&mut self) {
        if chip::take_tick(&mut self.device) {
            self.ticks = self.ticks.saturating_add(1);
        }
    }

    /// Lets the chip tick, or not.
    pub fn set_ticking(&mut self, is_ticking: bool) {
        if self.is_ticking != is_ticking {
            self.is_ticking = is_ticking;
            chip::set_ticking(&mut self.device, is_ticking);
        }
    }
}
