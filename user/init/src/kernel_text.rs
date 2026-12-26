//! What the kernel has written at the start, as lines for the log.

use alloc::string::String;
use alloc::vec::Vec;

use protocol::Failure;
use runtime::root::{Root, RootCalls};

/// How the kernel begins most of its lines.
const OLD_START: &[u8] = b"hyle: ";

/// How they begin in the log instead. The log server puts the number of `init` in front.
const NEW_START: &str = "kernel: ";

/// How many characters of the kernel one line in the log has at most. With [`NEW_START`], this
/// is less than the log server allows.
const MOST: usize = 100;

/// Fetches everything from the root program.
///
/// # Errors
/// As for [`Root::kernel_text`].
pub(crate) fn fetch(root: &Root<impl RootCalls>) -> Result<Vec<u8>, Failure> {
    let mut text = Vec::new();
    loop {
        let place = u64::try_from(text.len()).map_err(|_| Failure::Malformed)?;
        // It is refused after the longest text that there can be, so this ends in any case.
        let (length, bytes) = root.kernel_text(place)?;
        match bytes.get(..length) {
            Some([]) => return Ok(text),
            Some(part) => text.extend_from_slice(part),
            None => return Err(Failure::Malformed),
        }
    }
}

/// Makes the lines for the log, each with its end. Characters that the log does not take become
/// `?` when they are printed.
pub(crate) fn lines(text: &[u8]) -> String {
    let mut lines = String::new();
    let text = text.strip_suffix(b"\n").unwrap_or(text);
    if text.is_empty() {
        return lines;
    }
    for line in text.split(|byte| *byte == b'\n') {
        let mut rest = line.strip_prefix(OLD_START).unwrap_or(line);
        loop {
            let (now, later) = rest.split_at(rest.len().min(MOST));
            lines.push_str(NEW_START);
            lines.extend(now.iter().map(|byte| char::from(*byte)));
            lines.push('\n');
            if later.is_empty() {
                break;
            }
            rest = later;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_begins_with_the_name_of_the_kernel() {
        assert_eq!(lines(b""), "");
        assert_eq!(
            lines(b"hyle: ready\nERROR hyle: no\n\nhyle: \n"),
            "kernel: ready\nkernel: ERROR hyle: no\nkernel: \nkernel: \n"
        );
        // The last line has no end.
        assert_eq!(lines(b"hyle: a\nb"), "kernel: a\nkernel: b\n");
    }

    #[test]
    fn a_long_line_goes_on_in_a_new_one() {
        let hundred = "x".repeat(100);
        let whole = alloc::format!("hyle: {hundred}\n");
        assert_eq!(
            lines(whole.as_bytes()),
            alloc::format!("kernel: {hundred}\n")
        );
        let longer = alloc::format!("hyle: {hundred}{hundred}yz\n");
        assert_eq!(
            lines(longer.as_bytes()),
            alloc::format!("kernel: {hundred}\nkernel: {hundred}\nkernel: yz\n")
        );
    }
}
