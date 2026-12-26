//! Finding a clock again after the old one has ended.

use stick_common::Time;

/// How long the server searches, in thousandths of a second. `init` starts another clock at once.
const SEARCH_LIMIT: u64 = 2_000;

/// How often it searches at most, also if the counter of the processor stands still.
const MOST_SEARCHES: u32 = 20_000;

/// A [`Time`] that searches for a clock again and again before it says that there is none.
///
/// Without an alarm, nobody would wake the server if a driver hangs. While it searches, it takes
/// no messages, because there is no way to look for one without waiting. So the search ends soon,
/// and begins again only after there was a clock.
#[derive(Debug)]
pub struct Patient<T, R> {
    /// Knows the clock.
    time: T,
    /// Lets others go on.
    rest: R,
    /// Whether the last search was in vain.
    has_given_up: bool,
}

impl<T: Time, R: FnMut()> Patient<T, R> {
    /// Uses `time`, and calls `rest` between two searches. The program lets other Threads run then.
    pub const fn new(time: T, rest: R) -> Self {
        Self {
            time,
            rest,
            has_given_up: false,
        }
    }
}

impl<T: Time, R: FnMut()> Time for Patient<T, R> {
    fn now(&mut self) -> u64 {
        self.time.now()
    }

    fn wake_in(&mut self, milliseconds: u32) -> bool {
        // The limit stays where it was, however long the search takes.
        let due = self.now().saturating_add(milliseconds.into());
        let end = self.now().saturating_add(SEARCH_LIMIT).min(due);
        for _ in 0..MOST_SEARCHES {
            let left = due.saturating_sub(self.now());
            if self
                .time
                .wake_in(u32::try_from(left).unwrap_or(milliseconds))
            {
                self.has_given_up = false;
                return true;
            }
            if self.has_given_up || self.now() >= end {
                break;
            }
            (self.rest)();
        }
        self.has_given_up = true;
        false
    }

    fn hear(&mut self, bits: u64) {
        self.time.hear(bits);
    }

    fn date(&mut self) -> (Option<u64>, i16) {
        self.time.date()
    }
}
