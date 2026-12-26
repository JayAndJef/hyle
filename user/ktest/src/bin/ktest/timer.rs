//! The timer that the kernel offers to one program, in real time.
//!
//! **A computer that is busy must not fail these tests.** The computer that runs QEMU can stop
//! it for a moment at any time. That makes signals late, but never early. So "too early" fails
//! at once, and "too late" only if every try was late. With a steady counter, as with KVM, the best
//! try must be [exact to 2 ms](Clock::latest).

use core::sync::atomic::{AtomicU64, Ordering};

use abi::{BootInfo, Error, SlotName, object};
use ktest::{kernel, say};

use crate::kit::{DATA, HIGHEST, Kit};

/// All interrupts.
const INTERRUPTS: SlotName = SlotName::own(BootInfo::INTERRUPTS);
/// The number of the timer.
const TIMER: u64 = 176;
/// How many billionths of a second a thousandth has.
const MILLISECOND: u64 = 1_000_000;
/// The bit that the timer sets.
const TIME: u64 = 1 << 3;
/// Another bit, which the tests set themselves.
const OTHER: u64 = 1 << 5;
/// How often a test tries again if something was too late.
const TRIES: u32 = 20;

/// Runs all tests of this module.
pub fn run(info: &BootInfo) {
    let mut kit = Kit::new();
    let bell = kit.object(object::NOTIFICATION, 0);
    let [time, other] = [TIME, OTHER].map(|badge| {
        let slot = kit.slot();
        assert_eq!(kernel::copy(bell, slot, DATA, badge), Ok(()));
        slot
    });
    let clock = Clock {
        per_second: info.clock_rate,
        is_steady: info.clock_is_steady == 1,
        bell,
        time,
        other,
    };
    refused();
    clock.connect(true);
    clock.wakes_a_sleeping_processor();
    clock.one_after_another();
    clock.replaces();
    clock.ends();
    clock.loses();
    clock.tells_the_time();
    clock.interrupts_a_turn(&mut kit);
    clock.connect(false);
    kit.finish();
}

/// Mistakes give the specified errors.
fn refused() {
    let set = |number| kernel::set_timer(INTERRUPTS, number, MILLISECOND);
    assert_eq!(set(TIMER + 1), Err(Error::OutOfRange));
    assert_eq!(set(TIMER - 1), Err(Error::InvalidInterrupt));
    assert_eq!(set(0), Err(Error::InvalidInterrupt));
    let devices = SlotName::own(BootInfo::DEVICES);
    let message = kernel::message_of(INTERRUPTS, TIMER, devices, 0);
    assert_eq!(message, Err(Error::InvalidInterrupt));
    let table = SlotName::own(BootInfo::TABLE);
    let wrong = kernel::set_timer(table, TIMER, MILLISECOND);
    assert_eq!(wrong, Err(Error::WrongKind));
}

/// Asks for a signal after this many billionths of a second. Returns the kernel's time.
fn set(nanoseconds: u64) -> u64 {
    match kernel::set_timer(INTERRUPTS, TIMER, nanoseconds) {
        Ok(now) => now,
        Err(error) => panic!("`set_timer` failed: {error:?}"),
    }
}

/// What the tests need: how to measure time, and a Notification.
struct Clock {
    /// How often the counter of the processor counts in a second.
    per_second: u64,
    /// Whether it is also the clock of the kernel.
    is_steady: bool,
    /// The Notification without a badge.
    bell: SlotName,
    /// The same, with the bit [`TIME`].
    time: SlotName,
    /// The same, with the bit [`OTHER`].
    other: SlotName,
}

impl Clock {
    /// Connects the timer with the Notification, or with none.
    fn connect(&self, is_connected: bool) {
        let bell = if is_connected { self.time.raw() } else { 0 };
        assert_eq!(kernel::bind(INTERRUPTS, TIMER, bell), Ok(()));
    }

    /// Returns how many billionths of a second have passed since the counter showed `start`.
    fn since(&self, start: u64) -> u64 {
        let counted = u128::from(kernel::read_counter() - start);
        let passed = counted * 1_000_000_000 / u128::from(self.per_second);
        u64::try_from(passed).unwrap_or(u64::MAX)
    }

    /// Checks that this much time can have passed when the signal for `asked` came.
    ///
    /// If the counter is not steady, the kernel measures with another clock. It has found out the
    /// speeds of both at boot, and each result can be wrong. So a tenth is allowed then.
    fn check(&self, asked: u64, passed: u64) {
        let least = if self.is_steady {
            asked
        } else {
            asked - asked / 10
        };
        assert!(passed >= least, "{passed} ns instead of {asked}: too early");
    }

    /// Waits for the timer and nothing else.
    fn wait(&self) {
        assert_eq!(kernel::wait(self.bell), Ok(TIME));
    }

    /// Computes for so long.
    fn compute(&self, nanoseconds: u64) {
        let start = kernel::read_counter();
        while self.since(start) < nanoseconds {
            core::hint::spin_loop();
        }
    }

    /// Checks that the timer has not signalled.
    fn is_silent(&self) {
        assert_eq!(kernel::signal(self.other), Ok(()));
        assert_eq!(kernel::wait(self.bell), Ok(OTHER));
    }

    /// Returns when the best of all tries must be over, if the timer is set for `wanted`. Without
    /// KVM, QEMU imitates the processor and is slow, so `without_kvm` counts.
    const fn latest(&self, wanted: u64, without_kvm: u64) -> u64 {
        if self.is_steady {
            wanted + 2 * MILLISECOND
        } else {
            without_kvm
        }
    }

    /// Nobody can run while this Thread waits, so the processor sleeps. The timer wakes it.
    fn wakes_a_sleeping_processor(&self) {
        let mut best = u64::MAX;
        for _ in 0..TRIES {
            let start = kernel::read_counter();
            set(3 * MILLISECOND);
            self.wait();
            let passed = self.since(start);
            self.check(3 * MILLISECOND, passed);
            best = best.min(passed);
        }
        say!("ktest: the timer signals after 3 ms, at best {best} ns after the call");
        let latest = self.latest(3 * MILLISECOND, 10 * MILLISECOND);
        assert!(best < latest, "always too late: {best} ns");
    }

    /// Each signal belongs to one `set_timer`. The second one comes as exactly as the first.
    fn one_after_another(&self) {
        let is_exact = (0..TRIES).any(|_| {
            let start = kernel::read_counter();
            set(3 * MILLISECOND);
            self.wait();
            let middle = kernel::read_counter();
            let first = self.since(start);
            // No `acknowledge`.
            set(2 * MILLISECOND);
            self.wait();
            let second = self.since(middle);
            self.check(3 * MILLISECOND, first);
            self.check(2 * MILLISECOND, second);
            first.max(second) < 10 * MILLISECOND
        });
        assert!(is_exact, "one of the two is always far too late");
        self.compute(5 * MILLISECOND);
        self.is_silent();
    }

    /// A new time replaces the old one, also if it is longer.
    fn replaces(&self) {
        let is_soon = (0..TRIES).any(|_| {
            let start = kernel::read_counter();
            set(1_000 * MILLISECOND);
            set(3 * MILLISECOND);
            self.wait();
            self.since(start) < 500 * MILLISECOND
        });
        assert!(is_soon, "a shorter time does not replace the old one");

        let was_replaced = (0..TRIES).any(|_| {
            let start = kernel::read_counter();
            set(20 * MILLISECOND);
            let middle = kernel::read_counter();
            set(40 * MILLISECOND);
            if self.since(start) > 15 * MILLISECOND {
                // The first time may have been over before. The second one is still running.
                set(0);
                self.forget();
                return false;
            }
            self.wait();
            self.check(40 * MILLISECOND, self.since(middle));
            true
        });
        assert!(was_replaced, "20 ms are never enough for two calls");
        self.is_silent();
    }

    /// Takes all signals that have come.
    fn forget(&self) {
        assert_eq!(kernel::signal(self.other), Ok(()));
        assert!(kernel::wait(self.bell).is_ok());
    }

    /// 0 ends the time without a signal.
    fn ends(&self) {
        let has_ended = (0..TRIES).any(|_| {
            let start = kernel::read_counter();
            set(20 * MILLISECOND);
            set(0);
            if self.since(start) > 15 * MILLISECOND {
                self.forget();
                return false;
            }
            self.compute(30 * MILLISECOND);
            self.is_silent();
            true
        });
        assert!(has_ended, "20 ms are never enough for two calls");
    }

    /// If nobody is connected when the time is over, the signal is lost.
    fn loses(&self) {
        self.connect(false);
        set(MILLISECOND);
        self.compute(5 * MILLISECOND);
        self.connect(true);
        self.compute(5 * MILLISECOND);
        self.is_silent();
        // The time goes on while the connection changes.
        let start = kernel::read_counter();
        self.connect(false);
        set(30 * MILLISECOND);
        self.connect(true);
        if self.since(start) < 25 * MILLISECOND {
            self.wait();
            self.check(30 * MILLISECOND, self.since(start));
        }
        set(0);
        self.forget();
    }

    /// The times that `set_timer` returns never go back. A pause between two of them makes the
    /// second one larger by at least its length.
    fn tells_the_time(&self) {
        const PAUSE: u64 = 3 * MILLISECOND;
        let mut last = set(0);
        assert!(last > 0, "no time has passed since boot");
        for _ in 0..1_000 {
            let now = set(0);
            assert!(now >= last, "back from {last} to {now}");
            last = now;
        }
        let mut best = u64::MAX;
        for _ in 0..TRIES {
            let start = set(PAUSE);
            assert!(start >= last, "back from {last} to {start}");
            self.wait();
            last = set(0);
            // Both are times of the same clock, so nothing may be missing here.
            let passed = last - start;
            assert!(passed >= PAUSE, "only {passed} ns from {start} to {last}");
            best = best.min(last - start);
        }
        say!("ktest: a pause of 3 ms takes {best} ns at best by the kernel's time");
        assert!(best < 10 * MILLISECOND, "far too much: {best} ns");
        // The time also goes on while the Thread computes and nobody has asked for a signal. A
        // tenth is allowed, as in `check`, because the kernel has measured the speeds.
        let goes_on = (0..TRIES).any(|_| {
            let start = set(0);
            self.compute(20 * MILLISECOND);
            let passed = set(0) - start;
            (18 * MILLISECOND..40 * MILLISECOND).contains(&passed)
        });
        assert!(goes_on, "20 ms are never 20 ms by the kernel's time");
        self.is_silent();
    }

    /// Another Thread computes with a lower priority. The signal comes in the middle of its
    /// turn, which has 10 ms.
    fn interrupts_a_turn(&self, kit: &mut Kit) {
        let other = kit.thread(HIGHEST - 1, count, 0);
        assert_eq!(kernel::start(other), Ok(()));
        let mut best = u64::MAX;
        let mut has_computed = false;
        for _ in 0..TRIES {
            let before = ROUNDS.load(Ordering::Relaxed);
            let start = kernel::read_counter();
            set(2 * MILLISECOND);
            self.wait();
            let passed = self.since(start);
            self.check(2 * MILLISECOND, passed);
            has_computed |= ROUNDS.load(Ordering::Relaxed) != before;
            best = best.min(passed);
        }
        say!("ktest: next to a Thread that computes, 2 ms take {best} ns at best");
        assert!(has_computed, "the other Thread never ran");
        // At 7 ms, only the end of a turn would help.
        let latest = self.latest(2 * MILLISECOND, 7 * MILLISECOND);
        assert!(best < latest, "always too late: {best} ns");
        assert_eq!(kernel::stop(other), Ok(()));
    }
}

/// How often [`count`] has gone round.
static ROUNDS: AtomicU64 = AtomicU64::new(0);

/// Counts for ever.
extern "C" fn count(_: u64) -> ! {
    loop {
        ROUNDS.fetch_add(1, Ordering::Relaxed);
    }
}
