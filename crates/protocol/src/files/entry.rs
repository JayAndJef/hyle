//! What a folder holds, as it lies in the buffer.

use super::path::check_name;

/// Whether something is a file or a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntryKind {
    /// A file.
    File,
    /// A folder.
    Folder,
}

impl EntryKind {
    /// Returns the number that goes into a message.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::File => 1,
            Self::Folder => 2,
        }
    }

    /// Undoes [`EntryKind::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        match number {
            1 => Some(Self::File),
            2 => Some(Self::Folder),
            _ => None,
        }
    }
}

/// How many bytes an [`Entry`] has before its name.
pub const HEADER: usize = 18;

/// One file or folder in the answer to [`Request::List`](super::Request::List).
///
/// # Examples
/// ```
/// use protocol::files::{Entries, Entry, EntryKind};
///
/// let home = Entry { name: "home", kind: EntryKind::Folder, size: 0, time: 0 };
/// let mut buffer = [0; 100];
/// let length = home.write_to(&mut buffer).unwrap();
/// assert_eq!(length, 22);
/// let mut entries = Entries::new(&buffer[..length]);
/// assert_eq!(entries.next(), Some(Some(home)));
/// assert_eq!(entries.next(), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Entry<'a> {
    /// The name.
    pub name: &'a str,
    /// Whether it is a file or a folder.
    pub kind: EntryKind,
    /// The size of a file, or 0.
    pub size: u64,
    /// The time of the last change, in seconds since 1970.
    pub time: u64,
}

impl<'a> Entry<'a> {
    /// Writes the entry to the start of `bytes`, and returns how many it takes. Returns `None`
    /// if there are too few, or if the name is not valid. Nothing has changed then.
    #[must_use]
    pub fn write_to(&self, bytes: &mut [u8]) -> Option<usize> {
        check_name(self.name.as_bytes())?;
        let length = u8::try_from(self.name.len()).ok()?;
        let (header, rest) = bytes.split_first_chunk_mut::<HEADER>()?;
        let name = rest.get_mut(..self.name.len())?;
        name.copy_from_slice(self.name.as_bytes());
        let kind = u8::try_from(self.kind.number()).ok()?;
        let (size, others) = header.split_at_mut(8);
        size.copy_from_slice(&self.size.to_le_bytes());
        let (time, others) = others.split_at_mut(8);
        time.copy_from_slice(&self.time.to_le_bytes());
        others.copy_from_slice(&[kind, length]);
        HEADER.checked_add(self.name.len())
    }

    /// Reads the entry at the start of `bytes`. Returns what follows it too.
    fn read_from(bytes: &'a [u8]) -> Option<(Self, &'a [u8])> {
        let (size, rest) = bytes.split_first_chunk()?;
        let (time, rest) = rest.split_first_chunk()?;
        let ([kind, length], rest) = rest.split_first_chunk()?;
        let (name, rest) = rest.split_at_checked(usize::from(*length))?;
        let entry = Self {
            name: check_name(name)?,
            kind: EntryKind::from_number(u64::from(*kind))?,
            size: u64::from_le_bytes(*size),
            time: u64::from_le_bytes(*time),
        };
        Some((entry, rest))
    }
}

/// Goes through the entries that a server has written.
///
/// Each step gives `Some(None)` for bytes that are no entry, and ends after that. The client
/// treats it like a wrong answer.
#[derive(Clone, Debug)]
pub struct Entries<'a> {
    /// What has not been read yet.
    rest: &'a [u8],
}

impl<'a> Entries<'a> {
    /// `bytes` is a copy of the part of the buffer that the answer names.
    #[must_use]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }
}

impl<'a> Iterator for Entries<'a> {
    type Item = Option<Entry<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let read = Entry::read_from(self.rest);
        self.rest = read.map_or(&[], |(_, rest)| rest);
        Some(read.map(|(entry, _)| entry))
    }
}
