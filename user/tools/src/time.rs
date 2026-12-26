//! `date` and `sleep`.

use alloc::format;

use protocol::Failure;
use protocol::clock::{Answer, Moment, Request, SERVICE, Zone};
use runtime::command::Command;
use runtime::root::RootCalls;

use crate::calendar::Date;
use crate::tool::Tool;

/// Returns the time zone of the user.
///
/// # Errors
/// If the clock does not tell it.
pub fn zone<C: RootCalls>(tool: &Tool<'_, C>) -> Result<Zone, Failure> {
    match tool.link(SERVICE)?.ask(&Request::Zone)? {
        Answer::Zone(zone) => Ok(zone),
        _ => Err(Failure::Malformed),
    }
}

/// Prints date and time in the time zone of the user.
pub fn date<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("date", command);
    if !tool.is_alone(words) {
        return tool.result(false);
    }
    match now(&tool) {
        Ok(now) => tool.result(tool.print(&format!("{now}\n"))),
        Err(failure) => {
            tool.report("the clock", failure);
            tool.result(false)
        }
    }
}

/// Returns the date of this moment.
fn now<C: RootCalls>(tool: &Tool<'_, C>) -> Result<Date, Failure> {
    let zone = zone(tool)?;
    Ok(Date::new(moment(tool)?.seconds(), zone))
}

/// Returns this moment.
///
/// # Errors
/// If the clock does not tell it.
pub fn moment<C: RootCalls>(tool: &Tool<'_, C>) -> Result<Moment, Failure> {
    match tool.link(SERVICE)?.ask(&Request::Now)? {
        Answer::Now(moment) => Ok(moment),
        _ => Err(Failure::Malformed),
    }
}

/// Waits for so many thousandths of a second.
///
/// # Errors
/// If the clock cannot do that.
pub fn pause<C: RootCalls>(tool: &Tool<'_, C>, milliseconds: u64) -> Result<(), Failure> {
    let mut rest = milliseconds;
    // One request can wait for 49 days at most.
    while rest > 0 {
        let milliseconds = u32::try_from(rest).unwrap_or(u32::MAX);
        tool.link(SERVICE)?.ask(&Request::Sleep { milliseconds })?;
        rest = rest.saturating_sub(milliseconds.into());
    }
    Ok(())
}

/// Waits. As on Linux, several numbers count together.
pub fn sleep<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("sleep", command);
    let Some(arguments) = tool.read(words, "") else {
        return tool.result(false);
    };
    if arguments.values.is_empty() {
        tool.complain("it needs a number of seconds");
        return tool.result(false);
    }
    let mut rest = 0_u64;
    for value in arguments.values {
        let Some(pause) = milliseconds(value) else {
            tool.say(value, "no number of seconds");
            return tool.result(false);
        };
        rest = rest.saturating_add(pause);
    }
    let is_done = pause(&tool, rest)
        .inspect_err(|failure| tool.report("the clock", *failure))
        .is_ok();
    tool.result(is_done)
}

/// Reads a number of seconds, such as `0.5`, and returns thousandths. It rounds up, so that
/// nobody wakes too early. A number that is too large becomes the largest one.
fn milliseconds(text: &str) -> Option<u64> {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let mut digits = whole.bytes().chain(part.bytes());
    if (whole.is_empty() && part.is_empty()) || !digits.all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let add = |sum: u64, digit: u8| {
        let digit = u64::from(digit.saturating_sub(b'0'));
        sum.saturating_mul(10).saturating_add(digit)
    };
    let first = part.bytes().chain(*b"000").take(3);
    let sum = whole.bytes().chain(first).fold(0, add);
    let has_more = part.bytes().skip(3).any(|digit| digit != b'0');
    Some(sum.saturating_add(has_more.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_a_second_are_read_and_rounded_up() {
        for (text, expected) in [
            ("0", 0),
            ("1", 1_000),
            ("0.5", 500),
            (".5", 500),
            ("2.", 2_000),
            ("007.25", 7_250),
            ("0.001", 1),
            ("0.0010", 1),
            ("0.0001", 1),
            ("1.9999", 2_000),
            ("99999999999999999999", u64::MAX),
            ("18446744073709551.615", u64::MAX),
        ] {
            assert_eq!(milliseconds(text), Some(expected), "{text}");
        }
        for text in [
            "", ".", "x", "1x", "1s", "+1", "1.2.3", " 1", "1 ", "1e3", "٣", "0,5",
        ] {
            assert_eq!(milliseconds(text), None, "{text}");
        }
    }
}
