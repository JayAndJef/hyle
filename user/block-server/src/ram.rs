//! The RAM for the device: 16 Pages for each place in the buffer.
//!
//! **No buffer of a client is here.** Those are ordinary shared memory. If the device wrote there
//! directly, a disk that comes too late would write into the memory of a program that has ended
//! long ago. So the server copies, and uses this RAM for nothing else until it ends.

use protocol::Failure;
use protocol::disk::{BLOCK_SIZE, MAX_BLOCKS};
use protocol::memory::Pages;
use runtime::buffer::OutsideBuffer;
use runtime::root::{DevicePages, Mapping, Root, RootCalls};

use crate::driver::{Memory, PIECE_BLOCKS, PIECES, PLACES_HERE};

/// How many Pages a piece has.
const PIECE: Pages = match Pages::new(PIECE_BLOCKS) {
    Some(pages) => pages,
    None => panic!("a piece has 4 Pages"),
};

/// The RAM of one place. A piece is missing until the server has got it.
type Place = [Option<DevicePages>; PIECES];

/// The RAM of all places.
#[derive(Debug, Default)]
pub(crate) struct Ram {
    /// The places, by their numbers.
    places: [Place; PLACES_HERE],
}

impl Ram {
    /// Gets everything for one place that is missing. Most clients do not need all of them.
    ///
    /// If something is refused, the rest stays here for the next time: the root program does not
    /// use such Pages again for anybody else, so giving them back would waste them.
    ///
    /// # Errors
    /// Those of [`Root::device_pages`].
    pub(crate) fn complete(
        &mut self,
        root: &Root<impl RootCalls>,
        place: usize,
    ) -> Result<Memory, Failure> {
        for piece in self.places.get_mut(place).into_iter().flatten() {
            if piece.is_none() {
                *piece = Some(root.device_pages(PIECE)?);
            }
        }
        self.memory(place).ok_or(Failure::Malformed)
    }

    /// Returns where the device finds a place. `None` if it is not complete.
    fn memory(&self, place: usize) -> Option<Memory> {
        let mut pieces = [0; PIECES];
        for (address, piece) in pieces.iter_mut().zip(self.places.get(place)?) {
            *address = piece.as_ref()?.device().get();
        }
        Some(Memory { pieces })
    }

    /// Copies the first `count` blocks of a place out of the buffer of a client.
    ///
    /// # Errors
    /// None in practice: the server has checked the numbers.
    pub(crate) fn take_in(
        &self,
        buffer: &Mapping,
        place: usize,
        count: u64,
    ) -> Result<(), OutsideBuffer> {
        let mut block = [0; 4_096];
        for number in 0..count {
            let (piece, inside) = self.find(place, number)?;
            buffer.read(start(place)? + number * BLOCK_SIZE, &mut block)?;
            piece.write(inside, &block)?;
        }
        Ok(())
    }

    /// Copies the first `count` blocks of a place into the buffer of a client.
    ///
    /// # Errors
    /// None in practice.
    pub(crate) fn hand_out(
        &self,
        buffer: &Mapping,
        place: usize,
        count: u64,
    ) -> Result<(), OutsideBuffer> {
        let mut block = [0; 4_096];
        for number in 0..count {
            let (piece, inside) = self.find(place, number)?;
            piece.read(inside, &mut block)?;
            buffer.write(start(place)? + number * BLOCK_SIZE, &block)?;
        }
        Ok(())
    }

    /// Returns the piece with this block of a place, and where the block begins there.
    fn find(&self, place: usize, number: u64) -> Result<(&DevicePages, u64), OutsideBuffer> {
        let index = usize::try_from(number / PIECE_BLOCKS).map_err(|_| OutsideBuffer)?;
        let piece = self.places.get(place).and_then(|place| place.get(index));
        let piece = piece.and_then(Option::as_ref).ok_or(OutsideBuffer)?;
        Ok((piece, number % PIECE_BLOCKS * BLOCK_SIZE))
    }
}

/// Returns where a place begins in the buffer of a client.
fn start(place: usize) -> Result<u64, OutsideBuffer> {
    let place = u64::try_from(place).map_err(|_| OutsideBuffer)?;
    Ok(place * MAX_BLOCKS * BLOCK_SIZE)
}
