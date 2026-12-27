//! The bytes that are in one pipe.

use protocol::pipes::PIPE_SIZE;
use runtime::buffer::OutsideBuffer;
use runtime::root::Mapping;

/// How many bytes are copied at a time. They go over the stack, because neither the buffer of a
/// client nor a [`Mapping`] gives out a reference.
const PIECE: usize = 4_096;

/// A ring of [`PIPE_SIZE`] bytes. The first byte can be anywhere, and after the last place comes
/// the first one.
///
/// Copying and counting are two steps, for reading and for writing. In between, the server
/// answers the client. If nobody gets the answer, the server leaves out the second step, and
/// nothing has changed.
#[derive(Debug)]
pub(crate) struct Bytes {
    /// Where they are.
    pages: Mapping,
    /// The place of the byte that is read next, below [`PIPE_SIZE`].
    first: usize,
    /// How many there are, at most [`PIPE_SIZE`].
    count: usize,
}

impl Bytes {
    /// Starts empty. The memory must have [`PIPE_SIZE`] bytes.
    pub(crate) const fn new(pages: Mapping) -> Self {
        Self {
            pages,
            first: 0,
            count: 0,
        }
    }

    /// Returns the memory, to give it back.
    pub(crate) fn into_pages(self) -> Mapping {
        self.pages
    }

    /// Returns whether there are none.
    pub(crate) const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Returns whether there is no room for another one.
    pub(crate) const fn is_full(&self) -> bool {
        self.count >= PIPE_SIZE
    }

    /// Returns how many more fit.
    pub(crate) const fn room(&self) -> usize {
        PIPE_SIZE.saturating_sub(self.count)
    }

    /// Copies the first bytes to the start of a buffer, at most `most` of them. Returns how many.
    /// They stay here until [`remove`](Self::remove).
    ///
    /// # Errors
    /// [`OutsideBuffer`] if the buffer has fewer than `most` bytes.
    pub(crate) fn copy_out(&self, to: &Mapping, most: usize) -> Result<usize, OutsideBuffer> {
        let count = most.min(self.count);
        copy(self.first, count, |place, done, piece| {
            self.pages.read(place, piece)?;
            to.write(done, piece)
        })?;
        Ok(count)
    }

    /// Takes the first bytes away. There must be so many.
    pub(crate) fn remove(&mut self, count: usize) {
        self.first = self.first.saturating_add(count) % PIPE_SIZE;
        self.count = self.count.saturating_sub(count);
    }

    /// Copies bytes from the start of a buffer behind the last one here, at most `most` and as
    /// many as there is room for. Returns how many. They count only after [`add`](Self::add).
    ///
    /// # Errors
    /// [`OutsideBuffer`] if the buffer has fewer than `most` bytes.
    pub(crate) fn copy_in(&self, from: &Mapping, most: usize) -> Result<usize, OutsideBuffer> {
        let count = most.min(self.room());
        let end = self.first.saturating_add(self.count) % PIPE_SIZE;
        copy(end, count, |place, done, piece| {
            from.read(done, piece)?;
            self.pages.write(place, piece)
        })?;
        Ok(count)
    }

    /// Counts bytes that [`copy_in`](Self::copy_in) has put here.
    pub(crate) fn add(&mut self, count: usize) {
        self.count = self.count.saturating_add(count).min(PIPE_SIZE);
    }
}

/// Splits `count` bytes of the ring, from the place `first` on, into pieces that do not go over
/// its end. For each one, `each` gets its place in the ring, how many bytes came before it, and
/// memory for a copy.
fn copy(
    first: usize,
    count: usize,
    mut each: impl FnMut(u64, u64, &mut [u8]) -> Result<(), OutsideBuffer>,
) -> Result<(), OutsideBuffer> {
    let mut piece = [0; PIECE];
    let mut done = 0;
    while done < count {
        let place = first.saturating_add(done) % PIPE_SIZE;
        let length = PIECE.min(count - done).min(PIPE_SIZE - place);
        let piece = piece.get_mut(..length).ok_or(OutsideBuffer)?;
        each(in_64_bits(place), in_64_bits(done), piece)?;
        done += length;
    }
    Ok(())
}

/// Converts a size. It has 64 bits already.
pub(crate) fn in_64_bits(size: usize) -> u64 {
    u64::try_from(size).unwrap_or(u64::MAX)
}
