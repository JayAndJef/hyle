//! The bytes of one file in RAM.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem;

use crate::memory;

/// How many bytes a piece has. As many as a Page.
pub(crate) const PIECE: usize = 4096;

/// The memory of one piece.
type Piece = Box<[u8; PIECE]>;

/// A row of bytes in pieces, so that it grows without being copied.
///
/// - There are exactly as many pieces as the bytes need.
/// - Behind the last byte, the last piece has only zeros. So a gap is already full of them.
#[derive(Debug, Default)]
pub(crate) struct Bytes {
    /// The pieces.
    pieces: Vec<Piece>,
    /// How many bytes there are.
    size: usize,
}

/// Pieces of files that are gone. New ones are taken from here first.
///
/// The heap needs a step for each free block that lies before the one it gets back. For a file
/// of 125 MiB whose pieces lie apart, that took 3.6 s. This takes over all pieces of a file at
/// once.
#[derive(Debug, Default)]
pub(crate) struct Spare {
    /// The pieces of each file. None of them is empty.
    files: Vec<Vec<Piece>>,
}

impl Spare {
    /// Takes the pieces of a file, which is empty then.
    pub(crate) fn take_from(&mut self, bytes: &mut Bytes) {
        let Bytes { pieces, .. } = mem::take(bytes);
        // Without memory for the list, the heap gets them.
        if !pieces.is_empty() && self.files.try_reserve(1).is_ok() {
            self.files.push(pieces);
        }
    }

    /// Returns a piece full of zeros, or `None` if there is no memory for it.
    fn piece(&mut self) -> Option<Piece> {
        let Some(file) = self.files.last_mut() else {
            return new_piece();
        };
        let piece = file.pop();
        if file.is_empty() {
            self.files.pop();
        }
        let mut piece = piece?;
        piece.fill(0);
        Some(piece)
    }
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
    /// `room` pieces, and fewer if there is no memory for them. They come from `spare` first.
    ///
    /// Returns how many bytes it has taken. If that is 0, nothing has changed.
    pub(crate) fn write(
        &mut self,
        position: usize,
        bytes: &[u8],
        room: usize,
        spare: &mut Spare,
    ) -> usize {
        let old = self.pieces.len();
        let Some(end) = position.checked_add(bytes.len()) else {
            return 0;
        };
        if old.saturating_add(room) <= position / PIECE {
            return 0;
        }
        self.grow(end.div_ceil(PIECE), room, spare);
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

    /// Cuts bytes off at the end, or adds zeros there. That can take `room` more pieces, which come
    /// from `spare` first, and the others go there.
    ///
    /// Returns `false` if there is no room or no memory for all of it. Then nothing has changed.
    pub(crate) fn set_size(&mut self, size: usize, room: usize, spare: &mut Spare) -> bool {
        let old = self.pieces.len();
        let wanted = size.div_ceil(PIECE);
        self.grow(wanted, room, spare);
        if self.pieces.len() < wanted {
            self.pieces.truncate(old);
            return false;
        }
        if wanted < self.pieces.len() {
            let mut rest = Self {
                pieces: self.pieces.split_off(wanted),
                size: 0,
            };
            spare.take_from(&mut rest);
        }
        let used = size % PIECE;
        if size < self.size
            && used > 0
            && let Some(last) = self.pieces.last_mut()
        {
            last.get_mut(used..).unwrap_or_default().fill(0);
        }
        self.size = size;
        true
    }

    /// Adds pieces until there are `wanted`, or no more room.
    fn grow(&mut self, wanted: usize, room: usize, spare: &mut Spare) {
        let missing = wanted.saturating_sub(self.pieces.len()).min(room);
        if self.pieces.try_reserve(missing).is_err() {
            return;
        }
        for _ in 0..missing {
            let Some(piece) = spare.piece() else {
                return;
            };
            self.pieces.push(piece);
        }
    }
}

/// Gets a piece full of zeros from the heap, or `None` if there is no memory for it.
fn new_piece() -> Option<Piece> {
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

    use super::{Bytes, PIECE, Spare};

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
        let mut spare = Spare::default();
        assert_eq!(bytes.write(PIECE + 5, b"end", 2, &mut spare), 3);
        let mut expected = vec![0; PIECE + 5];
        expected.extend(b"end");
        assert_eq!(contents(&bytes), expected);
        assert_eq!(bytes.read(PIECE + 8, &mut [0; 4]), 0);
        assert_eq!(bytes.read(usize::MAX, &mut [0; 4]), 0);
    }

    #[test]
    fn what_is_cut_off_does_not_come_back() {
        let mut bytes = Bytes::default();
        let mut spare = Spare::default();
        assert_eq!(bytes.write(0, &[7; 2 * PIECE], 2, &mut spare), 2 * PIECE);
        assert!(bytes.set_size(5, 0, &mut spare));
        assert_eq!(contents(&bytes), [7; 5]);
        assert!(!bytes.set_size(2 * PIECE + 1, 1, &mut spare));
        assert_eq!(contents(&bytes), [7; 5]);
        // The piece that is added was in use before.
        assert!(bytes.set_size(2 * PIECE, 1, &mut spare));
        let mut expected = vec![0; 2 * PIECE];
        expected[..5].fill(7);
        assert_eq!(contents(&bytes), expected);
        assert!(bytes.set_size(0, 0, &mut spare));
        assert_eq!(contents(&bytes), []);
    }

    #[test]
    fn it_takes_what_fits() {
        let mut bytes = Bytes::default();
        let mut spare = Spare::default();
        assert_eq!(bytes.write(0, &[7; PIECE + 1], 0, &mut spare), 0);
        assert_eq!(bytes.write(10, &[7; 2 * PIECE], 1, &mut spare), PIECE - 10);
        // Without room, only what lies in the last piece.
        assert_eq!(bytes.write(PIECE - 1, b"ab", 0, &mut spare), 1);
        assert_eq!(bytes.write(PIECE, b"b", 0, &mut spare), 0);
        // The gap would fit, but not the byte behind it.
        assert_eq!(bytes.write(3 * PIECE, b"b", 2, &mut spare), 0);
        assert_eq!(contents(&bytes).len(), PIECE);
        assert_eq!(bytes.write(3 * PIECE - 1, b"bc", 2, &mut spare), 1);
        assert_eq!(contents(&bytes).len(), 3 * PIECE);
        assert_eq!(bytes.write(usize::MAX, b"b", 9, &mut spare), 0);
    }

    proptest! {
        /// It does the same as one long `Vec`.
        #[test]
        fn it_is_like_a_vec(
            steps in prop::collection::vec(
                (0..5 * PIECE, 0..2 * PIECE, 0..4_usize, any::<u8>(), prop::bool::weighted(0.1)),
                1..20,
            ),
        ) {
            let mut bytes = Bytes::default();
        let mut spare = Spare::default();
            let mut model = Vec::new();
            for (position, length, room, value, is_emptied) in steps {
                if is_emptied {
                    // What was in it must not come back.
                    spare.take_from(&mut bytes);
                    model.clear();
                }
                let new: Vec<u8> = (0..length).map(|at| value.wrapping_add(at as u8)).collect();
                let count = bytes.write(position, &new, room, &mut spare);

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
