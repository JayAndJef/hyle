//! The RAM that the controller can use too.
//!
//! The driver gets it in pieces of 4 Pages, because it can have only 63 pieces, and never gives any
//! back. It names each Page by a number.

use alloc::vec::Vec;

use protocol::Failure;
use protocol::memory::Pages;
use runtime::root::{DevicePages, Root, RootCalls};

/// How many Pages a piece has.
pub(crate) const PIECE: u16 = 4;
/// The same as a type.
const PAGES: Pages = match Pages::new(4) {
    Some(pages) => pages,
    None => panic!("4 Pages are allowed"),
};
/// How many bytes a Page has.
pub(crate) const PAGE: u16 = 4_096;

/// One Page, by its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Frame(u16);

impl Frame {
    /// Returns the Page with this number. The first one is 0.
    pub(crate) const fn new(number: u16) -> Self {
        Self(number)
    }
}

/// All RAM of the controller.
///
/// The driver names only places that exist. So a read outside returns 0, and a write there does
/// nothing.
#[derive(Debug)]
pub(crate) struct Ram {
    /// The pieces, in the order in which the driver has got them.
    pieces: Vec<DevicePages>,
}

impl Ram {
    /// Gets at least so many Pages. They are full of zeros.
    ///
    /// # Errors
    /// Those of [`Root::device_pages`].
    pub(crate) fn new(root: &Root<impl RootCalls>, pages: u16) -> Result<Self, Failure> {
        let pieces = (0..pages.div_ceil(PIECE)).map(|_| root.device_pages(PAGES));
        let pieces = pieces.collect::<Result<_, _>>()?;
        Ok(Self { pieces })
    }

    /// Returns whether all of it lies below 4 GiB for the controller.
    pub(crate) fn is_low(&self) -> bool {
        let size = u64::from(PIECE) * u64::from(PAGE);
        let mut pieces = self.pieces.iter();
        pieces.all(|piece| piece.device().get().saturating_add(size) <= 1 << 32)
    }

    /// Returns the piece of a Page, and the place of a byte of the Page there.
    fn find(&self, frame: Frame, place: u16) -> Option<(&DevicePages, u64)> {
        let piece = self.pieces.get(usize::from(frame.0 / PIECE))?;
        let start = u64::from(frame.0 % PIECE) * u64::from(PAGE);
        Some((piece, start + u64::from(place)))
    }

    /// Returns the address of a byte for the controller.
    pub(crate) fn address(&self, frame: Frame, place: u16) -> u64 {
        let found = self.find(frame, place);
        found.map_or(0, |(piece, place)| piece.device().get() + place)
    }

    /// Reads 32 bits in one step. `place` is a multiple of 4.
    pub(crate) fn read(&self, frame: Frame, place: u16) -> u32 {
        let word = self
            .find(frame, place)
            .and_then(|(piece, place)| piece.read_word(place).ok());
        word.unwrap_or_default()
    }

    /// Writes 32 bits in one step. `place` is a multiple of 4.
    pub(crate) fn write(&self, frame: Frame, place: u16, value: u32) {
        if let Some((piece, place)) = self.find(frame, place) {
            // Every place exists.
            let _ = piece.write_word(place, value);
        }
    }

    /// Writes several times 32 bits, one behind the other.
    pub(crate) fn write_all(&self, frame: Frame, place: u16, values: &[u32]) {
        for (place, value) in (place..PAGE).step_by(4).zip(values) {
            self.write(frame, place, *value);
        }
    }

    /// Writes 64 bits, as two halves.
    pub(crate) fn write_long(&self, frame: Frame, place: u16, value: u64) {
        self.write_all(frame, place, &halves(value));
    }

    /// Fills `count` times 32 bits with zeros.
    pub(crate) fn clear(&self, frame: Frame, place: u16, count: usize) {
        for place in (place..PAGE).step_by(4).take(count) {
            self.write(frame, place, 0);
        }
    }

    /// Returns the address of a byte for the controller, and how many of the `most` bytes from
    /// there on an entry can name. `place` counts from the start of `first` on, over several Pages.
    ///
    /// The Pages of a piece lie one behind the other, and the pieces do not. And no entry may cross
    /// a multiple of 64 KiB (section 6.4.1 of xHCI 1.2).
    pub(crate) fn run(&self, first: Frame, place: u32, most: u32) -> (u64, u32) {
        /// How many bytes a piece has.
        const PIECE_SIZE: u32 = PIECE as u32 * PAGE as u32;
        let place = u32::from(first.0) * u32::from(PAGE) + place;
        let in_piece = place % PIECE_SIZE;
        let piece = self.pieces.get((place / PIECE_SIZE) as usize);
        let address = piece.map_or(0, |piece| piece.device().get() + u64::from(in_piece));
        let [low, high, ..] = address.to_le_bytes();
        let to_border = 0x1_0000 - u32::from(u16::from_le_bytes([low, high]));
        (address, most.min(PIECE_SIZE - in_piece).min(to_border))
    }

    /// Returns the Page of a byte and its place there. `place` counts from the start of `first` on.
    fn page_of(first: Frame, place: usize) -> Option<(Frame, u16)> {
        let number = u16::try_from(place / usize::from(PAGE)).ok()?;
        let place = u16::try_from(place % usize::from(PAGE)).ok()?;
        Some((Frame(first.0.checked_add(number)?), place))
    }

    /// Copies bytes in. All of them lie in one Page. `place` counts from the start of `first` on.
    pub(crate) fn fill(&self, first: Frame, place: usize, bytes: &[u8]) {
        let page = Self::page_of(first, place);
        if let Some((piece, place)) = page.and_then(|(frame, place)| self.find(frame, place)) {
            // Every place exists.
            let _ = piece.write(place, bytes);
        }
    }

    /// Copies bytes out. All of them lie in one Page. `place` counts from the start of `first` on.
    pub(crate) fn take(&self, first: Frame, place: usize, bytes: &mut [u8]) {
        if let Some((frame, place)) = Self::page_of(first, place) {
            self.copy(frame, place, bytes);
        }
    }

    /// Copies bytes out.
    pub(crate) fn copy(&self, frame: Frame, place: u16, bytes: &mut [u8]) {
        if let Some((piece, place)) = self.find(frame, place) {
            // Every place exists.
            let _ = piece.read(place, bytes);
        }
    }

    /// Keeps the order of what comes before and after, for the controller too.
    pub(crate) fn keep_order(&self) {
        if let Some(piece) = self.pieces.first() {
            piece.keep_order();
        }
    }
}

/// Returns the lower and the higher 32 bits.
pub(crate) const fn halves(value: u64) -> [u32; 2] {
    let [a, b, c, d, e, f, g, h] = value.to_le_bytes();
    [
        u32::from_le_bytes([a, b, c, d]),
        u32::from_le_bytes([e, f, g, h]),
    ]
}

/// Puts the lower and the higher 32 bits together.
pub(crate) const fn long(low: u32, high: u32) -> u64 {
    let [a, b, c, d] = low.to_le_bytes();
    let [e, f, g, h] = high.to_le_bytes();
    u64::from_le_bytes([a, b, c, d, e, f, g, h])
}

#[cfg(test)]
mod tests {
    use super::{halves, long};

    #[test]
    fn an_address_above_4_gib_has_two_halves() {
        assert_eq!(halves(0x12_3456_7890), [0x3456_7890, 0x12]);
        assert_eq!(long(0x3456_7890, 0x12), 0x12_3456_7890);
        assert_eq!(halves(0xffff_f000), [0xffff_f000, 0]);
    }
}
