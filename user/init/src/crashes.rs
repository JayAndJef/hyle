//! Counting crashes. A program that crashes again and again would otherwise keep the computer
//! busy with starting it.

/// How many crashes within [`MINUTE`] are too many.
const MOST: usize = 5;

/// A minute in thousandths of a second.
const MINUTE: u64 = 60_000;

/// When a program has crashed lately.
#[derive(Clone, Copy, Debug, Default)]
pub struct Crashes {
    /// The times of the last crashes, the latest one first.
    times: [Option<u64>; MOST],
}

impl Crashes {
    /// Notes a crash. Returns whether there were too many within a minute.
    pub fn add(&mut self, now: u64) -> bool {
        self.times.rotate_right(1);
        if let Some(first) = self.times.first_mut() {
            *first = Some(now);
        }
        let first = self.times.last().copied().flatten();
        first.is_some_and(|time| now.saturating_sub(time) < MINUTE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_crashes_within_a_minute_are_too_many() {
        let mut crashes = Crashes::default();
        for time in [0, 10_000, 20_000, 30_000] {
            assert!(!crashes.add(time));
        }
        // The first one was exactly a minute ago.
        assert!(!crashes.add(60_000));
        assert!(crashes.add(69_999));
    }

    #[test]
    fn slow_crashes_are_never_too_many() {
        let mut crashes = Crashes::default();
        assert!((0..100).all(|count| !crashes.add(count * 15_000)));
    }
}
