//! Paths that lead through `/usb`.

use alloc::string::String;

use protocol::files::check_name;

use crate::place::is_in;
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

    use super::*;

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
