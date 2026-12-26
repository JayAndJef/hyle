//! Paths that lead through `/usb`.

use alloc::string::String;

use protocol::Error;
use protocol::files::{FULL, check_name};

use crate::place::{View, is_in, parts};
use crate::store::Number;

/// The folder with the files of the stick. It exists only while there is one.
pub(crate) const USB: &str = "/usb";

/// Its name in `/`.
pub(crate) const NAME: &str = "usb";

/// The bit that all numbers of files on a stick have.
const ON_STICK: u64 = 1 << 62;

/// Returns whether this is `/usb`, or lies in it.
pub(crate) fn is_usb(path: &str) -> bool {
    path == USB || is_in(path, USB)
}

/// Follows a path of a program with this view as text, if it leads through `/usb`. Returns
/// `None` if it does not.
///
/// The result has no `.` and no `..`. Nobody has looked yet whether it exists. It need not lie
/// in `/usb`, such as for `/usb/../home`.
///
/// # Errors
/// [`FULL`] if there is no memory for the text.
pub(crate) fn through_usb(view: &View, path: &str) -> Result<Option<String>, Error> {
    let start = view.start(path);
    let mut text = String::new();
    let length = start.len().saturating_add(path.len()).saturating_add(1);
    text.try_reserve_exact(length).map_err(|_| FULL)?;
    text.push_str(start);
    let mut is_through = is_usb(&text);
    for part in parts(path) {
        match part {
            "." => {}
            ".." => {
                // It stops at the top folder of the program.
                if text.len() > view.top().len() {
                    text.truncate(text.rfind('/').unwrap_or(0));
                }
            }
            name => {
                text.push('/');
                text.push_str(name);
            }
        }
        is_through |= text == USB;
    }
    Ok(is_through.then_some(text))
}

/// Returns the path on the stick of something in `/usb`. It has no `/` at its start.
pub(crate) fn inside(path: &str) -> &str {
    let path = path.strip_prefix(USB).unwrap_or_default();
    path.strip_prefix('/').unwrap_or_default()
}

/// Returns the path from the top of the tree on of something on the stick.
pub(crate) fn whole(inside: &str) -> String {
    let mut path = String::from(USB);
    if !inside.is_empty() {
        path.push('/');
        path.push_str(inside);
    }
    path
}

/// Returns the path on the stick of something in a folder there.
pub(crate) fn join(folder: &str, name: &str) -> String {
    let mut path = String::from(folder);
    if !path.is_empty() {
        path.push('/');
    }
    path.push_str(name);
    path
}

/// Splits a path on the stick into the folder and the name in it. The top has none.
pub(crate) fn split(inside: &str) -> Option<(&str, &str)> {
    if inside.is_empty() {
        return None;
    }
    Some(inside.rsplit_once('/').unwrap_or(("", inside)))
}

/// Returns whether two paths on a stick can lead to the same place: both are valid, and only the
/// case of the letters differs.
pub(crate) fn is_same(left: &str, right: &str) -> bool {
    let is_valid = |path: &str| {
        path.is_empty()
            || path
                .split('/')
                .all(|name| check_name(name.as_bytes()).is_some())
    };
    is_valid(left) && is_valid(right) && upper(left).eq(upper(right))
}

/// Returns the characters of a text in upper case.
fn upper(text: &str) -> impl Iterator<Item = char> {
    text.chars().flat_map(char::to_uppercase)
}

/// Computes the number of a file or folder from the number of the stick and the path as it is
/// written there.
///
/// This is FNV-1a with 64 bits, and a last step that spreads the difference of the last bytes
/// over all bits.
pub(crate) fn number_of(stick: u64, inside: &str) -> Number {
    let bytes = stick.to_le_bytes();
    let hash = bytes
        .iter()
        .chain(inside.as_bytes())
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    let hash = (hash ^ (hash >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd);
    let hash = hash ^ (hash >> 33);
    // Bit 63 belongs to the files in RAM.
    let number = (hash & ON_STICK.wrapping_sub(1)) | ON_STICK;
    Number::new(number).unwrap_or(Number::MIN)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::format;

    use protocol::files::Rights;

    use super::*;

    /// Returns where a path leads as text, for a program with these folders.
    fn text(top: &str, current: &str, path: &str) -> Option<String> {
        let view = View::new(top, current.into(), Rights::Read).unwrap();
        through_usb(&view, path).unwrap()
    }

    #[test]
    fn a_path_through_usb_is_followed_as_text() {
        for (current, path, whole) in [
            ("", "/usb", Some("/usb")),
            ("", "usb//./a/", Some("/usb/a")),
            ("/home", "../usb/a/../b", Some("/usb/b")),
            ("/home", "/usb/../bin", Some("/bin")),
            ("/home", "/usb/..", Some("")),
            ("/usb/a", ".", Some("/usb/a")),
            ("/usb/a", "../../../b", Some("/b")),
            // It begins in `/usb`, but does not lead through it.
            ("/usb/a", "/home", None),
            ("/home", "/usb2/a", None),
            ("/home", "/home/usb/a", None),
            ("/home", "usb", None),
            ("", "/USB", None),
        ] {
            assert_eq!(
                text("", current, path).as_deref(),
                whole,
                "{current} {path}"
            );
        }
    }

    #[test]
    fn a_path_does_not_leave_the_top_folder() {
        for (path, whole) in [
            ("..", "/usb/a"),
            ("../../c", "/usb/a/c"),
            ("/../../home", "/usb/a/home"),
            ("x/../../../../y/..", "/usb/a"),
        ] {
            assert_eq!(text("/usb/a", "/usb/a/b", path).as_deref(), Some(whole));
        }
        assert_eq!(text("/home", "/home", "/../usb"), None);
        assert_eq!(text("/usb", "/usb", "/../x").as_deref(), Some("/usb/x"));
    }

    #[test]
    fn only_the_case_can_differ() {
        assert!(is_same("", "") && is_same("a/\u{e4}B", "A/\u{c4}b"));
        for (left, right) in [
            ("a", ""),
            ("a", "b"),
            ("a", "a/"),
            ("a/", "a/"),
            ("a//b", "a//b"),
        ] {
            assert!(!is_same(left, right), "{left} {right}");
        }
        assert!(!is_same("..", "..") && !is_same("a:", "A:"));
    }

    #[test]
    fn numbers_are_different_and_have_bit_62() {
        let mut numbers = BTreeSet::new();
        for stick in 1..=20 {
            assert!(numbers.insert(number_of(stick, "")));
            for name in 0..2_000 {
                assert!(numbers.insert(number_of(stick, &format!("d/{name}"))));
            }
        }
        assert!(numbers.iter().all(|number| number.get() >> 62 == 1));
    }
}
