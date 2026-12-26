//! The only way to reach RAM that holds kernel objects.
//!
//! Every access is checked against the blocks of the [`Window`]. An access
//! outside them is a kernel bug, so the kernel stops there.

use core::mem::MaybeUninit;
use core::slice;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::addr::PhysAddr;
use crate::cap::Reader;

/// One block of RAM and where it can be reached.
#[derive(Clone, Copy, Debug)]
struct MappedBlock {
    /// Where the first byte can be reached.
    base: *mut u8,
    /// The physical address of the first byte.
    start: PhysAddr,
    /// How many bytes the block has.
    len: u64,
}

impl MappedBlock {
    /// A block without bytes, for places that are not in use.
    const NONE: Self = Self {
        base: core::ptr::null_mut(),
        start: PhysAddr::new(0),
        len: 0,
    };

    /// Returns how far `start` is from the first byte, if `len` bytes from there
    /// on are all inside the block.
    const fn offset_of(self, start: PhysAddr, len: u64) -> Option<u64> {
        match start.raw().checked_sub(self.start.raw()) {
            Some(offset) if offset <= self.len && len <= self.len.saturating_sub(offset) => {
                Some(offset)
            }
            _ => None,
        }
    }

    /// Reports whether the block shares a byte with `len` bytes from `start` on.
    const fn overlaps(self, start: PhysAddr, len: u64) -> bool {
        // The block that starts first must end before the other one starts.
        // Comparing distances avoids an end that does not fit in 64 bits.
        match start.raw().checked_sub(self.start.raw()) {
            Some(distance) => distance < self.len && len > 0,
            None => self.start.raw().saturating_sub(start.raw()) < len && self.len > 0,
        }
    }
}

/// Up to [`Window::MAX_BLOCKS`] blocks of RAM and where they can be reached.
///
/// In the kernel that is its own mapping of the free RAM and of everything taken
/// from it. In a test it is a buffer.
///
/// Every access searches the blocks in order, the largest first. On most
/// computers one block has most of the RAM and so most of the objects, and an
/// access to one of these needs to look at no other block.
#[derive(Debug)]
pub struct Window {
    /// The blocks, largest first, followed by places that are not in use. Of
    /// equally large blocks, the one that was added first comes first.
    blocks: [MappedBlock; Self::MAX_BLOCKS],
    /// How many places are in use. It is at least 1, because [`Window::new`]
    /// describes a block and nothing removes one.
    count: usize,
    /// Whether [`Window::write_back`] does something, because an IOMMU does not look into the
    /// processor's caches.
    writes_back: bool,
}

impl Window {
    /// The most blocks a window can cover.
    pub const MAX_BLOCKS: usize = 16;

    /// How many bytes [`Window::retire`] marks at once: the size of the smallest
    /// object.
    const RETIRED: usize = 64;

    /// How many bytes a part of the processor's caches has. The `kernel` crate checks that at
    /// boot before it uses an IOMMU that needs [`Window::write_back`].
    pub const CACHE_LINE: u64 = 64;

    /// Describes `len` bytes of RAM from the physical address `start` on, which
    /// can be reached through `base`. [`Window::add`] adds more blocks.
    ///
    /// # Safety
    /// 1. For as long as the window exists, `base` must be valid for reads and
    ///    writes of `len` bytes, and all of them must be initialised.
    /// 2. While a function of the window runs, nothing else may access the bytes
    ///    that this function reads or writes, except as point 5 allows. A slice
    ///    passed to the function must therefore not overlap them.
    /// 3. No reference to a byte of the window may be used both before and after
    ///    a function that writes to that byte.
    /// 4. Between calls, nothing else may change the root, an object of the core,
    ///    or the RAM of an Untyped. There are two exceptions: the contents of a
    ///    Page, and what point 5 allows.
    /// 5. The processor may use the entries of a PageTable or AddressSpace, which
    ///    are its first 4,096 bytes, at any time, also while a function of the
    ///    window runs. It may read them, and set the bits that
    ///    [`TableFormat::set_by_processor`](crate::machine::TableFormat::set_by_processor)
    ///    names. It can do so shortly after the entry was cleared, too. Every such
    ///    access must be atomic.
    ///    This also holds for a table that is finished, but only until
    ///    [`Core::take_flush`](crate::ops::Core::take_flush) has returned `true`:
    ///    the processor must have forgotten the table before the next call.
    ///    The IOMMUs may read the entries of a PageTable or DeviceSpace in the same way.
    ///    They change none, and must have forgotten a finished table when the kernel has
    ///    done what [`Core::take_iommu_work`](crate::ops::Core::take_iommu_work) returned.
    ///
    /// Other data may lie in the same block, such as the kernel's own page tables.
    /// The core reads and writes only the bytes that point 4 lists.
    ///
    /// `base` and `start` should be multiples of 64. Otherwise the first access
    /// to a slot stops the kernel, but nothing undefined happens.
    #[must_use]
    pub const unsafe fn new(base: *mut u8, start: PhysAddr, len: u64) -> Self {
        let mut blocks = [MappedBlock::NONE; Self::MAX_BLOCKS];
        blocks[0] = MappedBlock { base, start, len };
        Self {
            blocks,
            count: 1,
            writes_back: false,
        }
    }

    /// Adds another block. Returns `false` and changes nothing if there are
    /// already [`Window::MAX_BLOCKS`], or if it overlaps one of them.
    ///
    /// Two blocks stay separate even if one starts where the other ends. No
    /// access and no object can lie partly in both.
    ///
    /// The order in which blocks are added does not matter for an access: the
    /// window keeps them sorted. So the number of a block, as in
    /// [`Window::block_range`], can change here.
    ///
    /// # Safety
    /// As for [`Window::new`].
    #[must_use]
    pub unsafe fn add(&mut self, base: *mut u8, start: PhysAddr, len: u64) -> bool {
        if !self.is_apart_from(start, len) {
            return false;
        }
        let Some(end) = self.blocks.get_mut(self.count) else {
            return false;
        };
        *end = MappedBlock { base, start, len };
        // The new block moves forward past every smaller one.
        let mut place = self.count;
        while let Some(before) = place.checked_sub(1)
            && let Some(other) = self.block(before)
            && other.len < len
        {
            self.blocks.swap(before, place);
            place = before;
        }
        self.count = self.count.saturating_add(1);
        true
    }

    /// Returns block number `index`, or `None` after the last one.
    fn block(&self, index: usize) -> Option<MappedBlock> {
        if index < self.count {
            self.blocks.get(index).copied()
        } else {
            None
        }
    }

    /// Returns the address of the first byte of block number `index` and its
    /// number of bytes, or `None` after the last block. The blocks come by size,
    /// largest first, and not by address.
    pub fn block_range(&self, index: usize) -> Option<(PhysAddr, u64)> {
        let block = self.block(index)?;
        Some((block.start, block.len))
    }

    /// Returns where `len` bytes from `start` on can be reached, or `None` if
    /// they are not all inside one block.
    fn find(&self, start: PhysAddr, len: u64) -> Option<*mut u8> {
        let mut index = 0;
        while let Some(block) = self.block(index) {
            if let Some(offset) = block.offset_of(start, len) {
                let offset = usize::try_from(offset);
                assert!(offset.is_ok(), "{start:?} does not fit in a pointer");
                return Some(block.base.wrapping_add(offset.unwrap_or(0)));
            }
            index = index.saturating_add(1);
        }
        None
    }

    /// Reports whether `len` bytes from `start` on are all inside one block.
    pub(crate) fn contains(&self, start: PhysAddr, len: u64) -> bool {
        self.find(start, len).is_some()
    }

    /// Reports whether none of `len` bytes from `start` on is inside a block.
    pub(crate) fn is_apart_from(&self, start: PhysAddr, len: u64) -> bool {
        let mut index = 0;
        while let Some(block) = self.block(index) {
            if block.overlaps(start, len) {
                return false;
            }
            index = index.saturating_add(1);
        }
        true
    }

    /// Returns where `len` bytes from `start` on can be reached. Stops the kernel
    /// if they are not all inside one block.
    fn locate(&self, start: PhysAddr, len: u64) -> *mut u8 {
        let found = self.find(start, len);
        assert!(
            found.is_some(),
            "{len} bytes at {start:?} are not inside the window"
        );
        // The assertion also runs in release builds, so this is never null.
        found.unwrap_or(core::ptr::null_mut())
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
        // SAFETY: `locate` checked that the byte is inside a block, which
        // the caller of `new` or `add` promised to be readable.
        unsafe { byte.read() }
    }

    /// Writes one byte.
    pub(crate) fn write_byte(&mut self, at: PhysAddr, value: u8) {
        let byte = self.locate(at, 1);
        #[cfg(any(test, feature = "events"))]
        self.note(events::Event::Write(at, 1));
        // SAFETY: `locate` checked that the byte is inside a block, which
        // the caller of `new` or `add` promised to be writable. Nothing else
        // accesses the byte meanwhile (point 2 of that promise).
        unsafe { byte.write(value) }
    }

    /// Reads the 8 bytes at a multiple of 8.
    pub(crate) fn read_word(&self, at: PhysAddr) -> u64 {
        let word = self.locate_word(at);
        // SAFETY: `locate_word` checked that the bytes are aligned and inside
        // a block, which the caller of `new` or `add` promised to be readable.
        unsafe { word.read() }
    }

    /// Writes the 8 bytes at a multiple of 8.
    pub(crate) fn write_word(&mut self, at: PhysAddr, value: u64) {
        let word = self.locate_word(at);
        #[cfg(any(test, feature = "events"))]
        self.note(events::Event::Write(at, 8));
        // SAFETY: `locate_word` checked that the bytes are aligned and inside
        // a block, which the caller of `new` or `add` promised to be writable.
        // Nothing else accesses them meanwhile (point 2 of that promise).
        unsafe { word.write(value) }
    }

    /// Reads an entry of a PageTable or AddressSpace. The processor may set bits
    /// in it at the same moment, so nothing else may be used for entries.
    pub(crate) fn read_entry(&self, at: PhysAddr) -> u64 {
        let word = self.locate_word(at);
        // SAFETY: `locate_word` checked that the bytes are aligned and inside a
        // block, which the caller of `new` or `add` promised to be readable and
        // writable. Only the processor accesses them meanwhile, and only with
        // atomic accesses (point 5 of that promise).
        let entry = unsafe { AtomicU64::from_ptr(word) };
        // Only the value of this one entry matters, not what else is visible.
        entry.load(Ordering::Relaxed)
    }

    /// Says that an IOMMU reads its tables past the processor's caches. From now on, every
    /// entry for it is written back to RAM.
    pub(crate) const fn start_writing_back(&mut self) {
        self.writes_back = true;
    }

    /// Writes an entry of a table that this reader uses. For an IOMMU, also does
    /// [`Window::write_back`].
    pub(crate) fn write_entry_for(&mut self, reader: Reader, at: PhysAddr, value: u64) {
        self.write_entry(at, value);
        if reader == Reader::Iommu {
            self.write_back(at, 8);
        }
    }

    /// Writes an entry of a PageTable or AddressSpace that only the processor reads. See
    /// [`Window::read_entry`].
    pub(crate) fn write_entry(&mut self, at: PhysAddr, value: u64) {
        let word = self.locate_word(at);
        // SAFETY: as in `read_entry`.
        let entry = unsafe { AtomicU64::from_ptr(word) };
        // Whoever reads the entry must also find what was written before into
        // the table that it leads to.
        entry.store(value, Ordering::Release);
        #[cfg(any(test, feature = "events"))]
        self.note(events::Event::Entry(at, value));
    }

    /// Writes `len` bytes from the processor's caches back to RAM, if an IOMMU reads its
    /// tables there. Otherwise does nothing.
    ///
    /// They are in RAM before anything that is written afterwards gets there.
    pub(crate) fn write_back(&mut self, start: PhysAddr, len: u64) {
        if !self.writes_back {
            return;
        }
        let end = start.raw().saturating_add(len);
        let mut at = start.raw() & !Self::CACHE_LINE.saturating_sub(1);
        while at < end {
            let line = PhysAddr::new(at);
            write_back_line(self.locate(line, Self::CACHE_LINE));
            // Always, so that a test finds one that is not needed.
            #[cfg(any(test, feature = "events"))]
            events::note(events::Event::Line(line));
            at = at.saturating_add(Self::CACHE_LINE);
        }
    }

    /// Notes for the tests what matters for an IOMMU that does not look into the caches.
    #[cfg(any(test, feature = "events"))]
    fn note(&self, event: events::Event) {
        if self.writes_back {
            events::note(event);
        }
    }

    /// Lends the `len` bytes at `start` for reading. The slice must not leave this
    /// module, because between calls others may change the contents of a Page.
    ///
    /// The bytes must not be entries of a table: the processor may change those
    /// while the slice exists.
    fn bytes(&self, start: PhysAddr, len: usize) -> &[u8] {
        // A `usize` has at most 64 bits, so the length never saturates.
        let bytes = self.locate(start, u64::try_from(len).unwrap_or(u64::MAX));
        // SAFETY: `locate` checked that the bytes are inside a block, which
        // the caller of `new` or `add` promised to be initialised. The slice
        // exists only while a function of the window runs. Until that returns,
        // nothing else writes to the bytes (point 2 of that promise), and the
        // window itself does not either, because every write needs `&mut self`.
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
        #[cfg(any(test, feature = "events"))]
        self.note(events::Event::Write(
            start,
            u64::try_from(len).unwrap_or(u64::MAX),
        ));
        // SAFETY: `locate` checked that the target is inside a block, which
        // the caller of `new` or `add` promised to be writable. That caller also
        // promised that `source` does not overlap it (point 2).
        unsafe { target.copy_from_nonoverlapping(source.as_ptr(), len) }
    }

    /// Sets `len` bytes to zero. They must not be entries that the processor may
    /// still use.
    pub(crate) fn clear(&mut self, start: PhysAddr, len: u64) {
        #[cfg(any(test, feature = "events"))]
        self.note(events::Event::Write(start, len));
        let target = self.locate(start, len);
        let len = usize::try_from(len);
        assert!(len.is_ok(), "the length does not fit in a pointer");
        // SAFETY: `locate` checked that the bytes are inside a block, which
        // the caller of `new` or `add` promised to be writable. Nothing else
        // accesses them meanwhile (point 2 of that promise).
        unsafe { target.write_bytes(0, len.unwrap_or(0)) }
    }

    /// Reports whether `len` bytes are all zero. They must not be entries of a
    /// table.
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
    /// Never call this for an Untyped, whose RAM can hold live objects, for device
    /// memory, or for entries of a table, which the processor may still use.
    pub(crate) fn retire(&mut self, start: PhysAddr, len: u64) {
        if cfg!(miri) {
            let mut done: u64 = 0;
            while done < len {
                let at = PhysAddr::new(start.raw().saturating_add(done));
                let part = self
                    .locate(at, 64)
                    .cast::<MaybeUninit<[u8; Self::RETIRED]>>();
                // SAFETY: `locate` checked that the bytes are inside a block,
                // which the caller of `new` or `add` promised to be writable,
                // and an array of bytes needs no alignment. No capability names
                // the object any more, so nothing reads the bytes before a reset
                // clears them.
                unsafe { part.write(MaybeUninit::uninit()) }
                done = done.saturating_add(64);
            }
        } else if cfg!(debug_assertions) {
            let part = self.locate(start, 64);
            // SAFETY: `locate` checked that the 64 bytes are inside a block,
            // which the caller of `new` or `add` promised to be writable.
            // Nothing else accesses them meanwhile (point 2 of that promise).
            unsafe { part.write_bytes(0xa5, Self::RETIRED) }
        }
    }
}

/// Returns `index` if it is less than `count`, and otherwise 0. For a number from a program that
/// chooses a place in a table with `count` places, after it has been checked.
///
/// The processor can guess that a check succeeds, and work ahead with a number that is too
/// large. What it then reads behind the end of the table leaves traces in the caches. There is
/// no jump here, so there is nothing to guess. It is written in assembly, because the compiler
/// knows what the check has found, and would remove the same steps in Rust.
#[cfg_attr(
    any(miri, kani, not(target_arch = "x86_64")),
    expect(clippy::missing_const_for_fn, reason = "it is assembly elsewhere")
)]
pub(crate) fn limit(index: u64, count: u64) -> u64 {
    // Miri and Kani know no guesses, and no assembly.
    #[cfg(all(target_arch = "x86_64", not(miri), not(kani)))]
    {
        let limited;
        // SAFETY: the instructions change only the two registers and the flags. The first one
        // sets the carry flag if `index` is less than `count`. The second one then gives a
        // number of ones only, and otherwise 0.
        unsafe {
            core::arch::asm!(
                "cmp {index}, {count}",
                "sbb {mask}, {mask}",
                "and {index}, {mask}",
                index = inlateout(reg) index => limited,
                count = in(reg) count,
                mask = out(reg) _,
                options(pure, nomem, nostack),
            );
        };
        limited
    }
    #[cfg(any(miri, kani, not(target_arch = "x86_64")))]
    if index < count { index } else { 0 }
}

/// Writes the part of the processor's caches that contains this byte back to RAM.
///
/// The instruction for it is ordered with all writes, also with later ones (Intel's manual
/// for programmers, "CLFLUSH"). So the kernel needs no fence between two entries.
#[cfg_attr(
    any(miri, kani, not(target_arch = "x86_64")),
    expect(clippy::missing_const_for_fn, reason = "it does nothing here")
)]
fn write_back_line(line: *mut u8) {
    // Miri and Kani know no caches.
    #[cfg(all(target_arch = "x86_64", not(miri), not(kani)))]
    // SAFETY: `locate` checked that the byte is inside a block, which the caller of `new` or
    // `add` promised to be readable. The instruction changes no value.
    unsafe {
        core::arch::asm!("clflush [{}]", in(reg) line, options(nostack, preserves_flags));
    };
    #[cfg(any(miri, kani, not(target_arch = "x86_64")))]
    let _ = line;
}

/// Lets tests see which writes an IOMMU that reads past the processor's caches can find, and
/// in which order. The feature `events` is for the tests of this crate only.
#[cfg(any(test, feature = "events"))]
pub mod events {
    extern crate std;

    use std::cell::RefCell;
    use std::vec::Vec;

    use crate::addr::PhysAddr;

    /// Something that matters for such an IOMMU.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Event {
        /// So many bytes from there on got new values.
        Write(PhysAddr, u64),
        /// An entry of a table got this value.
        Entry(PhysAddr, u64),
        /// 64 bytes were written back to RAM.
        Line(PhysAddr),
    }

    std::thread_local! {
        /// What has happened in this test since the last [`take`].
        static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    }

    /// Notes what a window does.
    pub(super) fn note(event: Event) {
        EVENTS.with_borrow_mut(|events| events.push(event));
    }

    /// Returns what has happened in this thread since the last time, the oldest first. The
    /// writes are only there if an IOMMU reads its tables past the caches.
    #[must_use]
    pub fn take() -> Vec<Event> {
        EVENTS.take()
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

    /// Runs `test` with a window of several blocks. For each, `layout` has the
    /// physical address and the number of times 4,096 bytes. Every byte is 0xee.
    pub(crate) fn with_blocks(layout: &[(u64, usize)], test: impl FnOnce(Window)) {
        let mut buffers: vec::Vec<_> = layout
            .iter()
            .map(|(_, blocks)| vec![Block([0xee; 4096]); *blocks])
            .collect();
        let mut window: Option<Window> = None;
        for ((start, blocks), ram) in layout.iter().zip(&mut buffers) {
            let base = ram.as_mut_ptr().cast();
            let start = PhysAddr::new(*start);
            let len = u64::try_from(*blocks).unwrap() * 4096;
            if let Some(window) = &mut window {
                // SAFETY: each buffer is aligned, initialised, has `len` bytes,
                // and is not used again until `test` has consumed the window.
                assert!(unsafe { window.add(base, start, len) });
            } else {
                // SAFETY: as above.
                window = Some(unsafe { Window::new(base, start, len) });
            }
        }
        test(window.unwrap());
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use super::testing::{with_blocks, with_window};
    use super::*;

    const START: PhysAddr = PhysAddr::new(0x10_0000);

    #[test]
    fn a_limited_number_stays_or_becomes_0() {
        for count in [1, 2, 177, 1 << 32, 1 << 63, u64::MAX] {
            for index in [0, 1, count / 2, count - 1] {
                assert_eq!(
                    limit(index, count),
                    index.min(count - 1),
                    "{index} of {count}"
                );
            }
            for index in [count, count.saturating_add(1), u64::MAX] {
                assert_eq!(limit(index, count), 0, "{index} of {count}");
            }
        }
        assert_eq!(limit(0, 0), 0);
        assert_eq!(limit(5, 0), 0);
    }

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
    fn an_entry_is_an_ordinary_word_in_ram() {
        with_window(START.raw(), 1, |mut mem| {
            mem.write_entry(START, 0x0123_4567_89ab_cdef);
            assert_eq!(mem.read_word(START), 0x0123_4567_89ab_cdef);
            assert_eq!(mem.read_entry(START), 0x0123_4567_89ab_cdef);
            let next = PhysAddr::new(START.raw() + 8);
            assert_eq!(mem.read_entry(next), 0xeeee_eeee_eeee_eeee);
        });
    }

    #[test]
    #[should_panic(expected = "not a multiple of 8")]
    fn an_unaligned_entry_is_refused() {
        with_window(START.raw(), 1, |mem| {
            mem.read_entry(PhysAddr::new(START.raw() + 4));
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

    /// Adds a block to a window. The test must not access anything in it.
    fn add_unused(mem: &mut Window, start: u64, len: u64) -> bool {
        // SAFETY: the tests that call this only look at the result, so the window
        // never uses the pointer.
        unsafe { mem.add(core::ptr::null_mut(), PhysAddr::new(start), len) }
    }

    #[test]
    fn each_block_leads_to_its_own_bytes() {
        // The second block is below the first one, and the third directly after.
        let layout = [(0x10_0000, 2), (0x4000, 1), (0x10_2000, 1)];
        with_blocks(&layout, |mut mem| {
            for (value, (start, blocks)) in (1..).zip(layout) {
                let last = start + 4096 * u64::try_from(blocks).unwrap() - 8;
                mem.write_word(PhysAddr::new(start), value);
                mem.write_word(PhysAddr::new(last), value + 10);
            }
            for (value, (start, blocks)) in (1..).zip(layout) {
                let last = start + 4096 * u64::try_from(blocks).unwrap() - 8;
                assert_eq!(mem.read_word(PhysAddr::new(start)), value);
                assert_eq!(mem.read_word(PhysAddr::new(last)), value + 10);
            }
            mem.clear(PhysAddr::new(0x4000), 4096);
            assert!(mem.is_zero(PhysAddr::new(0x4000), 4096));
            assert_eq!(mem.read_word(PhysAddr::new(0x10_0000)), 1);
        });
    }

    #[test]
    fn a_hole_and_a_border_between_blocks_are_not_inside() {
        let layout = [(0x10_0000, 2), (0x4000, 1), (0x10_2000, 1)];
        with_blocks(&layout, |mem| {
            let inside = |start, len| mem.contains(PhysAddr::new(start), len);
            assert!(inside(0x4000, 4096) && inside(0x10_0000, 8192) && inside(0x10_2000, 4096));
            assert!(!inside(0x5000, 1) && !inside(0x3fff, 2) && !inside(0xf_ffff, 1));
            assert!(!inside(0x10_1fff, 2), "two blocks that touch stay separate");
            assert!(!inside(0x10_3000, 1) && !inside(0x4000, u64::MAX));
        });
    }

    #[test]
    #[should_panic(expected = "not inside the window")]
    fn an_access_that_crosses_into_the_next_block_is_refused() {
        with_blocks(&[(0x4000, 1), (0x5000, 1)], |mem| {
            let mut bytes = [0; 2];
            mem.read_bytes(PhysAddr::new(0x4fff), &mut bytes);
        });
    }

    #[test]
    fn a_block_that_overlaps_another_is_refused() {
        with_blocks(&[(0x10_0000, 2), (0x4000, 1)], |mut mem| {
            for start in [0x10_0000, 0x4000] {
                assert!(!add_unused(&mut mem, start, 1));
                assert!(!add_unused(&mut mem, start + 0xfff, 4096));
                assert!(!add_unused(&mut mem, start - 1, 2));
                assert!(!add_unused(&mut mem, start - 0x1000, 0x10_0000));
            }
            assert!(!add_unused(&mut mem, 0, u64::MAX));
            assert_eq!(mem.block_range(2), None);
            assert!(add_unused(&mut mem, 0x3000, 4096));
            assert!(add_unused(&mut mem, 0x5000, 4096));
            assert!(add_unused(&mut mem, 0x10_2000, u64::MAX - 0x10_2000));
        });
    }

    #[test]
    fn the_seventeenth_block_is_refused() {
        with_window(START.raw(), 1, |mut mem| {
            for index in 1..16 {
                assert!(add_unused(&mut mem, START.raw() + index * 0x2000, 4096));
            }
            assert!(!add_unused(&mut mem, 0, 4096));
            assert_eq!(mem.block_range(15).unwrap().0.raw(), 0x11_e000);
            assert_eq!(mem.block_range(16), None);
        });
    }

    /// Returns the address and the length of every block, in the order in which an
    /// access searches them.
    fn order(mem: &Window) -> Vec<(u64, u64)> {
        (0..)
            .map_while(|index| mem.block_range(index))
            .map(|(start, len)| (start.raw(), len))
            .collect()
    }

    #[test]
    fn the_largest_block_comes_first_in_whatever_order_they_are_added() {
        // The lengths do not follow the addresses.
        let blocks = [(0x4000, 2), (0x8000, 4), (0x10_0000, 1), (0x20_0000, 3)];
        let sorted = [
            (0x8000, 0x4000),
            (0x20_0000, 0x3000),
            (0x4000, 0x2000),
            (0x10_0000, 0x1000),
        ];
        let mut tried = 0;
        for choice in 0..256 {
            let places = [choice % 4, choice / 4 % 4, choice / 16 % 4, choice / 64];
            if (0..4).any(|place| !places.contains(&place)) {
                continue;
            }
            tried += 1;
            with_blocks(&places.map(|place| blocks[place]), |mut mem| {
                assert_eq!(order(&mem), sorted);
                for (start, len) in sorted {
                    mem.write_word(PhysAddr::new(start), start);
                    mem.write_word(PhysAddr::new(start + len - 8), len);
                }
                for (start, len) in sorted {
                    assert_eq!(mem.read_word(PhysAddr::new(start)), start);
                    assert_eq!(mem.read_word(PhysAddr::new(start + len - 8)), len);
                }
            });
        }
        assert_eq!(tried, 24, "four blocks have 24 orders");
    }

    #[test]
    fn of_equal_blocks_the_first_one_added_comes_first() {
        let layout = [(0x9000, 1), (0x5000, 1), (0x2_0000, 2), (0x7000, 1)];
        with_blocks(&layout, |mut mem| {
            assert!(add_unused(&mut mem, 0x3_0000, 0x2000));
            let expected = [
                (0x2_0000, 0x2000),
                (0x3_0000, 0x2000),
                (0x9000, 0x1000),
                (0x5000, 0x1000),
                (0x7000, 0x1000),
            ];
            assert_eq!(order(&mem), expected);
        });
    }

    #[test]
    fn a_full_window_is_sorted() {
        with_window(START.raw(), 1, |mut mem| {
            let mut expected = vec![(START.raw(), 4096)];
            for index in 1..16 {
                // Multiplying by 7 gives each block another length, in no order.
                let block = (START.raw() + index * 0x10_0000, 4096 * (1 + index * 7 % 16));
                assert!(add_unused(&mut mem, block.0, block.1));
                expected.push(block);
                expected.sort_by_key(|(_, len)| core::cmp::Reverse(*len));
                assert_eq!(order(&mem), expected);
            }
            assert_eq!(expected.len(), Window::MAX_BLOCKS);
            assert_eq!(expected[0].1, 0x1_0000);
            assert_eq!(expected[15], (START.raw(), 4096));
            // The block that was first is last now, and still leads to its bytes.
            mem.write_word(START, 7);
            assert_eq!(mem.read_word(START), 7);
        });
    }

    #[test]
    fn a_refused_block_changes_nothing() {
        with_blocks(&[(0x10_0000, 2), (0x4000, 1)], |mut mem| {
            let before = order(&mem);
            // Both would come first if the window accepted them.
            assert!(!add_unused(&mut mem, 0x4fff, 0x1_0000));
            assert!(!add_unused(&mut mem, 0, u64::MAX));
            assert_eq!(order(&mem), before);
            for index in 2..16 {
                assert!(add_unused(&mut mem, index * 0x100_0000, 0x3000));
            }
            let full = order(&mem);
            assert_eq!(full.len(), Window::MAX_BLOCKS);
            assert!(!add_unused(&mut mem, 0x8000_0000, 0x100_0000));
            assert_eq!(order(&mem), full);
            assert!(!mem.contains(PhysAddr::new(0x8000_0000), 1));
            mem.write_word(PhysAddr::new(0x4000), 7);
            assert_eq!(mem.read_word(PhysAddr::new(0x4000)), 7);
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
