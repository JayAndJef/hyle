//! A few bytes that count as typed: those of one key, or an answer of the terminal itself.

use core::fmt;

/// How many there can be. The longest are the place of the cursor, with two numbers of at most 20
/// digits.
const ROOM: usize = 48;

/// Up to 48 bytes, without memory from the heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bytes {
    /// The bytes. Those behind `count` are 0.
    bytes: [u8; ROOM],
    /// How many there are.
    count: usize,
}

impl Bytes {
    /// No bytes.
    pub(crate) const NONE: Self = Self {
        bytes: [0; ROOM],
        count: 0,
    };

    /// Writes a text, as `format!` does. What does not fit is left out.
    pub(crate) fn new(text: fmt::Arguments<'_>) -> Self {
        let mut bytes = Self::NONE;
        let _ = fmt::write(&mut bytes, text);
        bytes
    }

    /// Returns the bytes.
    pub(crate) fn as_slice(&self) -> &[u8] {
        self.bytes.get(..self.count).unwrap_or_default()
    }
}

impl fmt::Write for Bytes {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.count + text.len();
        let place = self.bytes.get_mut(self.count..end).ok_or(fmt::Error)?;
        place.copy_from_slice(text.as_bytes());
        self.count = end;
        Ok(())
    }
}
