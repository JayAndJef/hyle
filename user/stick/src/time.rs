//! Dates of FAT, which are in local time, begin in 1980 and end in 2107.

use lamfat::{Date, DateTime, Time};

/// How many seconds a day has.
const DAY: u64 = 86_400;

/// The first and the last year that FAT can store.
const YEARS: (u16, u16) = (1_980, 2_107);

/// The start of 1980.
fn first() -> DateTime {
    DateTime::new(Date::new(YEARS.0, 1, 1), Time::new(0, 0, 0, 0))
}

/// Returns whether a year has a 29 February.
const fn is_leap(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

/// Returns how many days a month has. `None` if there is no such month.
const fn days_of(year: u16, month: u16) -> Option<u16> {
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => return None,
    })
}

/// Returns how many days a year has.
const fn days_of_year(year: u16) -> u64 {
    if is_leap(year) { 366 } else { 365 }
}

/// Converts seconds since 1970 to a date in the time zone, which is `minutes` ahead. Without a
/// time, or before 1980, it is the start of 1980. Behind 2107 it is the end of that year.
pub(crate) fn to_date(seconds: Option<u64>, minutes: i16) -> DateTime {
    let ahead = i64::from(minutes).saturating_mul(60);
    let Some(local) = seconds.and_then(|seconds| seconds.checked_add_signed(ahead)) else {
        return first();
    };
    let days = local.checked_div(DAY).unwrap_or(0);
    let second = local.checked_rem(DAY).unwrap_or(0);

    let mut left = days;
    let mut year = 1_970;
    while let Some(rest) = left.checked_sub(days_of_year(year)) {
        if year >= YEARS.1 {
            return DateTime::new(Date::new(YEARS.1, 12, 31), Time::new(23, 59, 59, 0));
        }
        left = rest;
        year = year.saturating_add(1);
    }
    if year < YEARS.0 {
        return first();
    }
    let mut month = 1;
    while let Some(days) = days_of(year, month)
        && let Some(rest) = left.checked_sub(days.into())
    {
        left = rest;
        month = month.saturating_add(1);
    }
    let small = |number: Option<u64>| number.and_then(|number| u16::try_from(number).ok());
    let part = |unit, most| {
        let number = second.checked_div(unit).and_then(|n| n.checked_rem(most));
        small(number).unwrap_or(0)
    };
    // The loops leave a month and a day that exist, so nothing here panics.
    let day = small(left.checked_add(1)).unwrap_or(1).clamp(1, 31);
    let date = Date::new(year, month.clamp(1, 12), day);
    DateTime::new(
        date,
        Time::new(part(3_600, 24), part(60, 60), part(1, 60), 0),
    )
}

/// Converts a date of FAT to seconds since 1970. One that does not exist counts as 0, because
/// anything can be on a stick.
pub(crate) fn from_date(moment: DateTime, minutes: i16) -> u64 {
    let DateTime { date, time, .. } = moment;
    let is_day = days_of(date.year, date.month).is_some_and(|days| (1..=days).contains(&date.day));
    if !is_day || time.hour > 23 || time.min > 59 || time.sec > 59 {
        return 0;
    }
    let years = (1_970..date.year).map(days_of_year);
    let months = (1..date.month).filter_map(|month| days_of(date.year, month));
    let days = years.chain(months.map(u64::from)).sum::<u64>();
    let days = days.saturating_add(date.day.saturating_sub(1).into());
    let seconds = [
        (days, DAY),
        (time.hour.into(), 3_600),
        (time.min.into(), 60),
    ]
    .into_iter()
    .map(|(count, unit): (u64, u64)| count.saturating_mul(unit))
    .sum::<u64>()
    .saturating_add(time.sec.into());
    let ahead = i64::from(minutes).saturating_mul(60);
    seconds.checked_sub_signed(ahead).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A moment as numbers.
    fn numbers(moment: DateTime) -> [u16; 6] {
        let DateTime { date, time, .. } = moment;
        [
            date.year, date.month, date.day, time.hour, time.min, time.sec,
        ]
    }

    #[test]
    fn known_dates_are_right() {
        // From `date -u -d @1798288496`.
        for (seconds, minutes, expected) in [
            (1_798_288_496, 0, [2026, 12, 26, 12, 34, 56]),
            (1_798_288_496, 840, [2026, 12, 27, 2, 34, 56]),
            (1_798_288_496, -720, [2026, 12, 26, 0, 34, 56]),
            (951_782_399, 0, [2000, 2, 28, 23, 59, 59]),
            (951_782_400, 0, [2000, 2, 29, 0, 0, 0]),
            (951_868_800, 0, [2000, 3, 1, 0, 0, 0]),
            (4_107_542_400, 0, [2100, 3, 1, 0, 0, 0]),
            (4_354_819_199, 0, [2107, 12, 31, 23, 59, 59]),
            (315_532_800, 0, [1980, 1, 1, 0, 0, 0]),
        ] {
            let date = to_date(Some(seconds), minutes);
            assert_eq!(numbers(date), expected);
            assert_eq!(from_date(date, minutes), seconds);
        }
    }

    #[test]
    fn dates_outside_become_the_nearest_one() {
        let first = [1980, 1, 1, 0, 0, 0];
        for seconds in [None, Some(0), Some(315_532_799)] {
            assert_eq!(numbers(to_date(seconds, 0)), first);
        }
        assert_eq!(numbers(to_date(Some(5), -720)), first);
        for seconds in [4_354_819_200, u64::MAX] {
            let last = [2107, 12, 31, 23, 59, 59];
            assert_eq!(numbers(to_date(Some(seconds), 0)), last);
        }
    }

    #[test]
    fn every_day_goes_there_and_back() {
        for day in 3_652..50_403 {
            let seconds = day * DAY + 43_210;
            assert_eq!(from_date(to_date(Some(seconds), 90), 90), seconds);
        }
    }

    #[test]
    fn dates_that_do_not_exist_count_as_none() {
        let mut date = to_date(Some(1_798_288_496), 0);
        for (month, day) in [(0, 1), (13, 1), (1, 0), (2, 29), (4, 31), (15, 31)] {
            date.date.month = month;
            date.date.day = day;
            assert_eq!(from_date(date, 0), 0);
        }
        let mut date = to_date(Some(1_798_288_496), 0);
        date.time.hour = 31;
        assert_eq!(from_date(date, 0), 0);
    }
}
