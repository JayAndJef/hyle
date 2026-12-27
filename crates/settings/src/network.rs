//! The setting `network`, which belongs to no program.

use crate::lines::read;

/// The name of the setting.
pub(crate) const NAME: &str = "network";

/// Reads a value.
pub(crate) fn value(text: &str) -> Option<bool> {
    match text {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// Returns whether Hyle may use a network card, as `network` in `system.conf` says.
/// [`system()`](crate::system()) reports its mistakes.
///
/// As for other settings, the last line with a right value counts, and `yes` is built in.
///
/// # Examples
/// ```
/// use settings::uses_network;
///
/// assert!(uses_network(b""));
/// assert!(!uses_network(b"network = no"));
/// assert!(!uses_network(b"network = no\nnetwork = maybe"));
/// ```
#[must_use]
pub fn uses_network(file: &[u8]) -> bool {
    let mut is_used = true;
    let each = |_, name, text| {
        if name == NAME {
            is_used = value(text).unwrap_or(is_used);
        }
        Ok(())
    };
    read(file, &mut |_| {}, each);
    is_used
}
