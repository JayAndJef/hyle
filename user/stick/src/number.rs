//! Converting numbers, without a cast that could cut something off.

/// Converts a size to 64 bits. It always fits.
pub(crate) fn wide(number: usize) -> u64 {
    u64::try_from(number).unwrap_or(u64::MAX)
}

/// Converts a number to a size in RAM. One that does not fit becomes the largest size, which no
/// buffer has.
pub(crate) fn narrow(number: u64) -> usize {
    usize::try_from(number).unwrap_or(usize::MAX)
}

/// Reads a number of 16 bits with the lowest byte first.
pub(crate) fn number_16(bytes: &[u8], start: usize) -> Option<u16> {
    let bytes = bytes.get(start..)?.first_chunk()?;
    Some(u16::from_le_bytes(*bytes))
}

/// Reads a number of 32 bits with the lowest byte first.
pub(crate) fn number_32(bytes: &[u8], start: usize) -> Option<u32> {
    let bytes = bytes.get(start..)?.first_chunk()?;
    Some(u32::from_le_bytes(*bytes))
}
