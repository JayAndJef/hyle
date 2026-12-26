//! The format of both files.

use crate::mistake::{Mistake, Reason};
use crate::{MAX_FILE, MAX_LINE, MAX_NAME};

/// Passes each setting of a file to `each`, with the number of its line, its name and its value.
/// `report` hears of everything that is wrong, also of what `each` returns.
pub(crate) fn read<'a>(
    file: &'a [u8],
    report: &mut impl FnMut(Mistake),
    mut each: impl FnMut(u32, &'a str, &'a str) -> Result<(), Reason>,
) {
    let text = match text(file) {
        Ok(text) => text,
        Err(reason) => return report(Mistake { line: None, reason }),
    };
    for (number, line) in (1..).zip(text.split('\n')) {
        let result = match split(line) {
            Ok(Some((name, value))) => each(number, name, value),
            Ok(None) => Ok(()),
            Err(reason) => Err(reason),
        };
        if let Err(reason) = result {
            report(Mistake {
                line: Some(number),
                reason,
            });
        }
    }
}

/// Returns the whole file as text.
///
/// # Errors
/// [`Reason::FileTooLong`] and [`Reason::NotUtf8`].
pub(crate) fn text(file: &[u8]) -> Result<&str, Reason> {
    if file.len() > MAX_FILE {
        return Err(Reason::FileTooLong);
    }
    str::from_utf8(file).map_err(|_| Reason::NotUtf8)
}

/// Takes a line apart into a name and a value. Returns `None` for a comment and an empty line.
///
/// # Errors
/// [`Reason::LineTooLong`], also for a comment, and [`Reason::NoSetting`].
pub(crate) fn split(line: &str) -> Result<Option<(&str, &str)>, Reason> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.len() > MAX_LINE {
        return Err(Reason::LineTooLong);
    }
    let line = line.trim_matches(' ');
    if line.is_empty() || line.starts_with('#') {
        return Ok(None);
    }
    let (name, value) = line.split_once('=').ok_or(Reason::NoSetting)?;
    let name = name.trim_end_matches(' ');
    if !is_name(name) {
        return Err(Reason::NoSetting);
    }
    Ok(Some((name, without_quotes(value.trim_start_matches(' ')))))
}

/// Returns whether a setting can have this name.
fn is_name(name: &str) -> bool {
    let is_allowed = |byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'/');
    (1..=MAX_NAME).contains(&name.len()) && name.bytes().all(is_allowed)
}

/// Removes the quotes around a value. A single one is not both the start and the end, so it
/// stays.
fn without_quotes(value: &str) -> &str {
    let inside = value.strip_prefix('"');
    let inside = inside.and_then(|rest| rest.strip_suffix('"'));
    inside.unwrap_or(value)
}
