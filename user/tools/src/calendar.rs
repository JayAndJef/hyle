//! The date for a number of seconds since 1970.

use core::fmt;

use protocol::clock::Zone;

/// How many seconds a day has.
const DAY: u64 = 86_400;

/// How many days 400 years have. After that, the calendar repeats.
const CYCLE: u64 = 146_097;

/// The names of the days. The last day of 1969 was a Wednesday.
const DAYS: [&str; 7] = ["Wed", "Thu", "Fri", "Sat", "Sun", "Mon", "Tue"];

/// The names of the months.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A date and a time of day, in the time zone of the user.
///
/// `{}` is for people who look at a clock, such as `Thu Dec 24 22:57:01 UTC 2026`, or with
/// `+01:00` in place of `UTC`. `{:#}` is for lists, such as `2026-12-24 22:57`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date {
    /// Such as 2026.
    pub year: u64,
    /// From 1 to 12.
    pub month: u64,
    /// From 1 on.
    pub day: u64,
    /// The seconds since midnight.
    second: u64,
    /// The name of the day.
    week_day: &'static str,
    /// The time zone.
    zone: Zone,
}

impl Date {
    /// Returns the date so many seconds after the start of 1970 in UTC, without leap seconds.
    pub fn new(seconds: u64, zone: Zone) -> Self {
        let ahead = u64::from(zone.minutes().unsigned_abs()) * 60;
        // One day more, so that this is no negative number west of UTC.
        let second = if zone.minutes() < 0 {
            seconds % DAY + DAY - ahead
        } else {
            seconds % DAY + DAY + ahead
        };
        // The days since the last one of 1969.
        let days = seconds / DAY + second / DAY;
        // Years that begin in March make it easy, because the day that some years lack is
        // their last one. 719,467 days lie between the first of March of year 0 and the last day
        // of 1969. None of these numbers comes near the end of 64 bits.
        let shifted = days + 719_467;
        let (cycle, day) = (shifted / CYCLE, shifted % CYCLE);
        // Without the 29th of February that comes every 4 years, but not every 100, but again
        // every 400.
        let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        // From March on, five months in a row have 153 days, again and again.
        let month = (5 * day + 2) / 153;
        let day = day - (153 * month + 2) / 5 + 1;
        let (month, next) = if month < 10 {
            (month + 3, 0)
        } else {
            (month - 9, 1)
        };
        Self {
            year: cycle * 400 + year + next,
            month,
            day,
            second: second % DAY,
            week_day: name(&DAYS, days % 7),
            zone,
        }
    }
}

/// Returns an entry of one of the lists above.
fn name(names: &[&'static str], index: u64) -> &'static str {
    let index = usize::try_from(index).ok();
    index.and_then(|index| names.get(index)).unwrap_or(&"?")
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            year, month, day, ..
        } = self;
        let (hour, minute) = (self.second / 3_600, self.second / 60 % 60);
        if f.alternate() {
            return write!(f, "{year}-{month:02}-{day:02} {hour:02}:{minute:02}");
        }
        let (week_day, month) = (self.week_day, name(&MONTHS, month.saturating_sub(1)));
        let second = self.second % 60;
        write!(
            f,
            "{week_day} {month} {day:2} {hour:02}:{minute:02}:{second:02} "
        )?;
        let ahead = self.zone.minutes();
        if ahead == 0 {
            return write!(f, "UTC {year}");
        }
        let (sign, ahead) = (if ahead < 0 { '-' } else { '+' }, ahead.unsigned_abs());
        write!(f, "{sign}{:02}:{:02} {year}", ahead / 60, ahead % 60)
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;

    /// The dates are those of `LC_ALL=C date -u -d @…`.
    #[test]
    fn known_dates_are_right() {
        for (seconds, long, short) in [
            (0, "Thu Jan  1 00:00:00 UTC 1970", "1970-01-01 00:00"),
            (
                68_169_599,
                "Mon Feb 28 23:59:59 UTC 1972",
                "1972-02-28 23:59",
            ),
            (
                68_169_600,
                "Tue Feb 29 00:00:00 UTC 1972",
                "1972-02-29 00:00",
            ),
            (
                951_825_601,
                "Tue Feb 29 12:00:01 UTC 2000",
                "2000-02-29 12:00",
            ),
            (
                1_782_604_800,
                "Sun Jun 28 00:00:00 UTC 2026",
                "2026-06-28 00:00",
            ),
            (
                1_798_156_799,
                "Thu Dec 24 23:59:59 UTC 2026",
                "2026-12-24 23:59",
            ),
            (
                4_107_542_399,
                "Sun Feb 28 23:59:59 UTC 2100",
                "2100-02-28 23:59",
            ),
            (
                4_107_542_400,
                "Mon Mar  1 00:00:00 UTC 2100",
                "2100-03-01 00:00",
            ),
            (
                13_574_563_200,
                "Tue Feb 29 00:00:00 UTC 2400",
                "2400-02-29 00:00",
            ),
        ] {
            let date = Date::new(seconds, Zone::default());
            assert_eq!(format!("{date}"), long);
            assert_eq!(format!("{date:#}"), short);
        }
    }

    /// Goes through 800 years, day by day, with the rules that everybody knows.
    #[test]
    fn every_day_follows_the_one_before() {
        let (mut year, mut month, mut day) = (1970, 1, 1);
        for days in 0..2 * CYCLE {
            let date = Date::new(days * DAY + DAY - 1, Zone::default());
            assert_eq!((date.year, date.month, date.day), (year, month, day));
            let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
            let length = match month {
                2 => 28 + u64::from(is_leap),
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            day += 1;
            if day > length {
                (month, day) = (month + 1, 1);
            }
            if month > 12 {
                (year, month) = (year + 1, 1);
            }
        }
    }

    /// The dates are those of `LC_ALL=C TZ=… date -d @…`, apart from the name of the zone.
    #[test]
    fn a_time_zone_can_change_the_day_and_the_year() {
        for (seconds, minutes, long, short) in [
            (
                1_798_156_799,
                60,
                "Fri Dec 25 00:59:59 +01:00 2026",
                "2026-12-25 00:59",
            ),
            (
                0,
                -720,
                "Wed Dec 31 12:00:00 -12:00 1969",
                "1969-12-31 12:00",
            ),
            (
                0,
                840,
                "Thu Jan  1 14:00:00 +14:00 1970",
                "1970-01-01 14:00",
            ),
            (
                4_107_542_400,
                -1,
                "Sun Feb 28 23:59:00 -00:01 2100",
                "2100-02-28 23:59",
            ),
            (
                4_107_542_399,
                330,
                "Mon Mar  1 05:29:59 +05:30 2100",
                "2100-03-01 05:29",
            ),
        ] {
            let date = Date::new(seconds, Zone::new(minutes).unwrap());
            assert_eq!(format!("{date}"), long);
            assert_eq!(format!("{date:#}"), short);
        }
        for minutes in [-720, 840] {
            // It must not stop the tool.
            let _ = format!("{}", Date::new(u64::MAX, Zone::new(minutes).unwrap()));
        }
    }

    /// The server can send any number, and the tool must not stop because of it.
    #[test]
    fn no_number_is_too_large() {
        assert_eq!(
            format!("{:#}", Date::new(u64::MAX, Zone::default())),
            "584554051223-11-09 07:00"
        );
    }
}
