//! Dates, as the chip shows them.

/// A date and a time of day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date {
    /// Such as 2026.
    pub year: u64,
    /// From 1 to 12.
    pub month: u64,
    /// From 1 on.
    pub day: u64,
    /// From 0 to 23.
    pub hour: u64,
    /// From 0 to 59.
    pub minute: u64,
    /// From 0 to 59.
    pub second: u64,
}

impl Date {
    /// Returns how many seconds have passed since the start of 1970, without leap seconds.
    /// `None` if there is no such date, or if it is before 1970 or after 2999.
    pub fn seconds(self) -> Option<u64> {
        let is_leap = |year: u64| {
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
        };
        let february = if is_leap(self.year) { 29 } else { 28 };
        let months = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let before = usize::try_from(self.month.checked_sub(1)?).ok()?;
        let length = *months.get(before)?;
        let is_right = (1970..3000).contains(&self.year)
            && (1..=length).contains(&self.day)
            && self.hour < 24
            && self.minute < 60
            && self.second < 60;
        if !is_right {
            return None;
        }
        // At most 1,030 years. None of these numbers comes near the end of 64 bits.
        let years: u64 = (1970..self.year)
            .map(|year| 365 + u64::from(is_leap(year)))
            .sum();
        let days = years + months.iter().take(before).sum::<u64>() + self.day - 1;
        Some(((days * 24 + self.hour) * 60 + self.minute) * 60 + self.second)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(
        year: u64,
        month: u64,
        day: u64,
        hour: u64,
        minute: u64,
        second: u64,
    ) -> Option<u64> {
        Date {
            year,
            month,
            day,
            hour,
            minute,
            second,
        }
        .seconds()
    }

    /// The numbers are those of `date -u -d … +%s`.
    #[test]
    fn known_dates_are_right() {
        assert_eq!(seconds(1970, 1, 1, 0, 0, 0), Some(0));
        assert_eq!(seconds(2000, 2, 29, 12, 0, 1), Some(951_825_601));
        assert_eq!(seconds(2026, 6, 28, 0, 0, 0), Some(1_782_604_800));
        assert_eq!(seconds(2026, 12, 24, 23, 59, 59), Some(1_798_156_799));
        assert_eq!(seconds(2100, 3, 1, 0, 0, 0), Some(4_107_542_400));
    }

    #[test]
    fn a_date_that_does_not_exist_is_none() {
        for (year, month, day, hour, minute, second) in [
            (1969, 12, 31, 0, 0, 0),
            (3000, 1, 1, 0, 0, 0),
            (2026, 0, 1, 0, 0, 0),
            (2026, 13, 1, 0, 0, 0),
            (2026, 1, 0, 0, 0, 0),
            (2026, 2, 29, 0, 0, 0),
            (2100, 2, 29, 0, 0, 0),
            (2026, 4, 31, 0, 0, 0),
            (2026, 1, 1, 24, 0, 0),
            (2026, 1, 1, 0, 60, 0),
            (2026, 1, 1, 0, 0, 60),
        ] {
            assert_eq!(seconds(year, month, day, hour, minute, second), None);
        }
    }

    #[test]
    fn every_day_has_as_many_seconds() {
        let mut last = None;
        for year in 1970..2430 {
            for month in 1..=12 {
                for day in 1..=31 {
                    let Some(now) = seconds(year, month, day, 0, 0, 0) else {
                        continue;
                    };
                    assert_eq!(now, last.map_or(0, |last: u64| last + 86_400));
                    last = Some(now);
                }
            }
        }
    }
}
