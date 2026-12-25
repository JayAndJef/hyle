//! `date` and `sleep`.

use alloc::format;

use protocol::Failure;
use protocol::clock::{Answer, Request, SERVICE};
use runtime::command::Command;
use runtime::root::RootCalls;

use crate::calendar::Date;
use crate::tool::{FAILURE, SUCCESS, Tool};

/// Prints date and time in UTC.
pub fn date<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("date", command);
    if !tool.is_alone(words) {
        return FAILURE;
    }
    let now = match tool
        .link(SERVICE)
        .and_then(|clock| clock.ask(&Request::Now))
    {
        Ok(Answer::Now(moment)) => Date::new(moment.seconds()),
        Ok(_) => {
            tool.report("the clock", Failure::Malformed);
            return FAILURE;
        }
        Err(failure) => {
            tool.report("the clock", failure);
            return FAILURE;
        }
    };
    tool.print(&format!("{now}\n"))
}

/// Waits. As on Linux, several numbers count together.
pub fn sleep<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("sleep", command);
    let Some(arguments) = tool.read(words, "") else {
        return FAILURE;
    };
    if arguments.values.is_empty() {
        tool.complain("it needs a number of seconds");
        return FAILURE;
    }
    let mut rest = 0_u64;
    for value in arguments.values {
        let Some(pause) = milliseconds(value) else {
            tool.say(value, "no number of seconds");
            return FAILURE;
        };
        rest = rest.saturating_add(pause);
    }
    // One request can wait for 49 days at most.
    while rest > 0 {
        let milliseconds = u32::try_from(rest).unwrap_or(u32::MAX);
        let clock = tool.link(SERVICE);
        if let Err(failure) = clock.and_then(|clock| clock.ask(&Request::Sleep { milliseconds })) {
            tool.report("the clock", failure);
            return FAILURE;
        }
        rest = rest.saturating_sub(milliseconds.into());
    }
    SUCCESS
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
