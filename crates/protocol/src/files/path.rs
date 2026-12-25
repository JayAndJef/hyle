//! Which names and paths are valid.

/// The most bytes in a name.
pub const MAX_NAME: usize = 252;

/// The most bytes in the path of a request.
pub const MAX_PATH: usize = 1_024;

/// The most bytes in a path from the top of the tree on, without `.` and `..`.
pub const MAX_FROM_TOP: usize = 4_096;

/// Returns the name of a file or folder as text, or `None` if it is not valid.
///
/// # Examples
/// ```
/// use protocol::files::check_name;
///
/// assert_eq!(check_name(b"a.txt"), Some("a.txt"));
/// for wrong in [&b""[..], b".", b"..", b"a/b", b"a\0", b"a:b", b"\xff"] {
///     assert_eq!(check_name(wrong), None);
/// }
/// ```
#[must_use]
pub fn check_name(bytes: &[u8]) -> Option<&str> {
    let name = str::from_utf8(bytes).ok()?;
    let is_valid = (1..=MAX_NAME).contains(&name.len())
        && !matches!(name, "." | "..")
        && !bytes.iter().any(|byte| matches!(byte, b'/' | b':' | 0));
    is_valid.then_some(name)
}

/// Returns a path as text, or `None` if it is not valid. Whether it leads anywhere is another
/// question.
///
/// # Examples
/// ```
/// use protocol::files::check_path;
///
/// for right in ["/", "a", "../a//b/", "./."] {
///     assert_eq!(check_path(right.as_bytes()), Some(right));
/// }
/// assert_eq!(check_path(b""), None);
/// assert_eq!(check_path(b"a\0b"), None);
/// // A name is too long.
/// assert_eq!(check_path(&[b'a'; 253]), None);
/// ```
#[must_use]
pub fn check_path(bytes: &[u8]) -> Option<&str> {
    let path = str::from_utf8(bytes).ok()?;
    let is_part =
        |part: &str| matches!(part, "" | "." | "..") || check_name(part.as_bytes()).is_some();
    let is_valid = (1..=MAX_PATH).contains(&path.len()) && path.split('/').all(is_part);
    is_valid.then_some(path)
}
