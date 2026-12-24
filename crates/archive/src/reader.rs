//! Checking an archive and finding files in it.

use crate::{ALIGNMENT, ENTRY, FORMAT, HEADER, MAX_FILES, MAX_NAME, end_of_entries};
use crate::{name_in, stored};

/// The rule that an archive breaks. If it breaks several, this is one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damaged {
    /// It does not start with [`FORMAT`], so it is something else or has another
    /// version.
    Format,
    /// It has more than [`MAX_FILES`] files.
    TooManyFiles,
    /// A name does not have 1 to [`MAX_NAME`] characters from `!` to `~` with
    /// only zeros after them.
    Name,
    /// Two files have the same name.
    SameName,
    /// A file does not start at a multiple of [`ALIGNMENT`].
    Start,
    /// A file starts before the end of the entries or of the file before it.
    Order,
    /// The start and the length of a file add up to more than 64 bits can hold.
    TooLarge,
    /// The bytes end before the header, the entries or the last file do.
    BytesMissing,
    /// More bytes follow after the last file.
    BytesLeftOver,
}

/// An archive that has been checked completely.
///
/// # Examples
///
/// ```
/// use archive::{Archive, Damaged};
///
/// let files: [(&str, &[u8]); 2] = [("init", b"first"), ("echo", b"second")];
/// let mut bytes = vec![0; archive::size(&files).unwrap()];
/// archive::write(&files, &mut bytes).unwrap();
///
/// let archive = Archive::new(&bytes).unwrap();
/// assert_eq!(archive.file("echo"), Some(&b"second"[..]));
/// assert_eq!(archive.file("shell"), None);
/// assert!(archive.files().eq(files));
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
        let end_of_entries = end_of_entries(count).ok_or(Damaged::BytesMissing)?;
        let entries = bytes
            .get(HEADER..end_of_entries)
            .ok_or(Damaged::BytesMissing)?;
        // Nothing is left over, because these are whole entries.
        let (entries, _) = entries.as_chunks::<ENTRY>();

        // Without files, the archive ends with the header.
        let mut end = in_64_bits(end_of_entries)?;
        for (index, bytes) in entries.iter().enumerate() {
            let entry = Entry::read(bytes).ok_or(Damaged::Name)?;
            // A name can be stored in only one way.
            let name = bytes.first_chunk::<MAX_NAME>();
            let mut earlier = entries.iter().take(index);
            if earlier.any(|other| other.first_chunk() == name) {
                return Err(Damaged::SameName);
            }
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
        }
        let size = in_64_bits(bytes.len())?;
        if end > size {
            Err(Damaged::BytesMissing)
        } else if end < size {
            Err(Damaged::BytesLeftOver)
        } else {
            Ok(Self { bytes, entries })
        }
    }

    /// Returns the contents of the file called `name`, or `None` if there is none.
    #[must_use]
    pub fn file(&self, name: &str) -> Option<&'a [u8]> {
        let name = stored(name)?;
        let entry = self.entries.iter().find(|entry| entry.starts_with(&name))?;
        self.contents(&Entry::read(entry)?)
    }

    /// Returns the name and the contents of every file, in the order of the
    /// archive.
    pub fn files(&self) -> impl Iterator<Item = (&'a str, &'a [u8])> + use<'a> {
        let archive = *self;
        // This leaves out nothing, because `new` has checked every entry.
        archive.entries.iter().filter_map(move |entry| {
            let entry = Entry::read(entry)?;
            Some((entry.name, archive.contents(&entry)?))
        })
    }

    /// Returns the contents of the file that `entry` describes. This is never
    /// `None` for an entry of a checked archive.
    fn contents(&self, entry: &Entry<'_>) -> Option<&'a [u8]> {
        let start = usize::try_from(entry.start).ok()?;
        let length = usize::try_from(entry.length).ok()?;
        self.bytes.get(start..start.checked_add(length)?)
    }
}

/// What an entry says about its file.
struct Entry<'a> {
    /// The name, without the zeros after it.
    name: &'a str,
    /// Where the file starts, in bytes from the start of the archive.
    start: u64,
    /// Its length in bytes.
    length: u64,
}

impl<'a> Entry<'a> {
    /// Reads an entry. Returns `None` if the name breaks a rule.
    fn read(bytes: &'a [u8; ENTRY]) -> Option<Self> {
        Some(Self {
            name: name_in(bytes.first_chunk::<MAX_NAME>()?)?,
            start: number_at(bytes, 24)?,
            length: number_at(bytes, 32)?,
        })
    }
}

/// Reads the number of 64 bits at `offset`, or `None` if it is not all there.
fn number_at(bytes: &[u8], offset: usize) -> Option<u64> {
    let number = bytes.get(offset..)?.first_chunk()?;
    Some(u64::from_le_bytes(*number))
}

/// Converts a size, so that sums are made with 64 bits on every processor.
fn in_64_bits(size: usize) -> Result<u64, Damaged> {
    u64::try_from(size).map_err(|_| Damaged::TooLarge)
}
