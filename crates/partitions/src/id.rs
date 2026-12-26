//! The numbers of disks, partitions and types.

use core::fmt;

/// A number of 128 bits as it is stored in a GPT.
///
/// As text, the bytes of the first three groups are in reverse order.
///
/// # Examples
/// ```
/// use partitions::Id;
///
/// let id = Id::parse("76A45115-a19f-447e-b77c-79a0b278db7c").unwrap();
/// assert_eq!(id.bytes()[..8], [0x15, 0x51, 0xa4, 0x76, 0x9f, 0xa1, 0x7e, 0x44]);
/// assert_eq!(id.to_string(), "76a45115-a19f-447e-b77c-79a0b278db7c");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Id([u8; 16]);

/// The type of Hyle's partitions.
pub const HYLE: Id = Id([
    0x15, 0x51, 0xa4, 0x76, 0x9f, 0xa1, 0x7e, 0x44, 0xb7, 0x7c, 0x79, 0xa0, 0xb2, 0x78, 0xdb, 0x7c,
]);

/// Which byte each pair of digits stands for, in the order of the text.
const ORDER: [usize; 16] = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];

/// How many characters the text has.
const LENGTH: usize = 36;

/// Before which bytes of [`ORDER`] the text has a `-`.
const GROUPS: [usize; 4] = [4, 6, 8, 10];

impl Id {
    /// What unused entries of the list have as their type. It names nothing.
    pub(crate) const NOTHING: Self = Self([0; 16]);

    /// Takes the bytes in the order in which they are on the disk.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Returns the bytes in the order in which they are on the disk.
    #[must_use]
    pub const fn bytes(self) -> [u8; 16] {
        self.0
    }

    /// Reads exactly the form `76a45115-a19f-447e-b77c-79a0b278db7c`, in capital or small
    /// letters. Returns `None` for everything else, also for spaces around it.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() != LENGTH {
            return None;
        }
        let mut rest = text.bytes();
        let mut bytes = [0; 16];
        for (index, place) in ORDER.into_iter().enumerate() {
            if GROUPS.contains(&index) && rest.next() != Some(b'-') {
                return None;
            }
            let (high, low) = (digit(rest.next()?)?, digit(rest.next()?)?);
            *bytes.get_mut(place)? = high << 4 | low;
        }
        Some(Self(bytes))
    }
}

/// Returns the value of a hexadecimal digit.
const fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => byte.checked_sub(b'0'),
        b'a'..=b'f' => byte.checked_sub(b'a' - 10),
        b'A'..=b'F' => byte.checked_sub(b'A' - 10),
        _ => None,
    }
}

impl fmt::Display for Id {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, place) in ORDER.into_iter().enumerate() {
            if GROUPS.contains(&index) {
                formatter.write_str("-")?;
            }
            // Every place is below 16.
            let byte = self.0.get(place).copied().unwrap_or(0);
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}
