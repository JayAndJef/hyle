//! Writing an archive.

use crate::{ALIGNMENT, ENTRY, FORMAT, HEADER, MAX_FILES, end_of_entries, stored};

/// Why files cannot be written as an archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// There are more than [`MAX_FILES`] files.
    TooManyFiles,
    /// A name does not have 1 to [`MAX_NAME`](crate::MAX_NAME) characters from
    /// `!` to `~`.
    Name,
    /// Two files have the same name.
    SameName,
    /// The size of the archive does not fit into a `usize`.
    TooLarge,
    /// The room for the archive does not have exactly the size that [`size`]
    /// returns.
    WrongRoom,
}

/// Returns how many bytes the archive with these names and contents has.
///
/// # Errors
/// Every error of [`write()`] except [`WriteError::WrongRoom`].
pub fn size(files: &[(&str, &[u8])]) -> Result<usize, WriteError> {
    if files.len() > MAX_FILES {
        return Err(WriteError::TooManyFiles);
    }
    let mut end = end_of_entries(files.len()).ok_or(WriteError::TooLarge)?;
    for (index, (name, contents)) in files.iter().enumerate() {
        if stored(name).is_none() {
            return Err(WriteError::Name);
        }
        if files.iter().take(index).any(|(other, _)| other == name) {
            return Err(WriteError::SameName);
        }
        (_, end) = place(end, contents.len()).ok_or(WriteError::TooLarge)?;
    }
    Ok(end)
}

/// Writes the archive with these names and contents into `room`, with the files
/// in the given order and as close together as the format allows.
///
/// `room` must have exactly the size that [`size`] returns, because a reader
/// refuses an archive with bytes left over. What it held before does not matter.
///
/// # Errors
/// Then nothing has been written.
/// - [`WriteError::TooManyFiles`], [`WriteError::Name`], [`WriteError::SameName`]
///   and [`WriteError::TooLarge`] if the format does not allow these files.
/// - [`WriteError::WrongRoom`] if `room` has another size.
pub fn write(files: &[(&str, &[u8])], room: &mut [u8]) -> Result<(), WriteError> {
    if room.len() != size(files)? {
        return Err(WriteError::WrongRoom);
    }
    // Everything fits now.
    put_all(files, room).ok_or(WriteError::WrongRoom)
}

/// Writes the archive. Returns `None` if something does not fit.
fn put_all(files: &[(&str, &[u8])], room: &mut [u8]) -> Option<()> {
    room.fill(0);
    put(room, 0, &number(FORMAT))?;
    put(room, 8, &number(files.len().try_into().ok()?))?;
    let mut end = end_of_entries(files.len())?;
    let entries = (HEADER..).step_by(ENTRY);
    for (entry, (name, contents)) in entries.zip(files) {
        let start;
        (start, end) = place(end, contents.len())?;
        put(room, entry, &stored(name)?)?;
        put(
            room,
            entry.checked_add(24)?,
            &number(start.try_into().ok()?),
        )?;
        put(
            room,
            entry.checked_add(32)?,
            &number(contents.len().try_into().ok()?),
        )?;
        put(room, start, contents)?;
    }
    Some(())
}

/// Returns where a file of `length` bytes starts and ends if everything before it
/// ends at `end`. Returns `None` if that does not fit into a `usize`.
fn place(end: usize, length: usize) -> Option<(usize, usize)> {
    let start = end.checked_next_multiple_of(ALIGNMENT)?;
    Some((start, start.checked_add(length)?))
}

/// Returns a number as the format stores it.
const fn number(value: u64) -> [u8; 8] {
    value.to_le_bytes()
}

/// Copies `bytes` to `offset`, or returns `None` if they do not fit there.
fn put(room: &mut [u8], offset: usize, bytes: &[u8]) -> Option<()> {
    room.get_mut(offset..offset.checked_add(bytes.len())?)?
        .copy_from_slice(bytes);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No test can have files this large, so this tries the sums alone.
    #[test]
    fn sums_that_overflow_are_noticed() {
        let last = usize::MAX - (ALIGNMENT - 1);
        assert_eq!(place(last, ALIGNMENT - 1), Some((last, usize::MAX)));
        assert_eq!(place(last, ALIGNMENT), None);
        assert_eq!(place(last + 1, 0), None);
        assert_eq!(place(usize::MAX, 0), None);
        assert_eq!(place(16, usize::MAX), None);
    }

    #[test]
    fn a_file_starts_at_the_next_multiple_of_4096() {
        for (end, start) in [(56, 4096), (4095, 4096), (4096, 4096), (4097, 8192)] {
            assert_eq!(place(end, 5), Some((start, start + 5)));
        }
    }
}
