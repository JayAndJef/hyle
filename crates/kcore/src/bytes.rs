//! Reading numbers from files and tables that can contain anything. A number that is
//! not completely there is `None`, and no address needs to be aligned.

/// Returns the `N` bytes at `offset`, or `None` if they are not all there.
pub(crate) fn bytes_at<const N: usize>(from: &[u8], offset: usize) -> Option<[u8; N]> {
    let bytes = from.get(offset..offset.checked_add(N)?)?;
    <[u8; N]>::try_from(bytes).ok()
}

/// Reads a number of 2 bytes, lowest byte first.
pub(crate) fn u16_at(from: &[u8], offset: usize) -> Option<u16> {
    bytes_at(from, offset).map(u16::from_le_bytes)
}

/// Reads a number of 4 bytes, lowest byte first.
pub(crate) fn u32_at(from: &[u8], offset: usize) -> Option<u32> {
    bytes_at(from, offset).map(u32::from_le_bytes)
}

/// Reads a number of 8 bytes, lowest byte first.
pub(crate) fn u64_at(from: &[u8], offset: usize) -> Option<u64> {
    bytes_at(from, offset).map(u64::from_le_bytes)
}
