//! Why the root program stops, in the few characters that the kernel can take over.

use core::fmt::{self, Write as _};

use abi::LAST_WORDS_LENGTH;

/// The start of a text, at most [`LAST_WORDS_LENGTH`] bytes. The rest is left out, because
/// there is no memory for more when something has gone wrong.
///
/// # Examples
/// ```
/// use root::reason::Reason;
///
/// let reason = Reason::new(format_args!("init ended with code {}", 3));
/// assert_eq!(reason.as_str(), "init ended with code 3");
///
/// let long = "1234567".repeat(100);
/// let reason = Reason::new(format_args!("{long}{long}"));
/// assert_eq!(reason.as_str(), &long[..80]);
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Reason {
    /// The text, and zeros after it.
    bytes: [u8; LAST_WORDS_LENGTH],
    /// How many bytes are used.
    length: usize,
}

impl Reason {
    /// Formats a text.
    #[must_use]
    pub fn new(text: fmt::Arguments<'_>) -> Self {
        let mut reason = Self {
            bytes: [0; LAST_WORDS_LENGTH],
            length: 0,
        };
        // It fails when there is no more room, and also if the text itself cannot be formatted.
        // What is there until then is the best that can be had.
        let _ = reason.write_fmt(text);
        reason
    }

    /// Returns the text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        let used = self.bytes.get(..self.length).unwrap_or(&[]);
        // Only whole characters are ever added.
        core::str::from_utf8(used).unwrap_or("")
    }
}

impl fmt::Write for Reason {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let room = self.bytes.get_mut(self.length..).unwrap_or(&mut []);
        let fitting = text.get(..text.floor_char_boundary(room.len()));
        let fitting = fitting.unwrap_or("");
        for (place, byte) in room.iter_mut().zip(fitting.bytes()) {
            *place = byte;
        }
        self.length = self.length.saturating_add(fitting.len());
        if fitting.len() == text.len() {
            Ok(())
        } else {
            Err(fmt::Error)
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_that_does_not_fit_completely_is_left_out() {
        let line = "a".repeat(79);
        let reason = Reason::new(format_args!("{line}\u{e9}b"));
        assert_eq!(reason.as_str(), line);
        let reason = Reason::new(format_args!("{}\u{e9}b", &line[1..]));
        assert_eq!(reason.as_str().len(), 80);
        assert!(reason.as_str().ends_with("a\u{e9}"));
    }

    #[test]
    fn many_pieces_become_one_text() {
        let reason = Reason::new(format_args!("{}{}{:#x}", 1, "", 255));
        assert_eq!(reason.as_str(), "10xff");
        assert_eq!(Reason::new(format_args!("")).as_str(), "");
    }
}
