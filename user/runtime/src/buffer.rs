//! Memory that a client and a server share.

use core::arch::asm;
use core::ptr::NonNull;

/// The size of a Page in bytes.
const PAGE: usize = 4096;

/// Pages that another program can change at any time, also in the middle of a copy.
///
/// So it never gives out a reference to them. It only copies in and out, and what has been
/// copied out does not change any more. Check the copy, and not what is in the buffer.
///
/// # Examples
/// ```
/// use core::ptr::NonNull;
/// use runtime::buffer::{Buffer, OutsideBuffer};
///
/// #[repr(align(4096))]
/// struct Page([u8; 4096]);
///
/// let mut page = Page([0; 4096]);
/// // SAFETY: the Page exists for as long as the buffer, and is only used through it.
/// let buffer = unsafe { Buffer::new(NonNull::from(&mut page).cast(), 1) };
/// buffer.write(4090, b"Hyle!")?;
///
/// let mut copy = [0; 5];
/// buffer.read(4090, &mut copy)?;
/// assert_eq!(&copy, b"Hyle!");
///
/// // Two of these bytes would lie behind the buffer.
/// assert_eq!(buffer.read(4093, &mut copy), Err(OutsideBuffer));
/// # Ok::<(), OutsideBuffer>(())
/// ```
#[derive(Debug)]
pub struct Buffer {
    /// The first byte.
    start: NonNull<u8>,
    /// How many bytes there are.
    size: usize,
}

/// A place or a length is not inside the buffer. A server answers `InvalidArgument`, with the
/// word of the one that is wrong. If only both together are, that is the later word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutsideBuffer;

/// A number that the processor reads or writes in one step: `u8`, `u16`, `u32` and `u64`.
pub trait Word: Copy + sealed::Sealed {}

/// Keeps others from implementing [`Word`].
mod sealed {
    /// Has no functions.
    pub trait Sealed {}
}

impl sealed::Sealed for u8 {}
impl sealed::Sealed for u16 {}
impl sealed::Sealed for u32 {}
impl sealed::Sealed for u64 {}
impl Word for u8 {}
impl Word for u16 {}
impl Word for u32 {}
impl Word for u64 {}

impl Buffer {
    /// Describes `pages` Pages from `start` on.
    ///
    /// # Safety
    /// - The Pages must be mapped in this program so that it can read them, and also write to
    ///   them if anybody calls [`write`](Self::write), for as long as the value exists.
    /// - This program must use them only through values of this type.
    #[must_use]
    pub const unsafe fn new(start: NonNull<u8>, pages: usize) -> Self {
        // It does not overflow, because so many bytes are mapped.
        let size = pages.saturating_mul(PAGE);
        Self { start, size }
    }

    /// Returns a pointer to the first byte.
    pub(crate) const fn start(&self) -> NonNull<u8> {
        self.start
    }

    /// Returns how many bytes there are.
    #[must_use]
    pub const fn size(&self) -> usize {
        self.size
    }

    /// Fills `copy` with the bytes from `place` on.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if one of them does not exist. `copy` has not changed then.
    pub fn read(&self, place: u64, copy: &mut [u8]) -> Result<(), OutsideBuffer> {
        let from = self.find(place, copy.len())?;
        // SAFETY: `find` has checked that the buffer has so many bytes there. `copy` has as
        // many, and does not overlap, because no reference to the buffer exists.
        unsafe { copy_bytes(from, copy.as_mut_ptr(), copy.len()) };
        Ok(())
    }

    /// Copies `bytes` to the bytes from `place` on.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if one of them does not exist. The buffer has not changed then.
    pub fn write(&self, place: u64, bytes: &[u8]) -> Result<(), OutsideBuffer> {
        let to = self.find(place, bytes.len())?;
        // SAFETY: as in `read`.
        unsafe { copy_bytes(bytes.as_ptr(), to, bytes.len()) };
        Ok(())
    }

    /// Reads a number in one step.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if it is not inside the buffer, or if `place` is not a multiple of its
    /// size.
    pub(crate) fn read_word<W: Word>(&self, place: u64) -> Result<W, OutsideBuffer> {
        let from = self.find_word::<W>(place)?;
        // SAFETY: `find_word` has checked that the buffer has the number there, and that it lies
        // at a multiple of its size. Every value of these bytes is a number.
        Ok(unsafe { from.read_volatile() })
    }

    /// Writes a number in one step.
    ///
    /// # Errors
    /// As for [`read_word`](Self::read_word). The buffer has not changed then.
    pub(crate) fn write_word<W: Word>(&self, place: u64, word: W) -> Result<(), OutsideBuffer> {
        let to = self.find_word::<W>(place)?;
        // SAFETY: as in `read_word`.
        unsafe { to.write_volatile(word) };
        Ok(())
    }

    /// Returns the address of a number.
    ///
    /// # Errors
    /// As for [`read_word`](Self::read_word).
    fn find_word<W: Word>(&self, place: u64) -> Result<*mut W, OutsideBuffer> {
        let address = self.find(place, size_of::<W>())?.cast::<W>();
        if address.is_aligned() {
            Ok(address)
        } else {
            Err(OutsideBuffer)
        }
    }

    /// Returns the address of `place`.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if the buffer does not have `length` bytes there.
    fn find(&self, place: u64, length: usize) -> Result<*mut u8, OutsideBuffer> {
        let place = usize::try_from(place).map_err(|_| OutsideBuffer)?;
        match place.checked_add(length) {
            Some(end) if end <= self.size => Ok(self.start.as_ptr().wrapping_add(place)),
            _ => Err(OutsideBuffer),
        }
    }
}

/// Copies `count` bytes.
///
/// It is an instruction of its own, because Rust does not allow ordinary accesses to memory
/// that somebody else changes at the same time. The compiler could read a byte twice, for
/// example, and get two different values.
///
/// # Safety
/// Both places must have `count` bytes, and must not overlap.
unsafe fn copy_bytes(from: *const u8, to: *mut u8, count: usize) {
    // SAFETY: the caller promises that the memory is there. The direction flag is clear, as
    // Rust demands before every `asm!`.
    unsafe {
        asm!(
            "rep movsb",
            inout("rcx") count => _,
            inout("rsi") from => _,
            inout("rdi") to => _,
            options(nostack, preserves_flags),
        );
    }
}
