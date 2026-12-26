//! Names and paths, and finding the entry of a folder that a name means.
//!
//! **The library compares names in its own way,** and takes the first entry that fits, also one
//! whose short name fits. [`find`] follows `docs/spec/stick.md` instead, and says whether the
//! library would take the same entry. So whoever gives the library a name asks here first.

use alloc::string::String;

use lamfat::{Dir, DirEntry, LossyOemCpConverter};
use protocol::files::{MAX_NAME, check_name};
use stick_common::Line;

use crate::storage::{Now, Stopped, Storage};

/// The file system on a stick.
pub(crate) type Fat<'v, L> = lamfat::FileSystem<Storage<'v, L>, Now<'v>, LossyOemCpConverter>;

/// One of its folders.
pub(crate) type Folder<'f, 'v, L> = Dir<'f, Storage<'v, L>, Now<'v>, LossyOemCpConverter>;

/// An entry of a folder.
pub(crate) type Entry<'f, 'v, L> = DirEntry<'f, Storage<'v, L>, Now<'v>, LossyOemCpConverter>;

/// An open file.
pub(crate) type File<'f, 'v, L> = lamfat::File<'f, Storage<'v, L>, Now<'v>, LossyOemCpConverter>;

/// An error of the library.
pub(crate) type FatError = lamfat::Error<Stopped>;

/// The most bytes in a path.
const MAX_PATH: usize = 4_096;

/// Returns a path of a request as text, or `None` if it breaks the rules: names with one `/`
/// between them, and neither `.` nor `..`. Whether such names can exist is another question.
pub(crate) fn check_path(bytes: &[u8]) -> Option<&str> {
    let path = str::from_utf8(bytes).ok()?;
    let is_name = |name: &str| !matches!(name, "" | "." | "..") && !name.contains('\0');
    let is_valid = path.len() <= MAX_PATH && (path.is_empty() || path.split('/').all(is_name));
    is_valid.then_some(path)
}

/// Returns whether FAT, the library and `files` all allow something new with this name.
pub(crate) fn is_allowed(name: &str) -> bool {
    let is_wrong = |character: char| {
        matches!(
            character,
            '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|' | '\0'..='\x1f' | '\x7f' | '\u{10000}'..
        )
    };
    // A character that FAT can store has 1 unit of UTF-16 and at least 1 byte. So 252 bytes are
    // never more than 255 units.
    name.len() <= MAX_NAME
        && check_name(name.as_bytes()).is_some()
        && !name.contains(is_wrong)
        && !name.ends_with(['.', ' '])
}

/// Returns the name of an entry, or `None` if nobody can see it, because its name is no text or
/// `files` does not allow it.
pub(crate) fn name_of<L: Line>(entry: &Entry<'_, '_, L>) -> Option<String> {
    let name = match entry.long_file_name_as_ucs2_units() {
        Some(units) => String::from_utf16(units).ok()?,
        None => entry.file_name(),
    };
    check_name(name.as_bytes())?;
    Some(name)
}

/// Returns whether this is one of the entries that a folder has for itself and for the one above.
pub(crate) fn is_dots<L: Line>(entry: &Entry<'_, '_, L>) -> bool {
    matches!(entry.short_file_name_as_bytes(), b"." | b"..")
}

/// Returns whether two names differ at most in the case of their letters, as the library sees it.
fn is_same(one: impl Iterator<Item = char>, other: &str) -> bool {
    let one = one.flat_map(char::to_uppercase);
    one.eq(other.chars().flat_map(char::to_uppercase))
}

/// Returns whether the library would take an entry for this name.
fn library_takes<L: Line>(entry: &Entry<'_, '_, L>, name: &str) -> bool {
    let long = entry.long_file_name_as_ucs2_units();
    let fits_long = long.is_some_and(|units| {
        // The library takes no name that is no text.
        let is_text = char::decode_utf16(units.iter().copied()).all(|unit| unit.is_ok());
        let letters = char::decode_utf16(units.iter().copied()).filter_map(Result::ok);
        is_text && is_same(letters, name)
    });
    fits_long || is_same(entry.short_file_name().chars(), name)
}

/// What a folder has for a name.
pub(crate) enum Match<'f, 'v, L: Line> {
    /// This entry.
    One(Found<'f, 'v, L>),
    /// Several that differ only in case, and none that is written like the name.
    Several,
    /// Nothing.
    Nothing {
        /// Whether the library finds something all the same: a short name next to a long one, or
        /// a name that nobody can see. Then it cannot make anything with this name.
        library_finds: bool,
    },
}

/// An entry that belongs to a name.
pub(crate) struct Found<'f, 'v, L: Line> {
    /// The entry.
    pub(crate) entry: Entry<'f, 'v, L>,
    /// Its name, as it is written on the stick.
    pub(crate) name: String,
    /// The place in the folder, which no other entry has.
    pub(crate) place: usize,
    /// All places at which the library would take an entry for this name: the first of them, and
    /// how many there are.
    first_taken: Option<usize>,
    /// How many there are.
    taken: usize,
}

impl<L: Line> Found<'_, '_, L> {
    /// Returns whether the library takes this entry too if it gets the name.
    pub(crate) fn is_taken(&self) -> bool {
        self.first_taken == Some(self.place)
    }

    /// Returns whether the library takes no other entry, not even after this one is gone.
    pub(crate) fn is_taken_alone(&self) -> bool {
        self.is_taken() && self.taken == 1
    }
}

/// Looks for the entry that a name means: the one that is written exactly like it, or else the only
/// one that differs in case.
///
/// # Errors
/// Those of the library.
pub(crate) fn find<'f, 'v, L: Line>(
    folder: &Folder<'f, 'v, L>,
    name: &str,
) -> Result<Match<'f, 'v, L>, FatError> {
    let mut best: Option<(Entry<'f, 'v, L>, String, usize)> = None;
    let mut is_exact = false;
    let mut fitting = 0_usize;
    let mut first_taken = None;
    let mut taken = 0_usize;
    for (place, entry) in folder.iter().enumerate() {
        let entry = entry?;
        if is_dots(&entry) {
            continue;
        }
        if library_takes(&entry, name) {
            first_taken.get_or_insert(place);
            taken = taken.saturating_add(1);
        }
        let Some(own) = name_of(&entry).filter(|own| is_same(own.chars(), name)) else {
            continue;
        };
        fitting = fitting.saturating_add(1);
        let is_written_so = own == name;
        // If a damaged folder has the same name twice, the first one counts.
        if best.is_none() || (is_written_so && !is_exact) {
            best = Some((entry, own, place));
        }
        is_exact |= is_written_so;
    }
    Ok(match best {
        Some((entry, name, place)) if is_exact || fitting == 1 => Match::One(Found {
            entry,
            name,
            place,
            first_taken,
            taken,
        }),
        Some(_) => Match::Several,
        None => Match::Nothing {
            library_finds: taken > 0,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_have_one_form() {
        for right in ["", "a", "a/b", "...", "a b/.c", "ä/ö", "a:b", "x."] {
            assert_eq!(check_path(right.as_bytes()), Some(right));
        }
        for wrong in ["/", "/a", "a/", "a//b", ".", "a/.", "..", "../a", "a\0"] {
            assert_eq!(check_path(wrong.as_bytes()), None, "{wrong}");
        }
        assert_eq!(check_path(b"\xff"), None);
        assert!(check_path(&[b'a'; 4_096]).is_some());
        assert!(check_path(&[b'a'; 4_097]).is_none());
    }

    #[test]
    fn some_names_cannot_be_made() {
        for right in [
            "a", ".a", "a b", " a", "ü.txt", "a+b;[c]", "\u{ffff}", "\u{80}",
        ] {
            assert!(is_allowed(right), "{right}");
        }
        assert!(is_allowed(&"a".repeat(252)));
        assert!(!is_allowed(&"a".repeat(253)));
        for wrong in [
            "",
            ".",
            "..",
            "a.",
            "a ",
            "a\"",
            "a*",
            "a/b",
            "a:b",
            "<",
            ">",
            "?",
            "\\",
            "|",
            "\x1f",
            "\x7f",
            "\n",
            "\0",
            "😀",
            "\u{10000}",
        ] {
            assert!(!is_allowed(wrong), "{wrong:?}");
        }
    }
}
