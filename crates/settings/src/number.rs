//! Reading a number.

/// Reads a decimal number, or one that starts with `0x`. There can be no sign and no space.
pub(crate) fn number(text: &str) -> Option<u64> {
    match text.strip_prefix("0x") {
        Some(digits) => with_radix(digits, 16),
        None => with_radix(text, 10),
    }
}

/// Reads a number that has only digits.
pub(crate) fn with_radix(digits: &str, radix: u32) -> Option<u64> {
    // `from_str_radix` would allow a `+`. It refuses an empty text itself.
    let is_plain = digits.chars().all(|digit| digit.is_digit(radix));
    is_plain
        .then(|| u64::from_str_radix(digits, radix).ok())
        .flatten()
}
