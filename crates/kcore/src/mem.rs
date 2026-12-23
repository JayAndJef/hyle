//! The only way to reach RAM that holds kernel objects.
//!
//! Every access is checked against the range of the [`Window`]. An access
//! outside it is a kernel bug, so the kernel stops there.

use core::mem::MaybeUninit;
use core::slice;

use crate::addr::PhysAddr;

/// A range of RAM and where it can be reached.
///
/// In the kernel that is its own mapping of the RAM that nothing else uses: not
/// the kernel's code, stack and page tables. In a test it is a buffer.
#[derive(Debug)]
pub struct Window {
    /// Where the first byte can be reached.
    base: *mut u8,
    /// The physical address of the first byte.
    start: PhysAddr,
    /// How many bytes the range has.
    len: u64,
}

impl Window {
    /// How many bytes [`Window::retire`] marks at once: the size of the smallest
    /// object.
    const RETIRED: usize = 64;

    /// Describes `len` bytes of RAM from the physical address `start` on, which
    /// can be reached through `base`.
    ///
    /// # Safety
    /// `base` must be valid for reads and writes of `len` bytes for as long as
    /// the window exists, and those bytes must be used only through it. All of
    /// them must be initialised.
    ///
    /// `base` and `start` should be multiples of 64. Otherwise the first access
    /// to a slot stops the kernel, but nothing undefined happens.
    #[must_use]
    pub const unsafe fn new(base: *mut u8, start: PhysAddr, len: u64) -> Self {
        Self { base, start, len }
    }

    /// Returns the address of the first byte and the number of bytes.
    pub(crate) const fn range(&self) -> (PhysAddr, u64) {
        (self.start, self.len)
    }

    /// Reports whether `len` bytes from `start` on are all inside the window.
    pub(crate) const fn contains(&self, start: PhysAddr, len: u64) -> bool {
        let (first, size) = self.range();
        match start.raw().checked_sub(first.raw()) {
            Some(offset) => offset <= size && len <= size.saturating_sub(offset),
            None => false,
        }
    }

    /// Returns where `len` bytes from `start` on can be reached. Stops the kernel
    /// if they are not all inside the window.
    fn locate(&self, start: PhysAddr, len: u64) -> *mut u8 {
        assert!(
            self.contains(start, len),
            "{len} bytes at {start:?} are not inside the window"
        );
        // `contains` checked that `start` is not below the window.
        let offset = usize::try_from(start.raw().saturating_sub(self.start.raw()));
        assert!(offset.is_ok(), "{start:?} does not fit in a pointer");
        self.base.wrapping_add(offset.unwrap_or(0))
    }

    /// Returns where the 8 bytes at `at` can be reached. Stops the kernel if
    /// they are outside the window or `at` is not a multiple of 8.
    fn locate_word(&self, at: PhysAddr) -> *mut u64 {
        let word = self.locate(at, 8).cast::<u64>();
        assert!(word.is_aligned(), "{at:?} is not a multiple of 8");
        word
    }

    /// Reads one byte.
    pub(crate) fn read_byte(&self, at: PhysAddr) -> u8 {
        let byte = self.locate(at, 1);
        // SAFETY: `locate` checked that the byte is inside the range that the
        // caller of `new` promised to be readable.
        unsafe { byte.read() }
    }

    /// Writes one byte.
    pub(crate) fn write_byte(&mut self, at: PhysAddr, value: u8) {
        let byte = self.locate(at, 1);
        // SAFETY: `locate` checked that the byte is inside the range that the
        // caller of `new` promised to be writable and used by nobody else.
        unsafe { byte.write(value) }
    }

    /// Reads the 8 bytes at a multiple of 8.
    pub(crate) fn read_word(&self, at: PhysAddr) -> u64 {
        let word = self.locate_word(at);
        // SAFETY: `locate_word` checked that the bytes are aligned and inside
        // the range that the caller of `new` promised to be readable.
        unsafe { word.read() }
    }

    /// Writes the 8 bytes at a multiple of 8.
    pub(crate) fn write_word(&mut self, at: PhysAddr, value: u64) {
        let word = self.locate_word(at);
        // SAFETY: `locate_word` checked that the bytes are aligned and inside
        // the range that the caller of `new` promised to be writable and used by
        // nobody else.
        unsafe { word.write(value) }
    }

    /// Lends the `len` bytes at `start` for reading.
    fn bytes(&self, start: PhysAddr, len: usize) -> &[u8] {
        // A `usize` has at most 64 bits, so the length never saturates.
        let bytes = self.locate(start, u64::try_from(len).unwrap_or(u64::MAX));
        // SAFETY: `locate` checked that the bytes are inside the range given to
        // `new`. Nothing writes to them while the slice exists, because every
        // write needs `&mut self`.
        unsafe { slice::from_raw_parts(bytes, len) }
    }

    /// Fills `target` with the bytes from `start` on.
    pub(crate) fn read_bytes(&self, start: PhysAddr, target: &mut [u8]) {
        target.copy_from_slice(self.bytes(start, target.len()));
    }

    /// Writes all of `source` to the bytes from `start` on.
    pub(crate) fn write_bytes(&mut self, start: PhysAddr, source: &[u8]) {
        let len = source.len();
        // A `usize` has at most 64 bits, so the length never saturates.
        let target = self.locate(start, u64::try_from(len).unwrap_or(u64::MAX));
        // SAFETY: `locate` checked that the target is inside the range given to
        // `new`. `source` lies elsewhere, because that range is used only
        // through this window, which is borrowed mutably here.
        unsafe { target.copy_from_nonoverlapping(source.as_ptr(), len) }
    }

    /// Sets `len` bytes to zero.
    pub(crate) fn clear(&mut self, start: PhysAddr, len: u64) {
        let target = self.locate(start, len);
        let len = usize::try_from(len);
        assert!(len.is_ok(), "the length does not fit in a pointer");
        // SAFETY: `locate` checked that the bytes are inside the range that the
        // caller of `new` promised to be writable and used by nobody else.
        unsafe { target.write_bytes(0, len.unwrap_or(0)) }
    }

    /// Reports whether `len` bytes are all zero.
    pub(crate) fn is_zero(&self, start: PhysAddr, len: u64) -> bool {
        /// What each part of the range is compared with. Comparing whole blocks
        /// is much quicker than single bytes, above all under Miri.
        static ZEROS: [u8; 4096] = [0; 4096];
        let len = usize::try_from(len);
        assert!(len.is_ok(), "the length does not fit in a pointer");
        for part in self.bytes(start, len.unwrap_or(0)).chunks(ZEROS.len()) {
            if ZEROS.get(..part.len()) != Some(part) {
                return false;
            }
        }
        true
    }

    /// Marks the RAM of a finished object as dead, so that a later use of it
    /// shows up in tests.
    ///
    /// Under Miri the bytes become uninitialised, and Miri reports any read of
    /// them. In other debug builds the first 64 bytes become `0xa5`, which is not
    /// a valid slot. In release builds nothing happens.
    ///
    /// Never call this for an Untyped, whose RAM can hold live objects, or for
    /// device memory.
    pub(crate) fn retire(&mut self, start: PhysAddr, len: u64) {
        if cfg!(miri) {
            let mut done: u64 = 0;
            while done < len {
                let at = PhysAddr::new(start.raw().saturating_add(done));
                let part = self
                    .locate(at, 64)
                    .cast::<MaybeUninit<[u8; Self::RETIRED]>>();
                // SAFETY: `locate` checked that the bytes are inside the range
                // given to `new`, and an array of bytes needs no alignment. No
                // capability names the object any more, so nothing reads the
                // bytes before a reset clears them.
                unsafe { part.write(MaybeUninit::uninit()) }
                done = done.saturating_add(64);
            }
        } else if cfg!(debug_assertions) {
            let part = self.locate(start, 64);
            // SAFETY: `locate` checked that the 64 bytes are inside the range
            // that the caller of `new` promised to be writable and used by
            // nobody else.
            unsafe { part.write_bytes(0xa5, Self::RETIRED) }
        }
    }
}

/// Makes windows for the unit tests of this crate.
#[cfg(test)]
pub(crate) mod testing {
    extern crate std;

    use std::vec;

    use super::*;

    /// A block of RAM the size of a Page.
    #[derive(Clone, Copy)]
    #[repr(C, align(4096))]
    struct Block([u8; 4096]);

    /// Runs `test` with a window of `blocks` times 4,096 bytes at the physical
    /// address `start`. Every byte is 0xee, because RAM is not clear at boot.
    pub(crate) fn with_window(start: u64, blocks: usize, test: impl FnOnce(Window)) {
        let mut ram = vec![Block([0xee; 4096]); blocks];
        let len = u64::try_from(blocks).unwrap() * 4096;
        // SAFETY: `ram` is aligned, initialised, has `len` bytes, and is not
        // used again until `test` has consumed the window.
        let window = unsafe { Window::new(ram.as_mut_ptr().cast(), PhysAddr::new(start), len) };
        test(window);
    }
}

/// Makes windows for the proofs of this crate.
#[cfg(kani)]
pub(crate) mod proving {
    use super::*;

    /// A block of 256 bytes, aligned like a slot.
    #[repr(C, align(64))]
    pub(crate) struct Ram(pub [u64; 32]);

    /// Returns a window onto `ram` at the physical address `start`. Drop it before
    /// using `ram` again.
    pub(crate) fn window(ram: &mut Ram, start: PhysAddr) -> Window {
        // SAFETY: the block is initialised and 256 bytes long. The proofs reach
        // it only through the window while that exists.
        unsafe { Window::new(ram.0.as_mut_ptr().cast(), start, 256) }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::with_window;
    use super::*;

    const START: PhysAddr = PhysAddr::new(0x10_0000);

    #[test]
    #[cfg_attr(miri, ignore = "Miri makes the bytes unreadable instead")]
    #[cfg_attr(not(debug_assertions), ignore = "release builds mark nothing")]
    fn a_dead_object_is_marked_and_its_neighbours_are_not() {
        with_window(START.raw(), 1, |mut mem| {
            let object = PhysAddr::new(START.raw() + 64);
            mem.clear(START, 4096);
            mem.retire(object, 64);
            assert_eq!(mem.read_byte(object), 0xa5);
            assert_eq!(mem.read_byte(PhysAddr::new(object.raw() + 63)), 0xa5);
            assert!(mem.is_zero(START, 64));
            assert!(mem.is_zero(PhysAddr::new(object.raw() + 64), 64));
        });
    }

    #[test]
    fn clear_and_is_zero_respect_their_ends() {
        with_window(START.raw(), 3, |mut mem| {
            let from = PhysAddr::new(START.raw() + 1);
            mem.clear(from, 8000);
            assert!(mem.is_zero(from, 8000));
            assert!(!mem.is_zero(START, 2));
            assert!(!mem.is_zero(from, 8001));
            assert!(mem.is_zero(START, 0));
        });
    }

    #[test]
    fn the_last_word_is_inside() {
        with_window(START.raw(), 1, |mut mem| {
            let last = PhysAddr::new(START.raw() + 4088);
            mem.write_word(last, 7);
            assert_eq!(mem.read_word(last), 7);
        });
    }

    #[test]
    #[should_panic(expected = "not inside the window")]
    fn a_range_that_crosses_the_end_is_refused() {
        with_window(START.raw(), 1, |mem| {
            let mut bytes = [0; 2];
            mem.read_bytes(PhysAddr::new(START.raw() + 4095), &mut bytes);
        });
    }

    #[test]
    #[should_panic(expected = "not inside the window")]
    fn an_address_below_the_window_is_refused() {
        with_window(START.raw(), 1, |mem| {
            mem.read_byte(PhysAddr::new(START.raw() - 1));
        });
    }

    #[test]
    #[should_panic(expected = "not a multiple of 8")]
    fn an_unaligned_word_is_refused() {
        with_window(START.raw(), 1, |mem| {
            mem.read_word(PhysAddr::new(START.raw() + 4));
        });
    }
}
