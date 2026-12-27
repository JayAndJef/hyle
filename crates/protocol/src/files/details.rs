//! All about a file, folder or link, as it lies in the buffer.

use super::path::check_name;

/// Billionths of a second in a whole one.
const BILLION: u32 = 1_000_000_000;

/// What can be in a folder.
///
/// [`EntryKind`](super::EntryKind) knows no links, because the requests that use it do not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Thing {
    /// A file.
    File,
    /// A folder.
    Folder,
    /// A link.
    Link,
}

impl Thing {
    /// Returns the number in the buffer.
    #[must_use]
    pub const fn number(self) -> u8 {
        match self {
            Self::File => 1,
            Self::Folder => 2,
            Self::Link => 3,
        }
    }

    /// Undoes [`Thing::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u32) -> Option<Self> {
        match number {
            1 => Some(Self::File),
            2 => Some(Self::Folder),
            3 => Some(Self::Link),
            _ => None,
        }
    }
}

/// Where something is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    /// On the disk, or in the RAM instead of it.
    Main,
    /// In `/bin`.
    Bin,
    /// In `/usr`.
    Usr,
    /// In `/tmp`.
    Tmp,
    /// On a stick, in `/usb`.
    Stick,
}

impl Place {
    /// Returns the number that goes into a message.
    #[must_use]
    pub const fn number(self) -> u32 {
        match self {
            Self::Main => 1,
            Self::Bin => 2,
            Self::Usr => 3,
            Self::Tmp => 4,
            Self::Stick => 5,
        }
    }

    /// Undoes [`Place::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u32) -> Option<Self> {
        match number {
            1 => Some(Self::Main),
            2 => Some(Self::Bin),
            3 => Some(Self::Usr),
            4 => Some(Self::Tmp),
            5 => Some(Self::Stick),
            _ => None,
        }
    }
}

/// A time, exact to a billionth of a second.
///
/// # Examples
/// ```
/// use protocol::files::Moment;
///
/// assert!(Moment::new(5, 999_999_999) < Moment::new(6, 0));
/// assert_eq!(Moment::new(5, 1_000_000_000), None);
/// assert_eq!(Moment::new(1 << 48, 0), None);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Moment {
    /// Whole seconds since 1970.
    seconds: u64,
    /// Billionths of a second.
    nanoseconds: u32,
}

impl Moment {
    /// The first number of seconds that is too high.
    pub const SECONDS_END: u64 = 1 << 48;

    /// Returns `None` from [`Self::SECONDS_END`] seconds or a billion billionths on.
    #[must_use]
    pub const fn new(seconds: u64, nanoseconds: u32) -> Option<Self> {
        if seconds < Self::SECONDS_END && nanoseconds < BILLION {
            Some(Self {
                seconds,
                nanoseconds,
            })
        } else {
            None
        }
    }

    /// Returns the whole seconds since 1970.
    #[must_use]
    pub const fn seconds(self) -> u64 {
        self.seconds
    }

    /// Returns the billionths of a second, fewer than a billion.
    #[must_use]
    pub const fn nanoseconds(self) -> u32 {
        self.nanoseconds
    }
}

/// The answer to [`Request::LookAt`](super::Request::LookAt), which is in the buffer.
///
/// # Examples
/// ```
/// use protocol::files::{Details, Moment, Place, Thing};
///
/// let details = Details {
///     thing: Thing::Link,
///     size: 9,
///     time: Moment::new(1_800_000_000, 5).unwrap(),
///     number: 7,
///     place: Place::Tmp,
///     may_change: true,
/// };
/// let bytes = details.to_bytes();
/// assert_eq!((bytes[0], bytes[24], bytes[28], bytes[32], bytes[36]), (9, 5, 3, 4, 1));
/// assert_eq!(Details::from_bytes(&bytes), Some(details));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Details {
    /// What it is.
    pub thing: Thing,
    /// The size of a file, the length of the target of a link, or 0.
    pub size: u64,
    /// The time of the last change.
    pub time: Moment,
    /// The number that nothing else in the tree has at the moment. It is not 0.
    pub number: u64,
    /// Where it is, or was before it was removed.
    pub place: Place,
    /// Whether the caller may change something at this place.
    pub may_change: bool,
}

impl Details {
    /// How many bytes it has.
    pub const SIZE: usize = 48;

    /// Returns the bytes for the buffer.
    #[must_use]
    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let [a, b, c] = [self.size, self.time.seconds, self.number].map(u64::to_le_bytes);
        let small = [
            self.time.nanoseconds,
            u32::from(self.thing.number()),
            self.place.number(),
            u32::from(self.may_change),
        ];
        let [d, e, f, g] = small.map(u32::to_le_bytes);
        let mut bytes = [0; Self::SIZE];
        let parts = a.into_iter().chain(b).chain(c);
        let parts = parts.chain(d).chain(e).chain(f).chain(g);
        for (byte, part) in bytes.iter_mut().zip(parts) {
            *byte = part;
        }
        bytes
    }

    /// Undoes [`Details::to_bytes`]. Returns `None` for bytes that no server may write.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; Self::SIZE]) -> Option<Self> {
        let (size, rest) = bytes.split_first_chunk()?;
        let (seconds, rest) = rest.split_first_chunk()?;
        let (number, rest) = rest.split_first_chunk()?;
        let (nanoseconds, rest) = rest.split_first_chunk()?;
        let (thing, rest) = rest.split_first_chunk()?;
        let (place, rest) = rest.split_first_chunk()?;
        let (may_change, rest) = rest.split_first_chunk()?;
        let number = u64::from_le_bytes(*number);
        if number == 0 || rest != [0; 8] {
            return None;
        }
        Some(Self {
            thing: Thing::from_number(u32::from_le_bytes(*thing))?,
            size: u64::from_le_bytes(*size),
            time: Moment::new(
                u64::from_le_bytes(*seconds),
                u32::from_le_bytes(*nanoseconds),
            )?,
            number,
            place: Place::from_number(u32::from_le_bytes(*place))?,
            may_change: match u32::from_le_bytes(*may_change) {
                0 => false,
                1 => true,
                _ => return None,
            },
        })
    }
}

/// How many bytes a [`LongEntry`] has before its name.
pub const LONG_HEADER: usize = 32;

/// One file, folder or link in the answer to [`Request::Entries`](super::Request::Entries).
///
/// # Examples
/// ```
/// use protocol::files::{LongEntries, LongEntry, Moment, Thing};
///
/// let link = LongEntry {
///     name: "sh",
///     thing: Thing::Link,
///     size: 4,
///     time: Moment::default(),
///     number: 3,
/// };
/// let mut buffer = [0; 100];
/// let length = link.write_to(&mut buffer).unwrap();
/// assert_eq!(length, 34);
/// let mut entries = LongEntries::new(&buffer[..length]);
/// assert_eq!(entries.next(), Some(Some(link)));
/// assert_eq!(entries.next(), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LongEntry<'a> {
    /// The name.
    pub name: &'a str,
    /// What it is.
    pub thing: Thing,
    /// The size, as in [`Details`].
    pub size: u64,
    /// The time of the last change.
    pub time: Moment,
    /// Its number, which is not 0.
    pub number: u64,
}

impl<'a> LongEntry<'a> {
    /// Writes the entry to the start of `bytes`, and returns how many it takes. Returns `None`
    /// if there are too few, or if the name is not valid. Nothing has changed then.
    #[must_use]
    pub fn write_to(&self, bytes: &mut [u8]) -> Option<usize> {
        check_name(self.name.as_bytes())?;
        let length = u8::try_from(self.name.len()).ok()?;
        let (header, rest) = bytes.split_first_chunk_mut::<LONG_HEADER>()?;
        let name = rest.get_mut(..self.name.len())?;
        name.copy_from_slice(self.name.as_bytes());
        let [a, b, c] = [self.size, self.time.seconds, self.number].map(u64::to_le_bytes);
        let parts = a.into_iter().chain(b).chain(c);
        let parts = parts.chain(self.time.nanoseconds.to_le_bytes());
        let parts = parts.chain([self.thing.number(), length, 0, 0]);
        for (byte, part) in header.iter_mut().zip(parts) {
            *byte = part;
        }
        LONG_HEADER.checked_add(self.name.len())
    }

    /// Reads the entry at the start of `bytes`. Returns what follows it too.
    fn read_from(bytes: &'a [u8]) -> Option<(Self, &'a [u8])> {
        let (size, rest) = bytes.split_first_chunk()?;
        let (seconds, rest) = rest.split_first_chunk()?;
        let (number, rest) = rest.split_first_chunk()?;
        let (nanoseconds, rest) = rest.split_first_chunk()?;
        let ([thing, length, 0, 0], rest) = rest.split_first_chunk()? else {
            return None;
        };
        let (name, rest) = rest.split_at_checked(usize::from(*length))?;
        let number = u64::from_le_bytes(*number);
        let entry = Self {
            name: check_name(name)?,
            thing: Thing::from_number(u32::from(*thing))?,
            size: u64::from_le_bytes(*size),
            time: Moment::new(
                u64::from_le_bytes(*seconds),
                u32::from_le_bytes(*nanoseconds),
            )?,
            number,
        };
        (number != 0).then_some((entry, rest))
    }
}

/// Goes through the entries that a server has written.
///
/// Each step gives `Some(None)` for bytes that are no entry, and ends after that. The client
/// treats it like a wrong answer.
#[derive(Clone, Debug)]
pub struct LongEntries<'a> {
    /// What has not been read yet.
    rest: &'a [u8],
}

impl<'a> LongEntries<'a> {
    /// `bytes` is a copy of the part of the buffer that the answer names.
    #[must_use]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }
}

impl<'a> Iterator for LongEntries<'a> {
    type Item = Option<LongEntry<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let read = LongEntry::read_from(self.rest);
        self.rest = read.map_or(&[], |(_, rest)| rest);
        Some(read.map(|(entry, _)| entry))
    }
}
