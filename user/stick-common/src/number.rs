//! Converting numbers, without a cast that could cut something off, and showing them.

use core::fmt;

/// Converts a size to 64 bits. It always fits.
#[must_use]
pub fn wide(number: usize) -> u64 {
    u64::try_from(number).unwrap_or(u64::MAX)
}

/// Converts a number to a size in RAM. One that does not fit becomes the largest size, which no
/// buffer has.
#[must_use]
pub fn narrow(number: u64) -> usize {
    usize::try_from(number).unwrap_or(usize::MAX)
}

/// Reads a number of 16 bits with the lowest byte first.
#[must_use]
pub fn number_16(bytes: &[u8], start: usize) -> Option<u16> {
    let bytes = bytes.get(start..)?.first_chunk()?;
    Some(u16::from_le_bytes(*bytes))
}

/// Reads a number of 32 bits with the lowest byte first.
#[must_use]
pub fn number_32(bytes: &[u8], start: usize) -> Option<u32> {
    let bytes = bytes.get(start..)?.first_chunk()?;
    Some(u32::from_le_bytes(*bytes))
}

/// Shows a number with a `,` after each three digits, as in "14,900".
#[derive(Clone, Copy, Debug)]
pub struct Thousands(pub u64);

impl fmt::Display for Thousands {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut unit = 1_u64;
        while self.0.checked_div(unit).is_some_and(|rest| rest >= 1_000) {
            unit = unit.saturating_mul(1_000);
        }
        let mut is_first = true;
        while unit > 0 {
            let part = self.0.checked_div(unit).and_then(|n| n.checked_rem(1_000));
            let part = part.unwrap_or(0);
            if is_first {
                write!(formatter, "{part}")?;
            } else {
                write!(formatter, ",{part:03}")?;
            }
            is_first = false;
            unit = unit.checked_div(1_000).unwrap_or(0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn large_numbers_are_easy_to_read() {
        for (number, text) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1,000"),
            (14_900, "14,900"),
            (2_097_151, "2,097,151"),
        ] {
            assert_eq!(Thousands(number).to_string(), text);
        }
    }
}
