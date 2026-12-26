//! The disk and its state: working, resetting, or lost.

use runtime::calls::SystemCalls;
use runtime::root::RootCalls;

use crate::driver::{Driver, Ended, Facts, NotReady, Order, TAGS, Tag, Trouble, Until, Wait};
use crate::patience::{LONGEST_RESET, LONGEST_START, Patience, READY, TIME_LIMIT};
use crate::signals::Signals;

/// How far the device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Nobody knows what it does. It needs a reset.
    Unknown,
    /// The reset has begun.
    Resetting,
    /// The reset has ended. The device uses no RAM, and must get ready.
    Empty,
    /// It works.
    Working(Facts),
    /// It is given up: it has not finished a reset, so its RAM can never be used again, or it is
    /// not the same disk any more.
    Lost(Loss),
}

/// Why a disk is given up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loss {
    /// It has not finished a reset.
    NoReset,
    /// It has become ready, but must not be used.
    Changed,
}

/// A disk with its driver, and the times that it may take.
///
/// **After every doubt, there is a reset.** If the disk does not answer in time, stops, or answers
/// nonsense, it can still write into the RAM of the commands that were in progress. So the reset
/// begins at once, and nobody touches this RAM before the device has said that the reset is done.
#[derive(Debug)]
pub struct Disk<D: Driver, S, C = SystemCalls> {
    /// What knows this kind of disk.
    driver: D,
    /// How the server waits for it.
    pub(crate) patience: Patience<S, C>,
    /// How far the device is.
    state: State,
    /// What the log has got last, unless a request has succeeded since then.
    reported: Option<D::Trouble>,
    /// How many blocks it had when it was ready for the first time.
    size: Option<u64>,
}

impl<D: Driver, S: Signals, C: RootCalls> Disk<D, S, C> {
    /// Does nothing with the device yet.
    pub const fn new(driver: D, patience: Patience<S, C>) -> Self {
        Self {
            driver,
            patience,
            state: State::Unknown,
            reported: None,
            size: None,
        }
    }

    /// Resets the device, so that it writes to no RAM any more, and does nothing else. No command
    /// is in progress. It waits for the end of the reset, and the log gets the reason of a
    /// failure.
    ///
    /// # Errors
    /// Whatever keeps the driver from it. After [`Trouble::NoReset`], the device can still write.
    pub fn reset(&mut self) -> Result<(), D::Trouble> {
        let before = self.state;
        let result = self.finish_reset(LONGEST_RESET);
        if before == State::Lost(Loss::Changed) && self.state == State::Empty {
            // It stays given up.
            self.state = before;
        }
        self.end_start();
        self.note(result)
    }

    /// Gets the disk ready if it is not, and returns what it is like. It waits for that, and the
    /// log gets the reason of a failure.
    ///
    /// # Errors
    /// Whatever keeps the driver from it.
    pub fn ready(&mut self) -> Result<Facts, D::Trouble> {
        let result = match self.state {
            State::Working(facts) => return Ok(facts),
            // The log has the real reason already.
            State::Lost(Loss::Changed) => return Err(Trouble::OtherSize.into()),
            _ => self.get_ready(),
        };
        self.end_start();
        self.note(result)
    }

    /// Ends the time for getting ready, and its alarm.
    fn end_start(&mut self) {
        self.patience.end(READY);
        self.patience.prepare(Until::Interrupt);
    }

    /// Does the same as [`ready`](Self::ready) for a disk that does not work yet.
    fn get_ready(&mut self) -> Result<Facts, D::Trouble> {
        self.finish_reset(LONGEST_START)?;
        // Whatever happens now, the device needs a reset before the next attempt.
        self.state = State::Unknown;
        let result = self.driver.get_ready(&mut self.patience);
        let result = result.and_then(|facts| {
            let has_changed = *self.size.get_or_insert(facts.blocks) != facts.blocks;
            let changed = NotReady::Forever(Trouble::OtherSize.into());
            if has_changed { Err(changed) } else { Ok(facts) }
        });
        match result {
            Ok(facts) => {
                self.state = State::Working(facts);
                Ok(facts)
            }
            Err(NotReady::ThisTime(trouble)) => Err(trouble),
            Err(NotReady::Forever(trouble)) => {
                self.state = State::Lost(Loss::Changed);
                Err(trouble)
            }
        }
    }

    /// Begins a reset unless one is in progress or over, and waits until it is done, for `longest`
    /// at most.
    fn finish_reset(&mut self, longest: u32) -> Result<(), D::Trouble> {
        match self.state {
            State::Lost(Loss::NoReset) => return Err(Trouble::NoReset.into()),
            State::Resetting | State::Empty => {}
            State::Unknown | State::Working(_) | State::Lost(Loss::Changed) => {
                self.driver.begin_reset()?;
                self.state = State::Resetting;
            }
        }
        self.begin_start(longest);
        let mut has_time = true;
        while self.state == State::Resetting {
            if self.driver.is_reset() {
                self.state = State::Empty;
            } else if has_time {
                has_time = self.patience.wait(Until::Change);
            } else {
                self.state = State::Lost(Loss::NoReset);
                return Err(Trouble::NoReset.into());
            }
        }
        Ok(())
    }

    /// Lets the time for getting ready begin, which is never longer than `longest`.
    fn begin_start(&mut self, longest: u32) {
        let limit = self.driver.time_to_get_ready();
        self.patience.begin(READY, limit.clamp(TIME_LIMIT, longest));
    }

    /// Looks whether the reset is done that is in progress, without waiting. Returns `false` if
    /// somebody must look again. After too long, the disk is lost.
    pub(crate) fn has_ended_reset(&mut self) -> bool {
        if self.state != State::Resetting {
            return true;
        }
        if !self.patience.runs(READY) {
            self.begin_start(LONGEST_START);
        }
        // The time comes first, so that the driver looks once more after its end.
        let [.., is_over] = self.patience.over();
        if self.driver.is_reset() {
            self.state = State::Empty;
        } else if is_over {
            self.state = State::Lost(Loss::NoReset);
            let _ = self.note::<()>(Err(Trouble::NoReset.into()));
        } else {
            return false;
        }
        self.patience.end(READY);
        true
    }

    /// Stops the time of a reset for whose end nobody waits any more. The device goes on with it.
    pub(crate) fn stop_waiting(&mut self) {
        self.patience.end(READY);
    }

    /// Returns what the disk is like, if it works now.
    pub(crate) const fn facts(&self) -> Option<Facts> {
        match self.state {
            State::Working(facts) => Some(facts),
            _ => None,
        }
    }

    /// Begins a command, and its time.
    ///
    /// # Errors
    /// As for [`Driver::begin`].
    pub(crate) fn begin(&mut self, tag: Tag, order: Order) -> Result<(), D::Trouble> {
        self.patience.begin(tag, TIME_LIMIT);
        self.driver.begin(tag, order)
    }

    /// Returns a command that has ended.
    ///
    /// # Errors
    /// As for [`Driver::next_ended`].
    pub(crate) fn next_ended(&mut self) -> Result<Option<Ended<D::Trouble>>, D::Trouble> {
        let ended = self.driver.next_ended()?;
        if let Some((tag, result)) = &ended {
            self.patience.end(*tag);
            let _ = self.note(*result);
            if result.is_ok() {
                self.reported = None;
            }
        }
        Ok(ended)
    }

    /// Looks whether the device can go on.
    ///
    /// # Errors
    /// As for [`Driver::check`].
    pub(crate) fn check(&mut self) -> Result<(), D::Trouble> {
        self.driver.check()
    }

    /// Gives up all commands because of this trouble, and begins a reset.
    pub(crate) fn give_up(&mut self, trouble: D::Trouble) {
        for tag in 0..TAGS {
            self.patience.end(tag);
        }
        let _ = self.note::<()>(Err(trouble));
        self.state = match self.driver.begin_reset() {
            Ok(()) => State::Resetting,
            Err(_) => State::Unknown,
        };
    }

    /// Passes a new trouble on to the log.
    pub(crate) fn note<T>(&mut self, result: Result<T, D::Trouble>) -> Result<T, D::Trouble> {
        if let Err(trouble) = &result
            && self.reported != Some(*trouble)
        {
            self.driver.report(*trouble);
            self.reported = Some(*trouble);
        }
        result
    }
}
