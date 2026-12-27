//! Checking an archive and finding files in it.

use crate::{ALIGNMENT, ENTRY, FORMAT, HEADER, MAX_FILES};
use crate::{Contents, Misplaced, Names, end_of_entries, is_name};

/// The rule that an archive breaks. If it breaks several, this is one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damaged {
    /// It does not start with [`FORMAT`], so it is something else or has another
    /// version.
    Format,
    /// It has more than [`MAX_FILES`] files.
    TooManyFiles,
    /// A name does not have 1 to [`MAX_NAME`](crate::MAX_NAME) characters from `!` to `~`, has
    /// a `:`, or has a part that is empty, `.` or `..`.
    Name,
    /// Two files have the same name.
    SameName,
    /// The names are not in the order of their bytes.
    NameOrder,
    /// A name is that of a folder in which another file lies.
    Folder,
    /// The names together do not have as many bytes as the header says.
    NamesSize,
    /// An entry is neither for a file nor for a link.
    Kind,
    /// The target of a link does not have 1 to [`MAX_TARGET`](crate::MAX_TARGET) bytes of UTF-8,
    /// or has the byte 0.
    Target,
    /// A file does not start at a multiple of [`ALIGNMENT`].
    Start,
    /// A file starts before the end of the names or of the file before it.
    Order,
    /// The start and the length of a file add up to more than 64 bits can hold.
    TooLarge,
    /// The bytes end before the header, the entries, the names or the last file do.
    BytesMissing,
    /// More bytes follow after the last file.
    BytesLeftOver,
}

/// An archive that has been checked completely.
///
/// # Examples
///
/// ```
/// use archive::{Archive, Contents, Damaged};
///
/// let entries = [
///     ("bin/echo", Contents::File(b"first")),
///     ("bin/print", Contents::Link("echo")),
///     ("init", Contents::File(b"second")),
/// ];
/// let mut bytes = vec![0; archive::size(&entries).unwrap()];
/// archive::write(&entries, &mut bytes).unwrap();
///
/// let archive = Archive::new(&bytes).unwrap();
/// assert_eq!(archive.file("init"), Some(&b"second"[..]));
/// assert_eq!(archive.file("bin/print"), None);
/// assert!(archive.entries().eq(entries));
///
/// bytes.push(0);
/// assert_eq!(Archive::new(&bytes).unwrap_err(), Damaged::BytesLeftOver);
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Archive<'a> {
    /// The whole archive.
    bytes: &'a [u8],
    /// Its entries. [`Archive::new`] has checked each of them.
    entries: &'a [[u8; ENTRY]],
    /// All names, one directly after the other.
    names: &'a [u8],
}

impl<'a> Archive<'a> {
    /// Checks every rule of the format, except that the bytes between files are 0.
    ///
    /// # Errors
    /// Says which rule is broken.
    pub fn new(bytes: &'a [u8]) -> Result<Self, Damaged> {
        if number_at(bytes, 0).ok_or(Damaged::BytesMissing)? != FORMAT {
            return Err(Damaged::Format);
        }
        let count = number_at(bytes, 8).ok_or(Damaged::BytesMissing)?;
        let count = usize::try_from(count)
            .ok()
            .filter(|count| *count <= MAX_FILES)
            .ok_or(Damaged::TooManyFiles)?;
        let names_size = number_at(bytes, 16).ok_or(Damaged::BytesMissing)?;
        let end_of_entries = end_of_entries(count).ok_or(Damaged::BytesMissing)?;
        let entries = bytes
            .get(HEADER..end_of_entries)
            .ok_or(Damaged::BytesMissing)?;
        // Nothing is left over, because these are whole entries.
        let (entries, _) = entries.as_chunks::<ENTRY>();
        let end_of_names = usize::try_from(names_size)
            .ok()
            .and_then(|size| end_of_entries.checked_add(size))
            .ok_or(Damaged::BytesMissing)?;
        let names = bytes
            .get(end_of_entries..end_of_names)
            .ok_or(Damaged::BytesMissing)?;
        let archive = Self {
            bytes,
            entries,
            names,
        };
        archive.check(in_64_bits(end_of_names)?)?;
        Ok(archive)
    }

    /// Checks all entries. The names end at `end`.
    fn check(&self, mut end: u64) -> Result<(), Damaged> {
        let size = in_64_bits(self.bytes.len())?;
        let mut names = Names::NONE;
        let mut names_left = self.names;
        for bytes in self.entries {
            let entry = Entry::read(bytes).ok_or(Damaged::BytesMissing)?;
            let (name, rest) = entry.split_name(names_left).ok_or(Damaged::NamesSize)?;
            names_left = rest;
            let name = str::from_utf8(name).map_err(|_| Damaged::Name)?;
            if !is_name(name) {
                return Err(Damaged::Name);
            }
            names.add(name).map_err(|misplaced| match misplaced {
                Misplaced::Same => Damaged::SameName,
                Misplaced::Order => Damaged::NameOrder,
                Misplaced::Folder => Damaged::Folder,
            })?;
            if !entry.start.is_multiple_of(in_64_bits(ALIGNMENT)?) {
                return Err(Damaged::Start);
            }
            if entry.start < end {
                return Err(Damaged::Order);
            }
            end = entry
                .start
                .checked_add(entry.length)
                .ok_or(Damaged::TooLarge)?;
            if end > size {
                return Err(Damaged::BytesMissing);
            }
            if !matches!(entry.kind, 1 | 2) {
                return Err(Damaged::Kind);
            }
            if !self.contents(&entry).is_some_and(Contents::is_valid) {
                return Err(Damaged::Target);
            }
        }
        if !names_left.is_empty() {
            Err(Damaged::NamesSize)
        } else if end < size {
            Err(Damaged::BytesLeftOver)
        } else {
            Ok(())
        }
    }

    /// Returns the contents of the file called `name`, or `None` if there is none, or a link.
    #[must_use]
    pub fn file(&self, name: &str) -> Option<&'a [u8]> {
        let mut files = self.files();
        files.find_map(|(other, contents)| (other == name).then_some(contents))
    }

    /// Returns the name and the contents of every file, in the order of the names. Links are
    /// left out.
    pub fn files(&self) -> impl Iterator<Item = (&'a str, &'a [u8])> + use<'a> {
        self.entries()
            .filter_map(|(name, contents)| match contents {
                Contents::File(bytes) => Some((name, bytes)),
                Contents::Link(_) => None,
            })
    }

    /// Returns the name and the contents of every file and link, in the order of the names.
    pub fn entries(&self) -> impl Iterator<Item = (&'a str, Contents<'a>)> + use<'a> {
        let archive = *self;
        let mut names = self.names;
        // This leaves out nothing, because `new` has checked every entry.
        archive.entries.iter().filter_map(move |entry| {
            let entry = Entry::read(entry)?;
            let name;
            (name, names) = entry.split_name(names)?;
            Some((str::from_utf8(name).ok()?, archive.contents(&entry)?))
        })
    }

    /// Returns what the archive holds for `entry`. This is never `None` for an entry of a
    /// checked archive.
    fn contents(&self, entry: &Entry) -> Option<Contents<'a>> {
        let start = usize::try_from(entry.start).ok()?;
        let length = usize::try_from(entry.length).ok()?;
        let bytes = self.bytes.get(start..start.checked_add(length)?)?;
        match entry.kind {
            1 => Some(Contents::File(bytes)),
            2 => str::from_utf8(bytes).ok().map(Contents::Link),
            _ => None,
        }
    }
}

/// What an entry says about its file.
struct Entry {
    /// Where the file starts, in bytes from the start of the archive.
    start: u64,
    /// Its length in bytes.
    length: u64,
    /// The length of its name.
    name: u32,
    /// 1 for a file, and 2 for a link.
    kind: u32,
}

impl Entry {
    /// Reads an entry. This is never `None`, because it has enough bytes.
    fn read(bytes: &[u8; ENTRY]) -> Option<Self> {
        Some(Self {
            start: number_at(bytes, 0)?,
            length: number_at(bytes, 8)?,
            name: small_number_at(bytes, 16)?,
            kind: small_number_at(bytes, 20)?,
        })
    }

    /// Takes the name of this entry from the start of all names that are left.
    fn split_name<'n>(&self, names: &'n [u8]) -> Option<(&'n [u8], &'n [u8])> {
        names.split_at_checked(usize::try_from(self.name).ok()?)
    }
}

/// Reads the number of 64 bits at `offset`, or `None` if it is not all there.
fn number_at(bytes: &[u8], offset: usize) -> Option<u64> {
    let number = bytes.get(offset..)?.first_chunk()?;
    Some(u64::from_le_bytes(*number))
}

/// The same for a number of 32 bits.
fn small_number_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let number = bytes.get(offset..)?.first_chunk()?;
    Some(u32::from_le_bytes(*number))
}

/// Converts a size, so that sums are made with 64 bits on every processor.
fn in_64_bits(size: usize) -> Result<u64, Damaged> {
    u64::try_from(size).map_err(|_| Damaged::TooLarge)
}
