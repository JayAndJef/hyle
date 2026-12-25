//! The bytes of one file in RAM.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::memory;

/// How many bytes a piece has. As many as a Page.
pub(crate) const PIECE: usize = 4096;

/// A row of bytes in pieces, so that it grows without being copied.
///
/// - There are exactly as many pieces as the bytes need.
/// - Behind the last byte, the last piece has only zeros. So a gap is already full of them.
#[derive(Debug, Default)]
pub(crate) struct Bytes {
    /// The pieces.
    pieces: Vec<Box<[u8; PIECE]>>,
    /// How many bytes there are.
    size: usize,
}

impl Bytes {
    /// Returns how many bytes there are.
    pub(crate) const fn size(&self) -> usize {
        self.size
    }

    /// Returns how many pieces they take.
    pub(crate) const fn pieces(&self) -> usize {
        self.pieces.len()
    }

    /// Copies the bytes from `position` on, as many as there are and fit. Returns how many.
    pub(crate) fn read(&self, position: usize, bytes: &mut [u8]) -> usize {
        let count = bytes.len().min(self.size.saturating_sub(position));
        let mut rest = bytes.get_mut(..count).unwrap_or_default();
        let mut start = position % PIECE;
        for piece in self.pieces.iter().skip(position / PIECE) {
            let part = piece.get(start..).unwrap_or_default();
            let (now, later) = rest.split_at_mut(rest.len().min(part.len()));
            if now.is_empty() {
                break;
            }
            now.copy_from_slice(part.get(..now.len()).unwrap_or_default());
            (rest, start) = (later, 0);
        }
        count
    }

    /// Replaces the bytes from `position` on, and adds what goes beyond the end. It adds at most
    /// `room` pieces, and fewer if there is no memory for them.
    ///
    /// Returns how many bytes it has taken. If that is 0, nothing has changed.
    pub(crate) fn write(&mut self, position: usize, bytes: &[u8], room: usize) -> usize {
        let old = self.pieces.len();
        let Some(end) = position.checked_add(bytes.len()) else {
            return 0;
        };
        if old.saturating_add(room) <= position / PIECE {
            return 0;
        }
        self.grow(end.div_ceil(PIECE), room);
        let possible = self.pieces.len().saturating_mul(PIECE);
        let count = bytes.len().min(possible.saturating_sub(position));
        if count == 0 {
            self.pieces.truncate(old);
            return 0;
        }

        let mut rest = bytes.get(..count).unwrap_or_default();
        let mut start = position % PIECE;
        for piece in self.pieces.iter_mut().skip(position / PIECE) {
            let part = piece.get_mut(start..).unwrap_or_default();
            let (now, later) = rest.split_at(rest.len().min(part.len()));
            if now.is_empty() {
                break;
            }
            if let Some(part) = part.get_mut(..now.len()) {
                part.copy_from_slice(now);
            }
            (rest, start) = (later, 0);
        }
        self.size = self.size.max(position.saturating_add(count));
        count
    }

    /// Adds pieces until there are `wanted`, or no more room.
    fn grow(&mut self, wanted: usize, room: usize) {
        let missing = wanted.saturating_sub(self.pieces.len()).min(room);
        if self.pieces.try_reserve(missing).is_err() {
            return;
        }
        for _ in 0..missing {
            let Some(piece) = new_piece() else {
                return;
            };
            self.pieces.push(piece);
        }
    }
}

/// Returns a piece full of zeros, or `None` if there is no memory for it.
fn new_piece() -> Option<Box<[u8; PIECE]>> {
    memory::check().ok()?;
    // `Box::new` would end the program without memory.
    let mut piece = Vec::new();
    piece.try_reserve_exact(PIECE).ok()?;
    piece.resize(PIECE, 0);
    piece.into_boxed_slice().try_into().ok()
}

#[cfg(test)]
mod tests {
    use std::vec;
    use std::vec::Vec;

    use proptest::prelude::*;

    use super::{Bytes, PIECE};

    /// Returns all bytes, and checks what must always be true.
    fn contents(bytes: &Bytes) -> Vec<u8> {
        assert_eq!(bytes.pieces(), bytes.size().div_ceil(PIECE));
        let used = bytes.size() % PIECE;
        if used > 0 {
            let last = bytes.pieces.last().unwrap();
            assert!(last[used..].iter().all(|byte| *byte == 0));
        }
        let mut all = vec![1; bytes.size() + 1];
        assert_eq!(bytes.read(0, &mut all), bytes.size());
        assert_eq!(all.pop(), Some(1), "it writes more than it says");
        all
    }

    #[test]
    fn a_gap_is_full_of_zeros() {
        let mut bytes = Bytes::default();
        assert_eq!(bytes.write(PIECE + 5, b"end", 2), 3);
        let mut expected = vec![0; PIECE + 5];
        expected.extend(b"end");
        assert_eq!(contents(&bytes), expected);
        assert_eq!(bytes.read(PIECE + 8, &mut [0; 4]), 0);
        assert_eq!(bytes.read(usize::MAX, &mut [0; 4]), 0);
    }

    #[test]
    fn it_takes_what_fits() {
        let mut bytes = Bytes::default();
        assert_eq!(bytes.write(0, &[7; PIECE + 1], 0), 0);
        assert_eq!(bytes.write(10, &[7; 2 * PIECE], 1), PIECE - 10);
        // Without room, only what lies in the last piece.
        assert_eq!(bytes.write(PIECE - 1, b"ab", 0), 1);
        assert_eq!(bytes.write(PIECE, b"b", 0), 0);
        // The gap would fit, but not the byte behind it.
        assert_eq!(bytes.write(3 * PIECE, b"b", 2), 0);
        assert_eq!(contents(&bytes).len(), PIECE);
        assert_eq!(bytes.write(3 * PIECE - 1, b"bc", 2), 1);
        assert_eq!(contents(&bytes).len(), 3 * PIECE);
        assert_eq!(bytes.write(usize::MAX, b"b", 9), 0);
    }

    proptest! {
        /// It does the same as one long `Vec`.
        #[test]
        fn it_is_like_a_vec(
            steps in prop::collection::vec(
                (0..5 * PIECE, 0..2 * PIECE, 0..4_usize, any::<u8>()),
                1..20,
            ),
        ) {
            let mut bytes = Bytes::default();
            let mut model = Vec::new();
            for (position, length, room, value) in steps {
                let new: Vec<u8> = (0..length).map(|at| value.wrapping_add(at as u8)).collect();
                let count = bytes.write(position, &new, room);

                let possible = (model.len().div_ceil(PIECE) + room) * PIECE;
                prop_assert_eq!(count, length.min(possible.saturating_sub(position)));
                if count > 0 {
                    model.resize(model.len().max(position + count), 0);
                    model[position..position + count].copy_from_slice(&new[..count]);
                }
                prop_assert_eq!(&contents(&bytes), &model);

                let mut part = vec![0; length];
                let read = bytes.read(position, &mut part);
                let expected = model.get(position..).unwrap_or_default();
                prop_assert_eq!(&part[..read], &expected[..length.min(expected.len())]);
            }
        }
    }
}
