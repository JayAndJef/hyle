//! The kernel's time, and when its timer has to be set.
//!
//! Reading and setting the timer is slow in a virtual machine: each access is a trip to
//! the host. So the kernel sets it only if it would fire too late. This module holds the
//! arithmetic for that, and the `kernel` crate makes the accesses.
//! `docs/design/threads.md`, "The timer", explains the whole.
//!
//! **No timer is missed.** Whenever the kernel has asked [`Clock::is_set_for`], and has
//! used [`Clock::set`] after the answer `false`, one of these is true:
//!
//! - The timer counts down, and reaches 0 at the deadline or before it.
//! - It has reached 0 already. Its interrupt then waits until the processor lets it in,
//!   which happens when a program runs or the kernel sleeps.
//!
//! In both cases the kernel is entered in time, and asks again. This rests on two rules.
//! After the interrupt has arrived, the timer counts as not set, also if the kernel has
//! set it again in between. And a timer that should have fired is not relied on.

use crate::machine::Machine;

/// How many billionths a second has.
const BILLION: u64 = 1_000_000_000;

/// The longest time for which a program can set the timer: one hour, in billionths of a
/// second.
const LONGEST: u64 = 3_600 * BILLION;

/// Returns how many ticks a clock needs at least until this many billionths of a second
/// have passed. More than one hour counts as one hour. `per_second` must be
/// [possible](Machine::is_speed_possible).
///
/// It is rounded up, so that nobody hears too early that the time is over.
pub(crate) fn ticks_for(nanoseconds: u64, per_second: u64) -> u64 {
    let nanoseconds = nanoseconds.min(LONGEST);
    let (seconds, rest) = (nanoseconds / BILLION, nanoseconds % BILLION);
    // Nothing overflows with a possible speed: `rest` is below 10^9 and the speed at most
    // 10^10, so their product is below 2^64. The other one is far smaller.
    let whole = seconds.saturating_mul(per_second);
    let part = rest.saturating_mul(per_second).div_ceil(BILLION);
    whole.saturating_add(part)
}

/// Returns how many billionths of a second this many ticks of a clock are, rounded down.
/// `per_second` must be [possible](Machine::is_speed_possible).
///
/// The result fits into 64 bits for more than 580 years. After that, it stays the largest
/// number. A clock with 10^10 ticks per second runs out of ticks before that, after 58 years.
pub(crate) fn nanoseconds(ticks: u64, per_second: u64) -> u64 {
    // The product of all ticks and 10^9 would be too large after a few seconds. The rest
    // is less than one second, so below 10^10 ticks, and its product is below 2^64.
    let seconds = ticks.checked_div(per_second).unwrap_or(0);
    let rest = ticks.checked_rem(per_second).unwrap_or(0);
    let rest = rest.saturating_mul(BILLION).checked_div(per_second);
    let seconds = seconds.saturating_mul(BILLION);
    seconds.saturating_add(rest.unwrap_or(0))
}

/// What the kernel reads to learn the time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    /// A counter that counts up and never stops. The timer has a speed of its own.
    Counter,
    /// The timer itself, which counts down to 0 and then stands still.
    Timer,
}

/// The time since boot in ticks, and the moment at which the timer fires.
///
/// # Examples
/// The clock counts 3,000 million times per second, and the timer 1,000 million times:
///
/// ```
/// use kcore::clock::Clock;
///
/// let mut clock = Clock::with_counter(3_000_000_000, 1_000_000_000, 500);
/// assert_eq!(clock.read(3500), 3000);
/// // 10 ms after boot, the kernel must look again.
/// let deadline = Some(30_000_000);
/// assert!(!clock.is_set_for(deadline));
/// assert_eq!(clock.set(deadline), 9_999_000);
/// // It also fires early enough for a later deadline, but not for an earlier one.
/// assert!(clock.is_set_for(Some(40_000_000)));
/// assert!(!clock.is_set_for(Some(20_000_000)));
/// ```
#[derive(Debug)]
pub struct Clock {
    /// Where the time comes from.
    source: Source,
    /// How often the clock counts in one second.
    per_second: u64,
    /// How often the timer counts in one second.
    timer_per_second: u64,
    /// The time when the kernel last looked.
    now: u64,
    /// What the source showed then.
    shown: u64,
    /// When the timer reaches 0. `None` if its interrupt has arrived since it was set, or
    /// if it was never set.
    fires: Option<u64>,
}

impl Clock {
    /// Starts at 0 with a counter that never changes its speed. It shows `shown` now.
    ///
    /// # Panics
    /// If one of the speeds is not [possible](Machine::is_speed_possible).
    #[must_use]
    pub fn with_counter(per_second: u64, timer_per_second: u64, shown: u64) -> Self {
        Self::new(Source::Counter, per_second, timer_per_second, shown)
    }

    /// Starts at 0 with the timer as the clock. It must not run yet, so that it shows 0.
    ///
    /// # Panics
    /// If the speed is not [possible](Machine::is_speed_possible).
    #[must_use]
    pub fn with_timer(per_second: u64) -> Self {
        Self::new(Source::Timer, per_second, per_second, 0)
    }

    /// Starts at 0 with the timer not set.
    fn new(source: Source, per_second: u64, timer_per_second: u64, shown: u64) -> Self {
        for speed in [per_second, timer_per_second] {
            assert!(
                Machine::is_speed_possible(speed),
                "nothing counts {speed} times per second"
            );
        }
        Self {
            source,
            per_second,
            timer_per_second,
            now: 0,
            shown,
            fires: None,
        }
    }

    /// Returns the time, if the source shows this now. It never goes back.
    ///
    /// If the counter jumps back, as it can when a computer wakes up, the time stands
    /// still for this one look and then goes on from there. Otherwise it would stand still
    /// until the counter has caught up, and no turn would end before that.
    pub fn read(&mut self, shown: u64) -> u64 {
        let passed = match self.source {
            Source::Counter => shown.saturating_sub(self.shown),
            Source::Timer => self.shown.saturating_sub(shown),
        };
        self.shown = shown;
        self.now = self.now.saturating_add(passed);
        self.now
    }

    /// Records that the timer's interrupt has arrived.
    ///
    /// It can be one from before the timer was last set. The kernel then sets it once more
    /// than it must, which does no harm. The other mistake would: the kernel would rely
    /// on a timer that has stopped.
    pub const fn fired(&mut self) {
        self.fires = None;
    }

    /// Reports whether the timer can stay as it is, if the kernel must look again at
    /// `deadline`. `None` means that no moment matters.
    ///
    /// A timer that fires too early can stay. The kernel then looks, finds nothing to do,
    /// and sets it again. If the timer is the clock, it must always run, because no time
    /// passes otherwise.
    #[must_use]
    pub fn is_set_for(&self, deadline: Option<u64>) -> bool {
        let fires = self.fires.filter(|fires| self.now < *fires);
        match (deadline, fires) {
            (Some(deadline), Some(fires)) => fires <= deadline,
            (Some(_), None) => false,
            (None, Some(_)) => true,
            (None, None) => self.source == Source::Counter,
        }
    }

    /// Returns the number from which the timer must count down now, so that it fires at
    /// `deadline`. Never 0, which would stop it. The kernel must call [`Clock::read`]
    /// right before this, and set the timer right after it.
    ///
    /// The timer fires after one second at the latest, so that the number fits into 32
    /// bits. It is rounded up. Otherwise the timer would fire a little too early, and then
    /// again and again until the deadline.
    #[must_use]
    pub fn set(&mut self, deadline: Option<u64>) -> u32 {
        let second = self.per_second;
        let distance = deadline.map_or(second, |deadline| deadline.saturating_sub(self.now));
        let distance = distance.clamp(1, second);
        // Two numbers of 64 bits fit into one of 128.
        let product = u128::from(distance).saturating_mul(self.timer_per_second.into());
        // More does not fit only if the timer counts more than 4,294 million times per
        // second. It then fires too early, which does no harm.
        let count = u32::try_from(product.div_ceil(second.into())).unwrap_or(u32::MAX);
        if self.source == Source::Timer {
            self.shown = count.into();
        }
        self.fires = Some(self.now.saturating_add(distance));
        count
    }
}

/// How long the kernel waits for an answer from hardware while interrupts are off.
///
/// The wait is over after 100 ms on the kernel's clock. But that clock can stand still: if
/// it is the timer, it stops at 0. Two other limits make sure that **the wait always ends:**
///
/// - The processor's counter has counted as far as in one second at the speed that it had
///   at boot. If the counter is not steady, this can take a few seconds or a fraction of one.
/// - The kernel has looked 2^30 times. That takes longer than 100 ms on every processor, and
///   matters only if the counter stands still too.
///
/// # Examples
/// ```
/// use kcore::clock::Patience;
///
/// // The clock ticks 1,000 times per second, and the counter 5,000 times.
/// let mut patience = Patience::new((70, 1_000), (3_000, 5_000));
/// assert!(!patience.is_over(169, 3_500));
/// assert!(patience.is_over(170, 3_500));
/// // The clock stands still.
/// assert!(!patience.is_over(70, 7_999));
/// assert!(patience.is_over(70, 8_000));
/// ```
#[derive(Debug)]
pub struct Patience {
    /// When the clock shows this, the wait is over.
    end: u64,
    /// What the counter showed at the start.
    start: u64,
    /// How far it may count.
    most: u64,
    /// How often the kernel may still look.
    looks: u32,
}

impl Patience {
    /// Starts to wait. Of the clock and of the counter, this needs what they show now, and
    /// how often they count in one second.
    #[must_use]
    pub const fn new(clock: (u64, u64), counter: (u64, u64)) -> Self {
        let (now, per_second) = clock;
        let (start, most) = counter;
        Self {
            end: now.saturating_add(per_second.div_ceil(10)),
            start,
            most,
            looks: 1 << 30,
        }
    }

    /// Reports whether the kernel has waited long enough, if the clock and the counter show
    /// this now. It must look at the hardware once more after the answer `true`: something
    /// outside can have held up the processor since the last look.
    pub const fn is_over(&mut self, now: u64, counter: u64) -> bool {
        self.looks = self.looks.saturating_sub(1);
        // A counter that has jumped back does not end the wait.
        let counted = counter.saturating_sub(self.start);
        now >= self.end || counted >= self.most || self.looks == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::ObjectType;
    use crate::testing::{INTERRUPTS, MACHINE, Numbers, Program, with_program};

    /// A clock that counts three times as fast as the timer.
    fn three_to_one() -> Clock {
        Clock::with_counter(3_000_000, 1_000_000, 0)
    }

    #[test]
    fn a_wait_ends_after_a_tenth_of_a_second() {
        // A clock that is the counter, and one that is slower.
        for (start, per_second, end) in [
            (0, 3_000_000_000, 300_000_000),
            (5, 10_001, 5 + 1_001),
            (u64::MAX - 1, 10_000, u64::MAX),
        ] {
            let mut patience = Patience::new((start, per_second), (9, u64::MAX));
            assert!(!patience.is_over(start, 9));
            assert!(!patience.is_over(end - 1, 9));
            assert!(patience.is_over(end, 9));
        }
    }

    #[test]
    fn a_wait_ends_also_if_nothing_counts() {
        let new = || Patience::new((50, 1_000), (700, 2_000));
        // The clock stands still.
        assert!(!new().is_over(50, 2_699));
        assert!(new().is_over(50, 2_700));
        // The counter jumps back, and later goes on from there.
        let mut patience = new();
        assert!(!patience.is_over(50, 0));
        assert!(!patience.is_over(50, 699));
        assert!(patience.is_over(150, 699));
        // Both stand still.
        let mut patience = new();
        patience.looks = 3;
        assert!(!patience.is_over(50, 700));
        assert!(!patience.is_over(50, 700));
        assert!(patience.is_over(50, 700));
        assert!(patience.is_over(50, 700));
    }

    #[test]
    fn a_time_is_rounded_up_and_ends_after_an_hour() {
        let (slowest, fastest) = (10_000, 10_000_000_000);
        for (nanoseconds, per_second, ticks) in [
            (0, fastest, 0),
            (1, slowest, 1),
            (99_999, slowest, 1),
            (100_000, slowest, 1),
            (100_001, slowest, 2),
            (1, fastest, 10),
            (999_999_999, fastest, 9_999_999_990),
            (LONGEST - 1, fastest, 3_600 * fastest - 10),
            (LONGEST - 1, slowest, 3_600 * slowest),
            (LONGEST, fastest, 3_600 * fastest),
            (LONGEST + 1, fastest, 3_600 * fastest),
            (u64::MAX, fastest, 3_600 * fastest),
            (u64::MAX, slowest, 3_600 * slowest),
        ] {
            let found = ticks_for(nanoseconds, per_second);
            assert_eq!(found, ticks, "{nanoseconds} at {per_second}");
        }
        let mut numbers = Numbers(77);
        for _ in 0..if cfg!(miri) { 20 } else { 10_000 } {
            let per_second = slowest + numbers.below(fastest - slowest + 1);
            let shift = numbers.below(42);
            let nanoseconds = numbers.below(LONGEST + 1) >> shift;
            let product = u128::from(nanoseconds) * u128::from(per_second);
            let ticks = product.div_ceil(BILLION.into());
            let found = ticks_for(nanoseconds, per_second);
            assert_eq!(u128::from(found), ticks, "{nanoseconds} at {per_second}");
        }
    }

    #[test]
    fn a_clock_can_run_for_centuries() {
        for (ticks, per_second, expected) in [
            (0, 10_000, 0),
            (1, 10_000, 100_000),
            (1, 3_000_000_000, 0),
            (2, 3, 666_666_666),
            (30_000_000_001, 10_000_000_000, 3_000_000_000),
            (9_999_999_999, 10_000_000_000, 999_999_999),
            // A hundred years.
            (
                3_153_600_000 * 3_000_000_000,
                3_000_000_000,
                3_153_600_000 * BILLION,
            ),
            (u64::MAX, 10_000, u64::MAX),
        ] {
            assert_eq!(nanoseconds(ticks, per_second), expected, "{ticks}");
        }
    }

    /// No product is too large, whatever speed the clock has, and whatever it shows.
    #[test]
    fn ticks_become_nanoseconds_at_every_speed() {
        let mut numbers = Numbers(11);
        for round in 0..if cfg!(miri) { 50 } else { 20_000 } {
            let per_second = match round % 4 {
                0 => 10_000,
                1 => 10_000_000_000,
                _ => 10_000 + numbers.below(10_000_000_000 - 10_000),
            };
            let ticks = numbers.below(u64::MAX) >> numbers.below(40);
            // Also the last tick of a second, for which the product is the largest.
            let last = ticks - ticks % per_second + (per_second - 1);
            for ticks in [ticks, last, u64::MAX] {
                let exact = u128::from(ticks) * u128::from(BILLION) / u128::from(per_second);
                let exact = u64::try_from(exact).unwrap_or(u64::MAX);
                assert_eq!(
                    nanoseconds(ticks, per_second),
                    exact,
                    "{ticks} at {per_second}"
                );
            }
        }
    }

    #[test]
    fn a_counter_that_jumps_back_costs_one_look() {
        let mut clock = Clock::with_counter(1_000_000, 1_000_000, 900);
        assert_eq!(clock.read(1000), 100);
        // The time does not wait until the counter shows 1,000 again.
        assert_eq!(
            [5, 5, 6, 26].map(|shown| clock.read(shown)),
            [100, 100, 101, 121]
        );
        // Nothing can overflow.
        assert_eq!(
            [u64::MAX, 0, 1000].map(|shown| clock.read(shown)),
            [u64::MAX; 3]
        );
    }

    #[test]
    fn a_timer_that_is_the_clock_loses_no_tick() {
        let mut clock = Clock::with_timer(1_000_000);
        assert_eq!(clock.read(0), 0);
        assert_eq!(clock.set(Some(1000)), 1000);
        assert_eq!([1000, 700].map(|shown| clock.read(shown)), [0, 300]);
        // Another deadline. The count starts again, and the time goes on.
        assert_eq!(clock.set(Some(550)), 250);
        assert_eq!([240, 0, 0].map(|shown| clock.read(shown)), [310, 550, 550]);
    }

    #[test]
    fn the_timer_stays_if_it_fires_early_enough() {
        for mut clock in [three_to_one(), Clock::with_timer(3_000_000)] {
            assert!(!clock.is_set_for(Some(u64::MAX)), "it was never set");
            let _ = clock.set(Some(600));
            for (deadline, is_set) in [(599, false), (600, true), (601, true)] {
                assert_eq!(clock.is_set_for(Some(deadline)), is_set);
            }
            assert!(clock.is_set_for(None));
        }
    }

    #[test]
    fn a_timer_that_should_have_fired_is_set_again() {
        let mut clock = three_to_one();
        let _ = clock.set(Some(600));
        clock.read(599);
        assert!(clock.is_set_for(Some(600)));
        clock.read(600);
        assert!(!clock.is_set_for(Some(9000)));
        // The same goes for one whose interrupt has arrived, however early.
        let _ = clock.set(Some(1200));
        assert!(clock.is_set_for(Some(1200)));
        clock.fired();
        assert!(!clock.is_set_for(Some(1200)));
    }

    #[test]
    fn only_a_timer_that_is_the_clock_must_run_without_a_deadline() {
        let mut clock = three_to_one();
        assert!(clock.is_set_for(None));
        clock.fired();
        assert!(clock.is_set_for(None));
        let mut clock = Clock::with_timer(1_000_000);
        assert!(!clock.is_set_for(None));
        assert_eq!(clock.set(None), 1_000_000);
        assert!(clock.is_set_for(None));
        clock.fired();
        assert!(!clock.is_set_for(None));
    }

    #[test]
    fn the_count_is_rounded_up_and_fits() {
        let count = |clock: &mut Clock, deadline| clock.set(Some(deadline));
        let mut clock = three_to_one();
        clock.read(100);
        let counts = [0, 100, 101, 103, 104, 400].map(|deadline| count(&mut clock, deadline));
        assert_eq!(counts, [1, 1, 1, 1, 2, 100]);
        // At most a second at a time.
        for deadline in [3_000_100, 3_000_101, u64::MAX] {
            assert_eq!(count(&mut clock, deadline), 1_000_000);
        }
        assert!(clock.is_set_for(Some(3_000_100)));
        assert!(!clock.is_set_for(Some(3_000_099)));
        let fastest = 10_000_000_000;
        let mut clock = Clock::with_counter(fastest, fastest, 0);
        assert_eq!(count(&mut clock, u64::from(u32::MAX)), u32::MAX);
        assert_eq!(count(&mut clock, u64::MAX), u32::MAX);
        let mut clock = Clock::with_timer(fastest);
        assert_eq!(count(&mut clock, u64::MAX), u32::MAX);
        // The time is right all the same.
        assert_eq!(clock.read(0), u64::from(u32::MAX));
        let mut clock = Clock::with_counter(fastest, 10_000, 0);
        assert_eq!(count(&mut clock, 1), 1);
        assert_eq!(count(&mut clock, u64::MAX), 10_000);
    }

    #[test]
    #[should_panic(expected = "nothing counts 9999 times")]
    fn a_timer_that_is_too_slow_is_refused() {
        let _ = Clock::with_counter(1_000_000, 9_999, 0);
    }

    /// A second, in the unit of [`Computer`].
    const SECOND: u64 = 1_000_000_000_000;

    /// How much time a clock needs to tick this often.
    fn time_of(ticks: u64, per_second: u64) -> u64 {
        let time = (u128::from(ticks) * u128::from(SECOND)).div_ceil(per_second.into());
        time.try_into().unwrap()
    }

    /// How often a clock ticks in this time.
    fn ticks_in(time: u64, per_second: u64) -> u64 {
        let ticks = u128::from(time) * u128::from(per_second) / u128::from(SECOND);
        ticks.try_into().unwrap()
    }

    /// A processor on paper: the real time, a counter, and a timer that fires once.
    struct Computer {
        /// The real time, in millionths of a millionth of a second.
        time: u64,
        /// How often the counter really counts in a second, and what it showed at the
        /// start.
        counter: (u64, u64),
        /// How often the timer really counts in a second.
        timer_speed: u64,
        /// When the timer was set, and from which number it counts down.
        timer: (u64, u32),
        /// Whether the timer has reached 0 since it was set.
        has_stopped: bool,
        /// Whether its interrupt waits.
        waits: bool,
        /// How often the kernel has read the timer, and set it.
        accesses: [u64; 2],
    }

    impl Computer {
        /// Returns how long it takes until the timer fires, if it runs.
        fn until_fired(&self) -> Option<u64> {
            let end = self.timer.0 + time_of(self.timer.1.into(), self.timer_speed);
            (!self.has_stopped).then(|| end - self.time)
        }

        fn pass(&mut self, time: u64) {
            if self.until_fired().is_some_and(|left| left <= time) {
                self.has_stopped = true;
                self.waits = true;
            }
            self.time += time;
        }

        fn counter(&self) -> u64 {
            let (speed, start) = self.counter;
            start + ticks_in(self.time, speed)
        }

        fn read_timer(&mut self) -> u64 {
            self.accesses[0] += 1;
            if self.has_stopped {
                return 0;
            }
            let (start, count) = self.timer;
            u64::from(count).saturating_sub(ticks_in(self.time - start, self.timer_speed))
        }

        fn set_timer(&mut self, count: u32) {
            assert_ne!(count, 0, "that would stop it");
            self.accesses[1] += 1;
            self.timer = (self.time, count);
            self.has_stopped = false;
        }
    }

    /// The parts of the `kernel` crate that have to do with time, in the same order.
    struct Kernel {
        program: Program,
        clock: Clock,
        computer: Computer,
        numbers: Numbers,
        /// The longest time that the kernel needs for one step.
        slowest: u64,
        /// How often the timer has interrupted something.
        interrupts: u64,
    }

    impl Kernel {
        /// Makes a kernel that thinks that the timer has the speed `believed`.
        fn new(program: Program, kind: Source, believed: u64, computer: Computer) -> Self {
            let clock = match kind {
                Source::Counter => {
                    Clock::with_counter(computer.counter.0, believed, computer.counter())
                }
                Source::Timer => Clock::with_timer(believed),
            };
            Self {
                program,
                clock,
                computer,
                numbers: Numbers(0x9e37_79b9_7f4a_7c15),
                slowest: 0,
                interrupts: 0,
            }
        }

        fn now(&mut self) -> u64 {
            let shown = match self.clock.source {
                Source::Counter => self.computer.counter(),
                Source::Timer => self.computer.read_timer(),
            };
            self.clock.read(shown)
        }

        fn arm(&mut self) {
            let deadline = self.program.core.deadline();
            if !self.clock.is_set_for(deadline) {
                self.now();
                let count = self.clock.set(deadline);
                self.computer.set_timer(count);
            }
        }

        /// The kernel works for a moment.
        fn work(&mut self) {
            let time = self.numbers.below(self.slowest + 1);
            self.computer.pass(time);
        }

        /// Takes the interrupt of the timer.
        fn take_interrupt(&mut self) {
            assert!(self.computer.waits);
            self.computer.waits = false;
            self.interrupts += 1;
            self.clock.fired();
        }

        /// Enters the kernel, because of the timer or for a call that does `act`, and
        /// returns to a program or sleeps.
        fn enter(&mut self, is_timer: bool, act: impl FnOnce(&mut Program)) {
            let now = self.now();
            self.program.core.advance(now);
            if is_timer {
                self.take_interrupt();
            }
            self.work();
            act(&mut self.program);
            self.work();
            let _ = self.program.core.schedule();
            self.arm();
            self.check();
        }

        /// Checks that the kernel is entered at the deadline at the latest, if nothing
        /// else happens.
        fn check(&self) {
            if self.computer.waits {
                return;
            }
            let left = self.computer.until_fired();
            let Some(deadline) = self.program.core.deadline() else {
                // Nobody needs to know the time, unless it would stop.
                let is_enough = left.is_some_and(|left| left <= SECOND + SECOND / 1000);
                assert!(self.clock.source == Source::Counter || is_enough);
                return;
            };
            let left = left.expect("nothing ends the turn, so the computer is frozen");
            let distance = time_of(
                deadline.saturating_sub(self.clock.now),
                self.clock.per_second,
            );
            // The kernel cannot know that the timer is slower than it thinks. It then fires
            // too late by a part of the time for which it was set, which is at most a turn.
            let real = self.computer.timer_speed;
            let missing = self.clock.timer_per_second.saturating_sub(real);
            let late =
                time_of(MACHINE.turn, self.clock.per_second) / 1000 * (missing / (real / 1000));
            // One tick of the clock and one of the timer, because both are rounded.
            let rounded = time_of(1, self.clock.per_second) + time_of(1, self.computer.timer_speed);
            assert!(
                left <= distance + rounded + late,
                "the turn ends in {distance}, and the timer fires in {left}"
            );
        }

        /// Lets the current Thread run for `time`, or until the timer fires. Returns
        /// whether it fired. Without a current Thread, the processor sleeps for so long.
        fn run(&mut self, time: u64) -> bool {
            let left = match self.computer.until_fired() {
                _ if self.computer.waits => 0,
                Some(left) => left,
                None => u64::MAX,
            };
            self.computer.pass(time.min(left));
            left <= time
        }
    }

    /// A computer whose timer and counter have never been used.
    fn computer(counter: u64, timer_speed: u64) -> Computer {
        Computer {
            time: 0,
            counter: (counter, 77_000),
            timer_speed,
            timer: (0, 0),
            has_stopped: true,
            waits: false,
            accesses: [0; 2],
        }
    }

    /// Speeds of the counter and the timer, and what the kernel thinks about the timer.
    /// Some are far from what it thinks, and one timer counts in steps of 128 ticks of the
    /// clock.
    const SPEEDS: [(u64, u64, u64); 8] = [
        (1_000_000_000, 1_000_000_000, 1_000_000_000),
        (3_187_202_000, 1_000_000_000, 1_000_000_000),
        (3_187_202_000, 1_001_000_000, 1_000_000_000),
        (3_187_202_000, 999_000_000, 1_000_000_000),
        (3_187_202_000, 2_000_000_000, 1_000_000_000),
        (3_187_202_000, 500_000_000, 1_000_000_000),
        (3_200_000_000, 25_000_000, 25_000_000),
        (100_000_000, 4_000_000_000, 4_000_000_000),
    ];

    /// Random steps with four Threads that compute, wake each other, yield and wait, and
    /// that ask for signals of the timer. The timer fires at any moment, also while the
    /// kernel works and while nobody runs. After each step, [`Kernel::check`] looks for a
    /// deadline at which nothing enters the kernel.
    #[test]
    fn no_timer_is_missed() {
        let rounds = if cfg!(miri) { 60 } else { 6_000 };
        for kind in [Source::Counter, Source::Timer] {
            // One of each kind is enough for Miri: exact, too slow, and with large steps.
            let step = if cfg!(miri) { 3 } else { 1 };
            for (counter, timer, believed) in SPEEDS.into_iter().step_by(step) {
                // A timer that is the clock is always right about itself.
                let believed = if kind == Source::Timer {
                    timer
                } else {
                    believed
                };
                with_program(|mut program| {
                    program.add_devices();
                    for index in 0..3 {
                        program.make_thread(10 + index, 39 + index);
                    }
                    let computer = computer(counter, timer);
                    let mut kernel = Kernel::new(program, kind, believed, computer);
                    let turn = time_of(MACHINE.turn, kernel.clock.per_second);
                    let [mut jumps, mut sleeps, mut alarms] = [0; 3];
                    kernel.arm();
                    for _ in 0..rounds {
                        kernel.slowest = kernel.numbers.one_of(&[0, turn / 50, turn / 3]);
                        let longest = kernel.numbers.one_of(&[turn / 100, turn / 4, 3 * turn]);
                        let time = kernel.numbers.below(longest + 1);
                        let is_asleep = kernel.program.core.current().is_none();
                        let has_deadline = kernel.program.core.deadline().is_some();
                        sleeps += u32::from(is_asleep);
                        alarms += u32::from(is_asleep && has_deadline);
                        let is_timer = kernel.run(time);
                        if kernel.numbers.below(500) == 0 {
                            // The counter jumps, back or forward.
                            kernel.computer.counter.1 = kernel.numbers.below(1 << 40);
                            jumps += 1;
                        }
                        let slot = kernel.numbers.one_of(&[2, 10, 11, 12]);
                        let deed = if is_timer { 9 } else { kernel.numbers.below(7) };
                        // Up to a turn, in ticks of 10,000 billionths of a second.
                        let ticks = kernel.numbers.below(MACHINE.turn + 1);

                        kernel.enter(is_timer, |program| {
                            let slot = program.slot(slot);
                            match deed {
                                0 | 1 => program.core.start(slot).unwrap(),
                                2 | 3 => program.core.stop(slot).unwrap(),
                                4 => program.core.yield_now(),
                                5 | 6 => {
                                    let all = program.slot(INTERRUPTS);
                                    program.core.set_timer(all, 176, ticks * 10_000).unwrap();
                                }
                                _ => {}
                            }
                        });
                    }
                    assert!(cfg!(miri) || jumps > 0 && sleeps > 100 && kernel.interrupts > 100);
                    assert!(cfg!(miri) || alarms > 50, "nobody slept with a timer");
                });
            }
        }
    }

    /// Lets two Threads wake each other and wait, `count` times. Each time, one of them runs
    /// for `time`. They keep the rest of their turns meanwhile, as with a message.
    fn wake_each_other(kernel: &mut Kernel, count: u64, time: u64) {
        let [first, second] = [10, 11].map(|index| Some(kernel.program.object(index)));
        for _ in 0..count {
            while kernel.run(time) {
                kernel.enter(true, |_| {});
            }
            let current = kernel.program.core.current();
            assert!(current == first || current == second);
            // Each waits at the Notification of its own.
            let [own, partner] = if current == first { [20, 21] } else { [21, 20] };
            kernel.enter(false, |program| {
                program.core.signal(program.slot(partner)).unwrap();
                program.core.wait(program.slot(own)).unwrap();
            });
        }
    }

    /// Changing to another Thread costs almost no access to the timer if the processor has a
    /// steady counter, and about one otherwise.
    #[test]
    fn a_change_of_thread_leaves_the_timer_alone() {
        const CHANGES: u64 = if cfg!(miri) { 100 } else { 10_000 };
        for (kind, reads) in [(Source::Counter, 0), (Source::Timer, 1)] {
            with_program(|mut program| {
                program.retype(ObjectType::Notification, 2, 20);
                for index in [10, 11] {
                    program.make_thread(index, 50);
                    program.core.start(program.slot(index)).unwrap();
                }
                assert!(program.core.schedule().is_some());
                let computer = computer(1_000_000_000, 1_000_000_000);
                let mut kernel = Kernel::new(program, kind, 1_000_000_000, computer);
                kernel.arm();
                // Of the turn of 1,000 ticks, each one takes 2.
                wake_each_other(&mut kernel, CHANGES, 2_000);
                let [read, set] = kernel.computer.accesses;
                assert!(set <= CHANGES / 20, "{CHANGES} changes set it {set} times");
                // One for each entry, and one before each time that the timer is set.
                let expected = reads * (CHANGES + kernel.interrupts + set);
                assert_eq!(read, expected, "{kind:?}");
            });
        }
    }

    /// While one Thread computes, the timer interrupts it once in each turn. If the timer is
    /// faster than the kernel thinks, it comes too early, but each time by less.
    #[test]
    fn early_interrupts_end() {
        for (counter, timer, believed) in SPEEDS {
            with_program(|program| {
                let mut kernel =
                    Kernel::new(program, Source::Counter, believed, computer(counter, timer));
                kernel.arm();
                let turns = if cfg!(miri) { 3 } else { 100 };
                let length = time_of(MACHINE.turn, counter);
                while kernel.computer.time < turns * length {
                    assert!(kernel.run(u64::MAX), "the Thread computes for ever");
                    kernel.enter(true, |_| {});
                }
                // Half of the distance is left each time if it is twice as fast, and the
                // first distance has 10 binary digits.
                let most = if timer > believed { 11 } else { 1 };
                let interrupts = kernel.interrupts;
                assert!(interrupts <= turns * most, "{interrupts} in {turns} turns");
            });
        }
    }
}
