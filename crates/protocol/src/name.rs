//! Names in messages.

use core::fmt;

/// A name of 1 to 24 characters from `!` to `~`, so without spaces. It takes three words.
///
/// # Examples
/// ```
/// use protocol::Name;
///
/// let name = Name::new("console").unwrap();
/// assert_eq!(name.words(), [0x0065_6c6f_736e_6f63, 0, 0]);
/// assert_eq!(Name::from_words(name.words()), Some(name));
/// assert_eq!(name.as_str(), "console");
///
/// assert_eq!(Name::new("two words"), None);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Name {
    /// The characters, filled up with zeros. Each group of 8 is one word.
    bytes: [[u8; 8]; 3],
}

impl Name {
    /// The most characters that a name can have.
    pub const MAX_LENGTH: usize = 24;

    /// Returns `None` if `text` is not a valid name.
    #[must_use]
    pub fn new(text: &str) -> Option<Self> {
        let mut bytes = [[0; 8]; 3];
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

    /// Reads a name from three words of a message. Returns `None` if it is not valid.
    #[must_use]
    pub fn from_words(words: [u64; 3]) -> Option<Self> {
        Self::from_bytes(words.map(u64::to_le_bytes))
    }

    /// Checks the characters and the zeros after them.
    fn from_bytes(bytes: [[u8; 8]; 3]) -> Option<Self> {
        let name = Self { bytes };
        let (characters, rest) = name.split();
        let valid = !characters.is_empty()
            && characters.iter().all(u8::is_ascii_graphic)
            && rest.iter().all(|byte| *byte == 0);
        valid.then_some(name)
    }

    /// Returns the three words of a message that hold the name.
    #[must_use]
    pub fn words(&self) -> [u64; 3] {
        self.bytes.map(u64::from_le_bytes)
    }

    /// Returns the name as text, without the zeros.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // The characters are ASCII, so this never uses the default.
        str::from_utf8(self.split().0).unwrap_or_default()
    }

    /// Splits the bytes before the first zero.
    fn split(&self) -> (&[u8], &[u8]) {
        let bytes = self.bytes.as_flattened();
        let length = bytes.iter().take_while(|byte| **byte != 0).count();
        bytes.split_at_checked(length).unwrap_or((bytes, &[]))
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Name").field(&self.as_str()).finish()
    }
}
