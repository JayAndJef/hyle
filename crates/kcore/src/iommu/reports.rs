//! What the kernel writes to the serial port about blocked accesses, and how often.
//!
//! A hostile device can cause thousands of reports in a second, and a line takes about 3.5
//! ms at the usual speed of a serial port. So there is a limit, which depends only on the
//! time and on the reports:
//!
//! - There are at most 10 lines in any second, for all devices together.
//! - The kernel writes at most one of them each time it looks.
//! - Reports that would exceed this are only counted. As soon as another line is allowed,
//!   it says how many there were.

use core::fmt;

/// The most lines in a second.
const MOST: usize = 10;

/// What a report says about a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    /// A device wanted something that it may not do.
    Blocked {
        /// The place that it has given.
        place: u16,
        /// What it wanted.
        what: Request,
    },
    /// The entry for this place is wrong. That is a mistake of the kernel. The device is
    /// blocked.
    WrongEntry {
        /// The place of the device.
        place: u16,
    },
    /// The IOMMU could not read one of its tables for this place. The device is blocked.
    UnreadableTable {
        /// The place of the device.
        place: u16,
    },
    /// The IOMMU could not carry out a command, and has stopped reading commands.
    WrongCommand,
    /// A report of a kind that the kernel does not expect.
    Unknown {
        /// The number of this kind.
        code: u8,
    },
}

/// What a device wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// To read from this address.
    Read(u64),
    /// To write to this address.
    Write(u64),
    /// One of the two. The hardware does not say which.
    Access(u64),
    /// To send an interrupt.
    Interrupt,
}

/// A place in the way people write it: bus, device and function.
pub(super) struct Place(pub(super) u16);

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [rest, bus] = self.0.to_le_bytes();
        write!(f, "{bus:02x}:{:02x}.{}", rest >> 3, rest & 7)
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Blocked { place, what } => {
                write!(f, "blocked: device {} ", Place(place))?;
                match what {
                    Request::Read(address) => write!(f, "read {address:#x}"),
                    Request::Write(address) => write!(f, "write {address:#x}"),
                    Request::Access(address) => write!(f, "access {address:#x}"),
                    Request::Interrupt => f.write_str("interrupt"),
                }
            }
            Self::WrongEntry { place } => {
                write!(f, "ERROR IOMMU: entry of device {} is wrong", Place(place))
            }
            Self::UnreadableTable { place } => {
                let place = Place(place);
                write!(f, "ERROR IOMMU: cannot read a table for device {place}")
            }
            Self::WrongCommand => f.write_str("ERROR IOMMU: a command failed"),
            Self::Unknown { code } => write!(f, "ERROR IOMMU: unknown report {code:#x}"),
        }
    }
}

/// A line for the serial port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// About one report.
    Report(Report),
    /// So many reports were left out, or more. The hardware can lose some too.
    LeftOut(u64),
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Report(report) => write!(f, "{report}"),
            Self::LeftOut(count) => write!(f, "blocked: at least {count} more"),
        }
    }
}

/// Decides which reports become lines, and when.
///
/// The time is that of the kernel's clock, in any unit, and never goes back.
///
/// # Examples
/// ```
/// use kcore::iommu::reports::{Line, Report, Reports, Request};
///
/// // A clock with 1,000 ticks in a second.
/// let mut reports = Reports::new(1000);
/// let what = Request::Access(0x1f3_7000);
/// let report = Report::Blocked { place: 24, what };
/// for _ in 0..129 {
///     reports.add(5000, report);
/// }
/// // The first 10 looks give a line each.
/// for now in 5000..5010 {
///     let line = reports.next_line(now).unwrap();
///     assert_eq!(line.to_string(), "blocked: device 00:03.0 access 0x1f37000");
/// }
/// assert_eq!(reports.next_line(5999), None);
/// assert_eq!(reports.next_line(6000), Some(Line::LeftOut(119)));
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Reports {
    /// How many ticks a second has.
    second: u64,
    /// When the last lines were written, the oldest first.
    written: [Option<u64>; MOST],
    /// The reports that will become lines, followed by empty places. One joins them only if
    /// they and the lines of the last second are less than [`MOST`].
    waiting: [Option<Report>; MOST],
    /// How many reports were left out since the last line about that.
    left_out: u64,
    /// When the first of them was left out.
    since: u64,
}

impl Reports {
    /// Starts without any report. The kernel's clock ticks this often in a second.
    #[must_use]
    pub const fn new(ticks_per_second: u64) -> Self {
        Self {
            second: ticks_per_second,
            written: [None; MOST],
            waiting: [None; MOST],
            left_out: 0,
            since: 0,
        }
    }

    /// Takes a report from the hardware. The kernel first gives all reports of a look, and
    /// then calls [`Reports::next_line`] once.
    pub fn add(&mut self, now: u64, report: Report) {
        let mut used: usize = 0;
        for time in &self.written {
            let is_recent = time.is_some_and(|time| now < time.saturating_add(self.second));
            used = used.saturating_add(usize::from(is_recent));
        }
        for place in &mut self.waiting {
            if used >= MOST {
                break;
            }
            if place.is_none() {
                *place = Some(report);
                return;
            }
            used = used.saturating_add(1);
        }
        if self.left_out == 0 {
            self.since = now;
        }
        self.left_out = self.left_out.saturating_add(1);
    }

    /// Returns when the next line can be written, if there is one. That can be a time that
    /// is over already. The kernel should not sleep for longer than that.
    #[must_use]
    pub fn next_line_at(&self) -> Option<u64> {
        if self.waiting.first().copied().flatten().is_none() && self.left_out == 0 {
            return None;
        }
        // The new line is allowed when the one 10 lines before it is a second old.
        let oldest = self.written.first().copied().flatten();
        Some(oldest.map_or(0, |time| time.saturating_add(self.second)))
    }

    /// Returns the line to write now, if any. It counts as written.
    pub fn next_line(&mut self, now: u64) -> Option<Line> {
        if self.next_line_at()? > now {
            return None;
        }
        self.written.rotate_left(1);
        if let Some(last) = self.written.last_mut() {
            *last = Some(now);
        }
        // Reports that wait usually came before those that were left out. But if new ones
        // come all the time, the count must not wait for ever.
        let is_due = now >= self.since.saturating_add(self.second);
        let has_reports = self.waiting.first().copied().flatten().is_some();
        if self.left_out > 0 && (is_due || !has_reports) {
            let count = self.left_out;
            self.left_out = 0;
            return Some(Line::LeftOut(count));
        }
        let first = self.waiting.first_mut()?.take();
        self.waiting.rotate_left(1);
        first.map(Line::Report)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::string::ToString;
    use std::vec::Vec;

    use super::*;
    use crate::testing::Numbers;

    fn report(address: u64) -> Report {
        Report::Blocked {
            place: 0x1fd,
            what: Request::Access(address),
        }
    }

    #[test]
    fn lines_look_as_in_the_specification() {
        let blocked = |what| Line::Report(Report::Blocked { place: 24, what });
        for (line, expected) in [
            (
                blocked(Request::Access(0x1f3_7000)),
                "blocked: device 00:03.0 access 0x1f37000",
            ),
            (
                blocked(Request::Interrupt),
                "blocked: device 00:03.0 interrupt",
            ),
            (
                blocked(Request::Read(0)),
                "blocked: device 00:03.0 read 0x0",
            ),
            (
                blocked(Request::Write(u64::MAX)),
                "blocked: device 00:03.0 write 0xffffffffffffffff",
            ),
            (Line::LeftOut(119), "blocked: at least 119 more"),
            (
                Line::Report(report(1)),
                "blocked: device 01:1f.5 access 0x1",
            ),
            (
                Line::Report(Report::WrongEntry { place: 0xffff }),
                "ERROR IOMMU: entry of device ff:1f.7 is wrong",
            ),
            (
                Line::Report(Report::UnreadableTable { place: 0 }),
                "ERROR IOMMU: cannot read a table for device 00:00.0",
            ),
            (
                Line::Report(Report::WrongCommand),
                "ERROR IOMMU: a command failed",
            ),
            (
                Line::Report(Report::Unknown { code: 13 }),
                "ERROR IOMMU: unknown report 0xd",
            ),
        ] {
            assert_eq!(line.to_string(), expected);
        }
    }

    #[test]
    fn few_reports_all_become_lines_in_their_order() {
        let mut reports = Reports::new(100);
        assert_eq!((reports.next_line(0), reports.next_line_at()), (None, None));
        for address in 0..10 {
            reports.add(7, report(address));
        }
        assert_eq!(reports.next_line_at(), Some(0));
        for address in 0..10 {
            let expected = Some(Line::Report(report(address)));
            assert_eq!(reports.next_line(7), expected);
        }
        assert_eq!(
            (reports.next_line(500), reports.next_line_at()),
            (None, None)
        );
    }

    #[test]
    fn the_rest_is_counted_and_told_when_the_second_is_over() {
        let mut reports = Reports::new(100);
        for address in 0..3 {
            reports.add(50, report(address));
            assert!(reports.next_line(50).is_some());
        }
        // Three lines are used up, so seven more reports fit.
        for address in 3..15 {
            reports.add(60, report(address));
        }
        for address in 3..10 {
            assert_eq!(reports.next_line(61), Some(Line::Report(report(address))));
        }
        assert_eq!(reports.next_line_at(), Some(150));
        assert_eq!(reports.next_line(149), None);
        assert_eq!(reports.next_line(150), Some(Line::LeftOut(5)));
        // The count begins again.
        assert_eq!(reports.next_line(1000), None);
        reports.add(1000, report(1));
        assert_eq!(reports.next_line(1000), Some(Line::Report(report(1))));
    }

    #[test]
    fn a_flood_does_not_hide_the_count() {
        let mut reports = Reports::new(1000);
        let mut counts = Vec::new();
        for now in (0..5000).step_by(10) {
            for _ in 0..5 {
                reports.add(now, report(now));
            }
            if let Some(Line::LeftOut(count)) = reports.next_line(now) {
                counts.push((now, count));
            }
        }
        assert_eq!(counts.len(), 4, "{counts:?}");
        assert!(counts.iter().all(|(_, count)| *count > 400));
    }

    #[test]
    fn no_second_ever_has_more_than_ten_lines() {
        for seed in 1..if cfg!(miri) { 3 } else { 60 } {
            let mut numbers = Numbers(seed * 0x9e37_79b9);
            let mut reports = Reports::new(1000);
            let mut lines: Vec<u64> = Vec::new();
            let (mut now, mut added, mut told) = (0, 0, 0);
            let mut last = None;
            for _ in 0..if cfg!(miri) { 60 } else { 1000 } {
                now += numbers.one_of(&[0, 1, 10, 300, 2000]);
                let count = numbers.one_of(&[0, 0, 1, 3, 40]);
                for _ in 0..count {
                    reports.add(now, report(added));
                    added += 1;
                }
                let allowed = reports.next_line_at().is_some_and(|time| time <= now);
                let line = reports.next_line(now);
                assert_eq!(line.is_some(), allowed);
                match line {
                    None => continue,
                    Some(Line::LeftOut(count)) => {
                        assert!(count > 0);
                        told += count;
                    }
                    Some(Line::Report(Report::Blocked {
                        what: Request::Access(address),
                        ..
                    })) => {
                        assert!(last < Some(address), "the order is wrong");
                        last = Some(address);
                        told += 1;
                    }
                    Some(line) => panic!("nobody reported {line}"),
                }
                lines.push(now);
                let recent = lines.iter().filter(|time| now - **time < 1000);
                assert!(recent.count() <= 10);
            }
            // Later, everything is told that has not been told yet.
            for _ in 0..20 {
                now += 1000;
                match reports.next_line(now) {
                    Some(Line::LeftOut(count)) => told += count,
                    Some(Line::Report(_)) => told += 1,
                    None => {}
                }
            }
            assert_eq!(told, added);
        }
    }
}
