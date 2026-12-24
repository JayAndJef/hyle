//! Text for the log server.

use core::fmt;

use crate::name::split;

/// 1 to 32 characters for [`Request::Write`](crate::log::Request::Write): those from space
/// to `~`. The last one can also be the end of a line. They take four words.
///
/// # Examples
/// ```
/// use protocol::log::Text;
///
/// let text = Text::new("two words\n").unwrap();
/// assert_eq!(text.words(), [0x6472_6f77_206f_7774, 0x0a73, 0, 0]);
/// assert_eq!(Text::from_words(text.words()), Some(text));
/// assert_eq!(text.as_str(), "two words\n");
///
/// assert_eq!(Text::new("a tab\t"), None);
/// assert_eq!(Text::new("two\nlines"), None);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Text {
    /// The characters, filled up with zeros. Each group of 8 is one word.
    bytes: [[u8; 8]; 4],
}

impl Text {
    /// The most characters in one request.
    pub const MAX_LENGTH: usize = 32;

    /// Returns `None` if `text` is empty, too long, or has a character that is not
    /// allowed at its place.
    #[must_use]
    pub fn new(text: &str) -> Option<Self> {
        let mut bytes = [[0; 8]; 4];
        bytes
            .as_flattened_mut()
            .get_mut(..text.len())?
            .copy_from_slice(text.as_bytes());
        // A zero inside `text` could look like its end, so that a part of it would pass.
        if text.contains('\0') {
            return None;
        }
        Self::from_bytes(bytes)
    }

    /// Reads text from the words of a message. Returns `None` if it is not valid.
    #[must_use]
    pub fn from_words(words: [u64; 4]) -> Option<Self> {
        Self::from_bytes(words.map(u64::to_le_bytes))
    }

    /// Checks the characters and the zeros after them.
    fn from_bytes(bytes: [[u8; 8]; 4]) -> Option<Self> {
        let (characters, rest) = split(bytes.as_flattened());
        let valid = characters.split_last().is_some_and(|(last, others)| {
            let is_visible = |byte: &u8| matches!(byte, b' '..=b'~');
            (is_visible(last) || *last == b'\n') && others.iter().all(is_visible)
        }) && rest.iter().all(|byte| *byte == 0);
        valid.then_some(Self { bytes })
    }

    /// Returns the words of a message that hold the text.
    #[must_use]
    pub fn words(&self) -> [u64; 4] {
        self.bytes.map(u64::from_le_bytes)
    }

    /// Returns the text without the zeros.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // The characters are ASCII, so this never uses the default.
        str::from_utf8(split(self.bytes.as_flattened()).0).unwrap_or_default()
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Text").field(&self.as_str()).finish()
    }
}
