//! What the server does wrong once, for the test of the whole system.

use protocol::disk::{BLOCK_SIZE, MAX_BLOCKS};
use runtime::root::Mapping;

use crate::driver::{Memory, PIECES, Tag};

/// Something wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mischief {
    /// It crashes while the disk works on a command.
    Crash,
    /// It tells the disk to write to an address that does not belong to it.
    WrongAddress,
}

/// Addresses that the root program has not given to the server. If nothing limits the device, this
/// can be the RAM of anybody.
pub(crate) const WRONG: Memory = Memory {
    pieces: [0x0060_0000; PIECES],
};

/// The texts that ask for it.
const TEXTS: [(&[u8], Mischief); 2] = [
    (b"crash the driver of the disk", Mischief::Crash),
    (b"send the disk to a wrong address", Mischief::WrongAddress),
];

/// Returns what a text in the blocks asks for that a client writes from this place.
pub(crate) fn asked_for(buffer: &Mapping, place: Tag, count: u64) -> Option<Mischief> {
    let first = u64::try_from(place).ok()?.checked_mul(MAX_BLOCKS)?;
    let mut block = [0; 4_096];
    (0..count).find_map(|number| {
        // `count` is not more than what fits into a place.
        buffer
            .read((first + number) * BLOCK_SIZE, &mut block)
            .ok()?;
        let has = |text: &[u8]| block.windows(text.len()).any(|part| part == text);
        let asked = TEXTS.iter().find(|(text, _)| has(text));
        asked.map(|(_, mischief)| *mischief)
    })
}
