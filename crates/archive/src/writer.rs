//! Writing an archive.

use crate::{ALIGNMENT, Contents, ENTRY, FORMAT, HEADER, MAX_FILES};
use crate::{Misplaced, Names, end_of_entries, is_name};

/// Why files cannot be written as an archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// There are more than [`MAX_FILES`] files.
    TooManyFiles,
    /// A name does not have 1 to [`MAX_NAME`](crate::MAX_NAME) characters from
    /// `!` to `~`, has a `:`, or has a part that is empty, `.` or `..`.
    Name,
    /// Two files have the same name.
    SameName,
    /// A name is that of a folder in which another file lies.
    Folder,
    /// The target of a link does not have 1 to [`MAX_TARGET`](crate::MAX_TARGET) bytes, or has
    /// the byte 0.
    Target,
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
pub fn size<'a>(files: &[(&'a str, impl Copy + Into<Contents<'a>>)]) -> Result<usize, WriteError> {
    if files.len() > MAX_FILES {
        return Err(WriteError::TooManyFiles);
    }
    if !files.iter().all(|(name, _)| is_name(name)) {
        return Err(WriteError::Name);
    }
    let mut names = Names::NONE;
    let mut count: usize = 0;
    let mut end = end_of_names(files).ok_or(WriteError::TooLarge)?;
    for (name, contents) in in_order(files) {
        // They come in the right order.
        names.add(name).map_err(|misplaced| match misplaced {
            Misplaced::Folder => WriteError::Folder,
            Misplaced::Same | Misplaced::Order => WriteError::SameName,
        })?;
        if !contents.is_valid() {
            return Err(WriteError::Target);
        }
        count = count.saturating_add(1);
        (_, end) = place(end, contents.bytes().len()).ok_or(WriteError::TooLarge)?;
    }
    // `in_order` has only one of those with the same name.
    if count == files.len() {
        Ok(end)
    } else {
        Err(WriteError::SameName)
    }
}

/// Writes the archive with these names and contents into `room`, as close together as the
/// format allows. They can come in any order. The contents are bytes, or [`Contents`] if there
/// are links.
///
/// `room` must have exactly the size that [`size`] returns, because a reader
/// refuses an archive with bytes left over. What it held before does not matter.
///
/// # Errors
/// Then nothing has been written.
/// - [`WriteError::WrongRoom`] if `room` has another size.
/// - All others if the format does not allow these files.
pub fn write<'a>(
    files: &[(&'a str, impl Copy + Into<Contents<'a>>)],
    room: &mut [u8],
) -> Result<(), WriteError> {
    if room.len() != size(files)? {
        return Err(WriteError::WrongRoom);
    }
    // Everything fits now.
    put_all(files, room).ok_or(WriteError::WrongRoom)
}

/// Writes the archive. Returns `None` if something does not fit.
fn put_all<'a>(files: &[(&'a str, impl Copy + Into<Contents<'a>>)], room: &mut [u8]) -> Option<()> {
    room.fill(0);
    let mut name_at = end_of_entries(files.len())?;
    let mut end = end_of_names(files)?;
    put(room, 0, &FORMAT.to_le_bytes())?;
    put(room, 8, &number(files.len())?)?;
    put(room, 16, &number(end.checked_sub(name_at)?)?)?;
    let entries = (HEADER..).step_by(ENTRY);
    for (entry, (name, contents)) in entries.zip(in_order(files)) {
        let bytes = contents.bytes();
        let start;
        (start, end) = place(end, bytes.len())?;
        put(room, entry, &number(start)?)?;
        put(room, entry.checked_add(8)?, &number(bytes.len())?)?;
        let name_size = u32::try_from(name.len()).ok()?;
        put(room, entry.checked_add(16)?, &name_size.to_le_bytes())?;
        put(room, entry.checked_add(20)?, &contents.kind().to_le_bytes())?;
        put(room, name_at, name.as_bytes())?;
        name_at = name_at.checked_add(name.len())?;
        put(room, start, bytes)?;
    }
    Some(())
}

/// Returns the files in the order of their names. If several have the same name, only one of
/// them comes.
///
/// It searches all of them for each one. For the largest archive, that is 16 million names, and
/// it happens only when an image is built.
fn in_order<'f, 'a: 'f>(
    files: &'f [(&'a str, impl Copy + Into<Contents<'a>>)],
) -> impl Iterator<Item = (&'a str, Contents<'a>)> + 'f {
    let after = |last: &str| {
        let later = files.iter().filter(move |(name, _)| *name > last);
        later.min_by_key(|(name, _)| *name)
    };
    // No name is empty.
    core::iter::successors(after(""), move |(last, _)| after(last))
        .map(|(name, contents)| (*name, (*contents).into()))
}

/// Returns where the names of these files end.
fn end_of_names<'a>(files: &[(&'a str, impl Copy + Into<Contents<'a>>)]) -> Option<usize> {
    let mut lengths = files.iter().map(|(name, _)| name.len());
    lengths.try_fold(end_of_entries(files.len())?, usize::checked_add)
}

/// Returns a size as the format stores it.
fn number(size: usize) -> Option<[u8; 8]> {
    Some(u64::try_from(size).ok()?.to_le_bytes())
}

/// Returns where a file of `length` bytes starts and ends if everything before it
/// ends at `end`. Returns `None` if that does not fit into a `usize`.
fn place(end: usize, length: usize) -> Option<(usize, usize)> {
    let start = end.checked_next_multiple_of(ALIGNMENT)?;
    Some((start, start.checked_add(length)?))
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
