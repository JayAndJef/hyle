//! The shares of the processor's time: what each may use in a period, what it has
//! left, and what its Threads have used.
//!
//! `docs/spec/processor-time.md` specifies them. [`Shares`] only counts, and knows no
//! Threads: `thread` decides which share pays, and `queue` sorts the Threads by that. All
//! times are in ticks of the kernel's clock. The functions here keep rule 27 of the
//! invariants.

use abi::Error;

use crate::addr::{PhysAddr, SizeBits};
use crate::cap::{Cap, Range};
use crate::ops::{Budget, Core, Progress};
use crate::queue::Queues;
use crate::slot::{SlotAddr, store_cap};
use crate::tree;

/// How many shares there are.
pub(crate) const SHARES: u64 = 64;

/// The same, as the length of an array.
const COUNT: usize = 64;

/// How many periods there are in one second.
const PERIODS_PER_SECOND: u64 = 10;

/// The amount that stands for all of the time.
const WHOLE: u64 = 1000;

/// How many nanoseconds one second has.
const NANOSECONDS: u64 = 1_000_000_000;

/// The number of a share, from 0 to 63.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Number(u64);

impl Number {
    /// Wraps the number of a share. Returns `None` if it is above 63.
    pub(crate) const fn new(number: u64) -> Option<Self> {
        if number < SHARES {
            Some(Self(number))
        } else {
            None
        }
    }

    /// Returns the number.
    pub(crate) const fn get(self) -> u64 {
        self.0
    }

    /// Returns the bit that stands for this share.
    pub(crate) const fn bit(self) -> u64 {
        1 << self.0
    }

    /// Returns its position in an array with one element for each share.
    fn index(self) -> usize {
        // At most 63, so it always fits.
        usize::try_from(self.0).unwrap_or(0)
    }
}

/// How much of the time a share gets, in thousandths: from 0 to 1,000.
///
/// # Examples
/// ```
/// use kcore::share::Amount;
///
/// assert_eq!(Amount::new(200).unwrap().get(), 200);
/// assert!(Amount::new(1001).is_err());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Amount(u64);

impl Amount {
    /// A share with this amount covers nobody.
    const NOTHING: Self = Self(0);

    /// Wraps a number of thousandths.
    ///
    /// # Errors
    /// `InvalidAmount` if it is above 1,000.
    pub const fn new(thousandths: u64) -> Result<Self, Error> {
        if thousandths <= WHOLE {
            Ok(Self(thousandths))
        } else {
            Err(Error::InvalidAmount)
        }
    }

    /// Returns the number of thousandths.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// What a Thread stores to name a share: 64 times how often that one had been set, plus
/// its number. 0 names none.
///
/// So the next `set_share` takes the share from all Threads that use it, and nobody has
/// to look for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stored(u64);

impl Stored {
    /// Reads what a Thread stores.
    pub(crate) const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns what to store.
    pub(crate) const fn raw(self) -> u64 {
        self.0
    }
}

/// What the kernel remembers about one share.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Share {
    /// How much of the time it gets.
    amount: Amount,
    /// What it has left of the current period.
    left: u64,
    /// How long the Threads have run that it stands for, since it was set.
    used: u64,
    /// How often `set_share` has set it, plus 1. So no share is stored as 0.
    times_set: u64,
}

impl Share {
    /// A share as it is after boot.
    const NEW: Self = Self {
        amount: Amount::NOTHING,
        left: 0,
        used: 0,
        times_set: 1,
    };
}

/// All shares, and the period.
#[derive(Debug)]
pub(crate) struct Shares {
    /// Each share, in the order of their numbers.
    all: [Share; COUNT],
    /// How long a period is. Never 0.
    period: u64,
    /// When the current period ends.
    end: u64,
    /// Bit `n` is set exactly if share `n` has time left.
    has_time: u64,
    /// Bit `n` is set exactly if share `n` has an amount.
    has_amount: u64,
    /// Bit `n` is set if share `n` is used up, but servers can still be in its rings. The
    /// kernel must let them pay for themselves.
    to_move: u64,
    /// Bit `n` is set while a `set_share` for share `n` is unfinished.
    unfinished: u64,
}

impl Shares {
    /// Starts the first period, for a clock with this many ticks in a second.
    pub(crate) const fn new(ticks_per_second: u64) -> Self {
        let period = match ticks_per_second / PERIODS_PER_SECOND {
            0 => 1,
            period => period,
        };
        Self {
            all: [Share::NEW; COUNT],
            period,
            end: period,
            has_time: 0,
            has_amount: 0,
            to_move: 0,
            unfinished: 0,
        }
    }

    /// Returns one share.
    fn share(&self, number: Number) -> Share {
        self.all.get(number.index()).copied().unwrap_or(Share::NEW)
    }

    /// Changes one share, and its two marks with it. Nothing else changes these.
    fn set(&mut self, number: Number, share: Share) {
        if let Some(place) = self.all.get_mut(number.index()) {
            *place = share;
        }
        self.has_time &= !number.bit();
        self.has_amount &= !number.bit();
        if share.left > 0 {
            self.has_time |= number.bit();
        }
        if share.amount != Amount::NOTHING {
            self.has_amount |= number.bit();
        }
    }

    /// Returns how much time an amount is in one period.
    const fn in_ticks(&self, amount: Amount) -> u64 {
        // A period has at most 10^9 ticks, so this is far from the largest number.
        amount.0.saturating_mul(self.period) / WHOLE
    }

    /// Returns what a Thread stores to use a share from now on.
    pub(crate) fn stored(&self, number: Number) -> Stored {
        // `set_share` would have to run 2^58 times before this is too large.
        let times = self.share(number).times_set.saturating_mul(SHARES);
        Stored(times.saturating_add(number.0))
    }

    /// Returns the share that a Thread has stored, if it still is the same one. `None` if
    /// `set_share` has set it since then, or if this names none.
    pub(crate) fn right(&self, stored: Stored) -> Option<Number> {
        let number = Number::new(stored.0 % SHARES)?;
        (self.stored(number) == stored).then_some(number)
    }

    /// Returns the marks of the shares that have time left.
    pub(crate) const fn has_time(&self) -> u64 {
        self.has_time
    }

    /// Reports whether a share has time left.
    pub(crate) const fn covers(&self, number: Number) -> bool {
        self.has_time & number.bit() != 0
    }

    /// Returns the marks of the shares that are used up while servers can still be in
    /// their rings.
    pub(crate) const fn to_move(&self) -> u64 {
        self.to_move
    }

    /// Forgets that servers have to move, except for these shares.
    pub(crate) const fn keep_to_move(&mut self, shares: u64) {
        self.to_move &= shares;
    }

    /// Returns how much time a share has left.
    pub(crate) fn left(&self, number: Number) -> u64 {
        self.share(number).left
    }

    /// Returns how much a share gets.
    pub(crate) fn amount(&self, number: Number) -> Amount {
        self.share(number).amount
    }

    /// Returns how much time a share has at the start of a period.
    pub(crate) fn most(&self, number: Number) -> u64 {
        self.in_ticks(self.share(number).amount)
    }

    /// Reports whether the period counts for [`Shares::next_period`] because of this share.
    pub(crate) const fn is_awaited(&self, number: Number) -> bool {
        self.has_amount & number.bit() != 0
    }

    /// Reports whether servers can be in the rings of a share that pays for them no more.
    pub(crate) const fn is_to_move(&self, number: Number) -> bool {
        self.to_move & number.bit() != 0
    }

    /// Reports whether a `set_share` for this share is unfinished. Threads that have lost
    /// the share can still be in its rings then.
    pub(crate) const fn is_unfinished(&self, number: Number) -> bool {
        self.unfinished & number.bit() != 0
    }

    /// Reports whether the current period has begun at `now` and has not ended. The last
    /// one goes on for ever: the clock cannot show its end.
    pub(crate) const fn is_in_period(&self, now: u64) -> bool {
        self.end.saturating_sub(self.period) <= now && (now < self.end || self.end == u64::MAX)
    }

    /// Returns how long the Threads of a share have run, in nanoseconds, if a second has
    /// this many ticks. 0 while a `set_share` is unfinished.
    pub(crate) fn used(&self, number: Number, ticks_per_second: u64) -> u64 {
        if self.is_unfinished(number) {
            return 0;
        }
        nanoseconds(self.share(number).used, ticks_per_second)
    }

    /// Lets a share pay for this much time. What it does not have any more is free. If this
    /// has used it up, its servers have to move.
    pub(crate) fn charge(&mut self, number: Number, ticks: u64) {
        let mut share = self.share(number);
        let had_time = share.left > 0;
        share.used = share.used.saturating_add(ticks);
        share.left = share.left.saturating_sub(ticks);
        self.set(number, share);
        if had_time && share.left == 0 {
            self.to_move |= number.bit();
        }
    }

    /// Begins a new period if the current one is over: each share has its whole amount
    /// again. Periods in which the kernel has not looked at the time are left out.
    pub(crate) fn begin_period(&mut self, now: u64) {
        if now < self.end {
            return;
        }
        // The periods are counted from boot. `period` is never 0.
        let since = now.checked_rem(self.period).unwrap_or(0);
        self.end = now.saturating_sub(since).saturating_add(self.period);
        let mut next = Number::new(0);
        while let Some(number) = next {
            let mut share = self.share(number);
            share.left = self.in_ticks(share.amount);
            self.set(number, share);
            next = Number::new(number.0.saturating_add(1));
        }
        // Whoever has time again pays for its servers again.
        self.to_move &= !self.has_time;
    }

    /// Returns when the next period begins, if any share has an amount. Otherwise that
    /// changes nothing.
    pub(crate) const fn next_period(&self) -> Option<u64> {
        if self.has_amount == 0 {
            None
        } else {
            Some(self.end)
        }
    }

    /// Takes a share from all Threads that use it. Its amount is 0 then, and it has used
    /// no time.
    pub(crate) fn take_away(&mut self, number: Number) {
        let times_set = self.share(number).times_set.saturating_add(1);
        let share = Share {
            times_set,
            ..Share::NEW
        };
        self.set(number, share);
        self.to_move |= number.bit();
        self.unfinished |= number.bit();
    }

    /// Gives a share its amount, all of which it has left. Nobody is in its rings any more.
    pub(crate) fn give(&mut self, number: Number, amount: Amount) {
        let mut share = self.share(number);
        share.amount = amount;
        share.left = self.in_ticks(amount);
        self.set(number, share);
        self.unfinished &= !number.bit();
    }
}

#[cfg(test)]
impl Shares {
    /// Changes what a share has left, but not its mark.
    pub(crate) fn break_left(&mut self, number: Number, left: u64) {
        self.all[number.index()].left = left;
    }

    /// Changes the amount of a share, without any check.
    pub(crate) fn break_amount(&mut self, number: Number, amount: u64) {
        self.all[number.index()].amount = Amount(amount);
    }

    /// Turns the marks around that are set in the three masks: for time left, for an
    /// amount, and for servers to move.
    pub(crate) const fn break_marks(&mut self, marks: [u64; 3]) {
        self.has_time ^= marks[0];
        self.has_amount ^= marks[1];
        self.to_move ^= marks[2];
    }

    /// Lets the current period end earlier or later.
    pub(crate) const fn break_period(&mut self, end: u64) {
        self.end = end;
    }
}

/// Returns how many nanoseconds this many ticks of a clock are, rounded down.
fn nanoseconds(ticks: u64, per_second: u64) -> u64 {
    // The product of all ticks and 10^9 would be too large after a few seconds. The rest
    // is less than one second, so at most 10^10 ticks.
    let seconds = ticks.checked_div(per_second).unwrap_or(0);
    let rest = ticks.checked_rem(per_second).unwrap_or(0);
    let rest = rest.saturating_mul(NANOSECONDS).checked_div(per_second);
    let seconds = seconds.saturating_mul(NANOSECONDS);
    seconds.saturating_add(rest.unwrap_or(0))
}

impl Core {
    /// The size of the RAM that [`Core::boot_shares`] needs: 64 KiB.
    pub const SHARES_RAM: SizeBits = Queues::RAM;

    /// Boot only. Puts the capability for all shares into the empty slot `target`. It
    /// becomes the last child of the root (rule 11), so call this after
    /// [`Core::boot_ranges`].
    ///
    /// `ram` is where the kernel's queues have 64 KiB for the Threads that use a share.
    /// Without this call, no Thread can use one. It must not overlap any object.
    ///
    /// # Panics
    /// If the slot is not empty. If the RAM is not at a multiple of its size, is not inside
    /// the window, or covers the root. If this was called before.
    pub fn boot_shares(&mut self, target: SlotAddr, ram: PhysAddr) {
        let size = Self::SHARES_RAM;
        assert!(
            self.cap(target) == Cap::Empty,
            "{target:?} already holds a capability"
        );
        assert!(
            ram.is_aligned(size) && self.mem().contains(ram, size.bytes()),
            "the queues do not fit at {ram:?}"
        );
        self.assert_apart_from_root(ram, size);
        let root = self.root();
        self.threads_mut().queues_mut().use_ram(ram);
        let (mem, _) = self.parts();
        mem.clear(ram, size.bytes());
        let cap = Cap::Shares {
            first: 0,
            count: SHARES,
        };
        store_cap(mem, target, cap);
        tree::insert_last(mem, root, target);
    }

    /// Gives a share its amount and starts it afresh: it has the whole amount left, and
    /// has used no time. All Threads that used it before use no share any more. The Ready
    /// ones go to the back of their queues, in the order that they had.
    ///
    /// Each of these takes one step. Until the last one is done, the share has the amount
    /// 0. If nobody finishes the work, the next call for this share goes on with it.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `shares` does not hold Shares,
    /// `OutOfRange` if `number` is not in its range.
    pub fn set_share(
        &mut self,
        shares: SlotAddr,
        number: u64,
        amount: Amount,
        budget: &mut Budget,
    ) -> Result<Progress, Error> {
        let number = self.share_in(shares, number)?;
        let (mem, watched) = self.parts();
        Ok(watched.threads.set_share(mem, number, amount, budget))
    }

    /// Lets a Thread use a share instead of the one it had. A Ready one goes to the back of
    /// its queue, unless a client pays for it.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `thread` does not hold a Thread, then
    /// as [`Core::set_share`].
    pub fn use_share(
        &mut self,
        thread: SlotAddr,
        shares: SlotAddr,
        number: u64,
    ) -> Result<(), Error> {
        let thread = self.thread(thread)?;
        let number = self.share_in(shares, number)?;
        let (mem, watched) = self.parts();
        watched.threads.use_share(mem, thread, number);
        Ok(())
    }

    /// Returns how long the Threads have run that a share stands for since
    /// [`Core::set_share`], in nanoseconds. This includes the time that was free.
    ///
    /// # Errors
    /// As [`Core::set_share`].
    pub fn time_used(&self, shares: SlotAddr, number: u64) -> Result<u64, Error> {
        let number = self.share_in(shares, number)?;
        let ticks_per_second = self.machine().ticks_per_second;
        Ok(self.threads().shares().used(number, ticks_per_second))
    }

    /// Returns the share with this number, if the capability in `slot` is for it.
    fn share_in(&self, slot: SlotAddr, number: u64) -> Result<Number, Error> {
        let range = match self.cap(slot) {
            Cap::Shares { first, count } => Range { first, count },
            Cap::Empty => return Err(Error::EmptySlot),
            _ => return Err(Error::WrongKind),
        };
        let wanted = Range {
            first: number,
            count: 1,
        };
        match Number::new(number) {
            Some(number) if range.includes(wanted) => Ok(number),
            _ => Err(Error::OutOfRange),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::BTreeMap;
    use std::vec::Vec;

    use abi::number;

    use super::*;
    use crate::calls::handle;
    use crate::cap::{ObjectType, ThreadSize};
    use crate::machine::REGISTERS;
    use crate::testing::{Charge, MACHINE, Program, SHARES as ALL, steps, with_program};
    use crate::thread::{Priority, State, load_state};

    /// One thousandth of a second, in ticks of the clock in these tests.
    const MS: u64 = MACHINE.ticks_per_second / 1000;
    /// A period of 100 ms.
    const PERIOD: u64 = 100 * MS;

    fn share(number: u64) -> Number {
        Number::new(number).unwrap()
    }

    fn amount(thousandths: u64) -> Amount {
        Amount::new(thousandths).unwrap()
    }

    /// Checks that the marks say what the shares have.
    fn check_marks(shares: &Shares) {
        for number in (0..SHARES).map(share) {
            let own = shares.share(number);
            assert_eq!(shares.covers(number), own.left > 0);
            assert_eq!(shares.has_amount & number.bit() != 0, own.amount.0 > 0);
            assert!(own.left <= shares.in_ticks(own.amount));
        }
    }

    #[test]
    fn a_share_has_its_amount_in_each_period() {
        let mut shares = Shares::new(MACHINE.ticks_per_second);
        assert_eq!(shares.next_period(), None);
        let [a, b] = [1, 63].map(share);
        shares.give(a, amount(200));
        shares.give(b, amount(1));
        check_marks(&shares);
        assert_eq!(shares.next_period(), Some(PERIOD));
        assert_eq!([a, b].map(|number| shares.left(number)), [20 * MS, 10]);
        // More than it has left is free, but it counts as used.
        shares.charge(a, 20 * MS - 1);
        assert!(!shares.is_to_move(a));
        shares.charge(a, 5);
        assert!(shares.is_to_move(a));
        shares.keep_to_move(0);
        shares.charge(a, 7);
        assert!(!shares.is_to_move(a), "it was used up before");
        check_marks(&shares);
        assert_eq!(shares.has_time(), b.bit());
        assert_eq!(shares.share(a).used, 20 * MS + 11);

        shares.begin_period(PERIOD - 1);
        assert_eq!(shares.left(a), 0);
        shares.begin_period(PERIOD);
        assert_eq!([a, b].map(|number| shares.left(number)), [20 * MS, 10]);
        assert_eq!(shares.next_period(), Some(2 * PERIOD));
        check_marks(&shares);
        // What was not used is lost, however many periods have passed.
        shares.begin_period(1000 * PERIOD + 3);
        assert_eq!(shares.left(b), 10);
        assert_eq!(shares.next_period(), Some(1001 * PERIOD));
        shares.begin_period(u64::MAX);
        assert_eq!(shares.next_period(), Some(u64::MAX));
    }

    #[test]
    fn setting_a_share_takes_it_from_everybody() {
        let mut shares = Shares::new(MACHINE.ticks_per_second);
        let number = share(5);
        assert_eq!(shares.right(Stored::from_raw(0)), None);
        assert_eq!(shares.right(Stored::from_raw(5)), None);
        let old = shares.stored(number);
        assert_eq!(shares.right(old), Some(number));
        shares.give(number, amount(1000));
        shares.charge(number, 5);
        assert_eq!(shares.right(old), Some(number));
        shares.take_away(number);
        assert_eq!(shares.right(old), None);
        assert_eq!((shares.left(number), shares.share(number).used), (0, 0));
        check_marks(&shares);
        let new = shares.stored(number);
        assert_eq!(shares.right(new), Some(number));
        // Neither the next number nor a later time is the same share.
        for raw in [new.raw() + 1, new.raw() - 1, new.raw() + SHARES, u64::MAX] {
            assert_ne!(shares.right(Stored::from_raw(raw)), Some(number));
        }
    }

    #[test]
    fn a_share_can_run_for_centuries() {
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
                3_153_600_000 * NANOSECONDS,
            ),
            (u64::MAX, 10_000, u64::MAX),
        ] {
            assert_eq!(nanoseconds(ticks, per_second), expected, "{ticks}");
        }
    }

    /// Gives a share an amount, in one run.
    fn set(program: &mut Program, number: u64, thousandths: u64) {
        let shares = program.slot(ALL);
        let run = program
            .core
            .set_share(shares, number, amount(thousandths), &mut steps(1000));
        assert_eq!(run, Ok(Progress::Done));
    }

    /// Makes a Ready Thread in slot `index` with this priority and this share.
    fn worker(program: &mut Program, index: u64, priority: u64, number: u64) -> PhysAddr {
        let thread = program.make_thread(index, priority);
        let (slot, shares) = (program.slot(index), program.slot(ALL));
        program.core.use_share(slot, shares, number).unwrap();
        program.core.start(slot).unwrap();
        thread
    }

    /// Lets the chosen Threads compute until `end`. The kernel looks at the time only when
    /// [`Core::deadline`] says it. Returns who has run, and until when.
    fn compute(program: &mut Program, end: u64) -> Vec<(PhysAddr, u64)> {
        let mut runs: Vec<(PhysAddr, u64)> = Vec::new();
        while let Some(thread) = program.core.schedule() {
            let now = program.core.now();
            if now == end {
                break;
            }
            let deadline = program.core.deadline().unwrap();
            assert!(deadline > now, "the timer would fire at once, for ever");
            let next = deadline.min(end);
            program.core.advance(next);
            match runs.last_mut() {
                Some((last, until)) if *last == thread => *until = next,
                _ => runs.push((thread, next)),
            }
        }
        program.check_rules();
        runs
    }

    /// Returns how long each Thread has run.
    fn times(runs: &[(PhysAddr, u64)], start: u64) -> BTreeMap<u64, u64> {
        let mut times = BTreeMap::new();
        let mut last = start;
        for (thread, until) in runs {
            *times.entry(thread.raw()).or_default() += until - last;
            last = *until;
        }
        times
    }

    /// The first part of the example, with 40 programs in terminal 1 instead of 100.
    #[test]
    fn the_example_in_the_specification() {
        for is_first in [true, false] {
            with_program(|mut program| {
                program.add_shares();
                program.core.stop(program.slot(2)).unwrap();
                set(&mut program, 1, 200);
                set(&mut program, 2, 200);
                let mut other = None;
                if is_first {
                    other = Some(worker(&mut program, 50, 20, 2));
                }
                let many: Vec<_> = (8..48)
                    .map(|index| worker(&mut program, index, 20, 1))
                    .collect();
                let other = other.unwrap_or_else(|| worker(&mut program, 50, 20, 2));

                let runs = compute(&mut program, 40 * MS);
                let expected = if is_first {
                    [(other, 10), (many[0], 20), (many[1], 30), (other, 40)].to_vec()
                } else {
                    [(many[0], 10), (many[1], 20), (other, 40)].to_vec()
                };
                let runs: Vec<_> = runs.iter().map(|(who, end)| (*who, end / MS)).collect();
                assert_eq!(runs, expected);
                // From here on, time is spare: all take turns.
                let spare = compute(&mut program, PERIOD);
                assert_eq!(spare.len(), 6);
                assert!(spare.iter().all(|(who, _)| *who != other));

                // Whatever others do, one Thread gets the whole amount in each period.
                for period in 1..5 {
                    let start = period * PERIOD;
                    let runs = compute(&mut program, start + PERIOD);
                    assert!(times(&runs, start)[&other.raw()] >= 20 * MS);
                }
                let shares = program.slot(ALL);
                let [one, two] = [1, 2].map(|number| program.core.time_used(shares, number));
                assert_eq!(one.unwrap() + two.unwrap(), 500_000_000);
                assert!(two.unwrap() >= 100_000_000);
            });
        }
    }

    /// "The kernel runs a covered Thread if there is one", whatever priority others have.
    #[test]
    fn a_covered_thread_runs_before_all_others() {
        with_program(|mut program| {
            program.add_shares();
            let first = program.object(2);
            set(&mut program, 1, 100);
            set(&mut program, 2, 300);
            let [low, high] = [(10, 1, 1), (11, 2, 2)]
                .map(|(index, priority, number)| worker(&mut program, index, priority, number));
            let runs = compute(&mut program, PERIOD + 5 * MS);
            // The higher priority counts among the covered ones, and then only spare time
            // is left. A share that is used up does not end the turn.
            let expected = [
                (high, 30 * MS),
                (low, 40 * MS),
                (first, PERIOD),
                (high, PERIOD + 5 * MS),
            ];
            assert_eq!(runs, expected);
            // Without an amount, the first Thread comes first again.
            for number in [1, 2] {
                set(&mut program, number, 0);
            }
            assert_eq!(program.core.schedule(), Some(first));
            assert_eq!(program.core.time_left(), Some(MACHINE.turn));
        });
    }

    /// "Ready Threads that lose the share go to the back of their queues, in the order that
    /// they had." With every number of steps, and also if somebody gets the share in
    /// between.
    #[test]
    fn setting_a_share_works_in_steps() {
        for most in 1..7 {
            with_program(|mut program| {
                program.add_shares();
                set(&mut program, 9, 500);
                let shares = program.slot(ALL);
                let priority = Priority::new(7).unwrap();
                let threads: Vec<_> = (10..18)
                    .map(|index| {
                        // The numbers 12 and 15 use another share.
                        let number = if index % 3 == 0 { 8 } else { 9 };
                        worker(&mut program, index, 7, number)
                    })
                    .collect();
                let order = |program: &Program| {
                    let queues = program.core.threads().queues();
                    queues.order(program.core.mem(), priority)
                };
                assert_eq!(order(&program), threads);
                let mut runs = 0;
                loop {
                    let budget = &mut steps(most);
                    let run = program.core.set_share(shares, 9, amount(300), budget);
                    program.check_rules();
                    runs += 1;
                    let state = program.core.threads().shares().share(share(9));
                    if run == Ok(Progress::Done) {
                        assert_eq!((state.amount, state.left), (amount(300), 30 * MS));
                        break;
                    }
                    assert_eq!(run, Ok(Progress::Unfinished));
                    assert_eq!((state.amount, state.left), (amount(0), 0));
                }
                assert_eq!(runs, 6_u32.div_ceil(most));
                let left = [2, 5, 0, 1, 3, 4, 6, 7].map(|index: usize| threads[index]);
                assert_eq!(order(&program), left);
                for index in 10..18 {
                    let thread = program.object(index);
                    let threads = program.core.threads();
                    let own = threads.own_share(program.core.mem(), thread);
                    assert_eq!(own, (index % 3 == 0).then(|| share(8)));
                }
            });
        }
    }

    /// "A Thread that gets the share between two steps loses it again." "If the caller does
    /// not finish it, the amount stays 0, and the next `set_share` goes on with the work."
    #[test]
    fn nobody_gets_a_share_between_two_steps() {
        with_program(|mut program| {
            program.add_shares();
            set(&mut program, 9, 500);
            let shares = program.slot(ALL);
            for index in [10, 11] {
                worker(&mut program, index, 50, 9);
            }
            let run = program
                .core
                .set_share(shares, 9, amount(300), &mut steps(1));
            assert_eq!(run, Ok(Progress::Unfinished));
            let late = worker(&mut program, 12, 50, 9);
            // A new period does not bring its old amount back.
            program.core.advance(PERIOD + 1);
            program.check_rules();
            assert_eq!(program.core.threads().shares().left(share(9)), 0);
            set(&mut program, 9, 100);
            program.check_rules();
            let threads = program.core.threads();
            assert_eq!(threads.own_share(program.core.mem(), late), None);
            assert_eq!(threads.shares().left(share(9)), 10 * MS);
        });
    }

    /// The timer fires at the first of three moments: the share is used up, the turn ends, or
    /// the next period begins.
    #[test]
    fn the_deadline_is_the_first_moment_that_changes_something() {
        with_program(|mut program| {
            program.add_shares();
            let first = program.slot(2);
            let shares = program.slot(ALL);
            set(&mut program, 1, 50);
            assert!(program.core.schedule().is_some());
            assert_eq!(program.core.deadline(), Some(10 * MS), "the turn");
            program.core.use_share(first, shares, 1).unwrap();
            assert_eq!(program.core.deadline(), Some(5 * MS), "the share");
            program.core.advance(5 * MS);
            assert!(program.core.schedule().is_some());
            assert_eq!(program.core.deadline(), Some(10 * MS), "the turn");

            program.core.advance(96 * MS);
            assert!(program.core.schedule().is_some());
            assert_eq!(program.core.deadline(), Some(PERIOD), "the period");
            // Without any amount, a new period changes nothing.
            set(&mut program, 1, 0);
            assert_eq!(program.core.deadline(), Some(106 * MS), "the turn");
        });
    }

    #[test]
    fn a_started_thread_gets_the_share_of_its_caller() {
        with_program(|mut program| {
            program.add_shares();
            let shares = program.slot(ALL);
            let own = |program: &Program, index| {
                let threads = program.core.threads();
                threads.own_share(program.core.mem(), program.object(index))
            };
            for index in 10..13 {
                program.make_thread(index, 7);
            }
            // Neither uses a share.
            program.core.start(program.slot(10)).unwrap();
            assert_eq!(own(&program, 10), None);
            let first = program.slot(2);
            program.core.use_share(first, shares, 3).unwrap();
            program.core.start(program.slot(10)).unwrap();
            assert_eq!(own(&program, 10), None, "it was not Stopped");
            program.core.start(program.slot(11)).unwrap();
            assert_eq!(own(&program, 11), Some(share(3)));
            // It keeps its own share, also while it is Stopped, but not after `set_share`.
            let two = program.slot(12);
            program.core.use_share(two, shares, 4).unwrap();
            program.core.start(two).unwrap();
            assert_eq!(own(&program, 12), Some(share(4)));
            program.core.stop(two).unwrap();
            set(&mut program, 4, 10);
            assert_eq!(own(&program, 12), None);
            program.core.start(two).unwrap();
            assert_eq!(own(&program, 12), Some(share(3)));
            program.check_rules();
        });
    }

    /// "A Ready Thread goes to the back of its queue. Its state and its turn stay as they
    /// are. If it is the caller, its time counts for the new share from this call on."
    #[test]
    fn a_thread_changes_its_share() {
        with_program(|mut program| {
            program.add_shares();
            let shares = program.slot(ALL);
            for number in [1, 2] {
                set(&mut program, number, 500);
            }
            let [a, b] = [10, 11].map(|index| worker(&mut program, index, 7, 1));
            assert_eq!(program.core.schedule(), Some(a));
            program.core.advance(300);
            // Now it is Ready and has a part of its turn left.
            program.core.stop(program.slot(11)).unwrap();
            let first = program.slot(2);
            program.core.use_share(first, shares, 2).unwrap();
            assert_eq!(program.core.schedule(), Some(program.object(2)));
            program.core.start(program.slot(11)).unwrap();
            program.core.use_share(program.slot(10), shares, 2).unwrap();
            let queues = program.core.threads().queues();
            let order = queues.order(program.core.mem(), Priority::new(7).unwrap());
            assert_eq!(order, [b, a]);
            program.core.advance(500);
            program.core.use_share(first, shares, 1).unwrap();
            program.core.advance(600);
            let used = [1, 2].map(|number| program.core.time_used(shares, number));
            assert_eq!(used, [Ok(4_000_000), Ok(2_000_000)]);
            program.core.stop(first).unwrap();
            assert_eq!(program.core.schedule(), Some(b));
            program.core.stop(program.slot(11)).unwrap();
            assert_eq!(program.core.schedule(), Some(a));
            assert_eq!(program.core.time_left(), Some(MACHINE.turn - 300));
            // A Stopped Thread stays Stopped.
            program.core.stop(program.slot(10)).unwrap();
            program.core.use_share(program.slot(10), shares, 1).unwrap();
            assert_eq!(load_state(program.core.mem(), a), State::Stopped);
            program.check_rules();
        });
    }

    /// Makes a system call, and returns the result and the register for the time.
    fn make(program: &mut Program, number: u64, arguments: &[u64]) -> (Result<(), Error>, u64) {
        let format = MACHINE.registers;
        let mut registers = [0x77; REGISTERS];
        registers[format.number] = number;
        for (position, argument) in format.arguments.into_iter().zip(arguments) {
            registers[position] = *argument;
        }
        program.core.save_registers(&registers);
        assert_eq!(handle(&mut program.core, &mut steps(100)), None);
        program.check_rules();
        let registers = program.core.registers().unwrap();
        let result = Error::from_number(registers[format.number]).map_or(Ok(()), Err);
        (result, registers[format.badge])
    }

    #[test]
    fn checks_come_in_the_order_of_the_specification() {
        with_program(|mut program| {
            use Error::{
                EmptySlot, InvalidAmount, InvalidCall, InvalidSlot, OutOfRange, WrongKind,
            };
            program.add_shares();
            program.retype(ObjectType::Thread(ThreadSize::Small), 1, 10);
            let narrowed = make(&mut program, number::NARROW, &[ALL, 20, 4, 2]);
            assert_eq!(narrowed.0, Ok(()));
            for (call, arguments, error) in [
                (number::SET_SHARE, [99, 99, 1001], InvalidAmount),
                (number::SET_SHARE, [99, 99, u64::MAX], InvalidAmount),
                (number::SET_SHARE, [99, 99, 1000], InvalidSlot),
                (number::SET_SHARE, [50, 99, 0], EmptySlot),
                (number::SET_SHARE, [10, 99, 0], WrongKind),
                (number::SET_SHARE, [ALL, 64, 0], OutOfRange),
                (number::SET_SHARE, [ALL, u64::MAX, 0], OutOfRange),
                (number::SET_SHARE, [20, 3, 0], OutOfRange),
                (number::SET_SHARE, [20, 6, 0], OutOfRange),
                (number::TIME_USED, [99, 99, 0], InvalidSlot),
                (number::TIME_USED, [50, 99, 0], EmptySlot),
                (number::TIME_USED, [10, 99, 0], WrongKind),
                (number::TIME_USED, [20, 6, 0], OutOfRange),
                (number::USE_SHARE, [99, 98, 99], InvalidSlot),
                (number::USE_SHARE, [50, 10, 99], EmptySlot),
                (number::USE_SHARE, [20, 10, 99], WrongKind),
                (number::USE_SHARE, [10, 50, 99], EmptySlot),
                (number::USE_SHARE, [10, 10, 99], WrongKind),
                (number::USE_SHARE, [10, 20, 3], OutOfRange),
                (number::CONNECT_DEVICE + 1, [ALL, 0, 0], InvalidCall),
            ] {
                let (result, value) = make(&mut program, call, &arguments);
                assert_eq!(result, Err(error), "call {call} with {arguments:?}");
                let argument = MACHINE.registers.badge == MACHINE.registers.arguments[0];
                assert!(argument && value == arguments[0], "it has changed");
            }
            for (call, arguments) in [
                (number::SET_SHARE, [20, 4, 1000]),
                (number::USE_SHARE, [2, 20, 4]),
            ] {
                let expected = (Ok(()), arguments[0]);
                assert_eq!(make(&mut program, call, &arguments), expected);
            }
            program.core.advance(7);
            let used = make(&mut program, number::TIME_USED, &[20, 4]);
            assert_eq!(used, (Ok(()), 70_000));
        });
    }

    #[test]
    #[should_panic(expected = "there is no RAM")]
    fn without_ram_nobody_can_use_a_share() {
        with_program(|mut program| {
            // Nothing but `boot_shares` makes such a capability.
            let slot = program.slot(20);
            let shares = Cap::Shares { first: 0, count: 1 };
            store_cap(program.core.mem_mut(), slot, shares);
            program.core.use_share(program.slot(2), slot, 0).unwrap();
            program.core.yield_now();
        });
    }

    #[test]
    fn boot_gives_the_queues_their_ram_once() {
        for (slot, ram) in [
            (1, crate::testing::QUEUES),
            (ALL, crate::testing::QUEUES + 0x8000),
            (ALL, 0),
        ] {
            let result = std::panic::catch_unwind(|| {
                with_program(|mut program| {
                    let slot = program.slot(slot);
                    program.core.boot_shares(slot, PhysAddr::new(ram));
                });
            });
            assert!(result.is_err(), "{ram:#x}");
        }
    }
}
