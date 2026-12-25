//! Memory for `Box`, `Vec` and everything else in Rust's crate `alloc`.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::hint::spin_loop;
use core::ops::{Deref, DerefMut};
use core::ptr::{self, NonNull};
use core::sync::atomic::{AtomicBool, Ordering};

use protocol::memory::Access;

use crate::root::Root;

/// The size of a Page in bytes.
const PAGE: usize = 4096;

/// Every block starts at a multiple of this and has a multiple of this as its size. So every
/// free block has room for its [`Block`].
const UNIT: usize = 16;

/// How many Pages the heap asks for at least. Otherwise a program that needs many small
/// blocks would ask the root program for every few of them.
const GROWTH: usize = 16;

/// Where a [`Heap`] gets its memory from.
///
/// # Safety
/// What [`more`](Self::more) returns must be `pages` Pages in a row that can be read and
/// written, that start at a multiple of 4,096, and that nobody else ever uses. If two such
/// ranges lie next to each other, one block can reach over both.
pub unsafe trait PageSource {
    /// Returns `pages` more Pages, or `None` if there are none. They are never given back.
    fn more(&self, pages: usize) -> Option<NonNull<u8>>;
}

/// Gets Pages from the root program.
#[derive(Clone, Copy, Debug, Default)]
pub struct RootPages;

// SAFETY: `map` returns only Pages that were free before, and they stay because nobody else
// has the `Mapping`, without which nothing is unmapped. Rust knows nothing of these Pages, so
// they are not separate objects for it.
unsafe impl PageSource for RootPages {
    fn more(&self, pages: usize) -> Option<NonNull<u8>> {
        let pages = u64::try_from(pages).ok()?;
        let mapping = Root::new().map(pages, Access::ReadWrite).ok()?;
        Some(mapping.start())
    }
}

/// The heap of a program. It gets its memory with `map`, 16 Pages at a time or more, reuses
/// what the program has freed, and never gives anything back to the root program.
///
/// If there is no more memory, `alloc` returns null. `Vec::push` and `Box::new` then end the
/// program, and `Vec::try_reserve` returns an error.
///
/// It is simple and not fast: the free blocks form a list in the order of their addresses,
/// and `alloc` takes the first one that is large enough. Neighbours in the list that touch
/// each other become one block. So each call can take as many steps as there are free blocks.
///
/// With the feature `heap`, every program for locOS has one, and can use `Box` and `Vec` after
/// `extern crate alloc`.
#[derive(Debug)]
pub struct Heap<S = RootPages> {
    /// Where more memory comes from.
    source: S,
    /// Whether a Thread uses `blocks`.
    is_busy: AtomicBool,
    /// The free blocks.
    blocks: UnsafeCell<Blocks>,
}

// SAFETY: `lock` lets only one Thread at a time use `blocks`, and `source` can be shared.
unsafe impl<S: Sync> Sync for Heap<S> {}

/// How much memory a heap has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapSize {
    /// How many bytes it has got from its source.
    pub total: usize,
    /// How many of them are free.
    pub free: usize,
}

impl Heap {
    /// Has no memory yet, and gets it from the root program when the program needs it.
    #[must_use]
    pub const fn new() -> Self {
        Self::with_source(RootPages)
    }
}

/// The memory for `Box` and `Vec` of this program.
#[cfg(feature = "program")]
#[global_allocator]
static HEAP: Heap = Heap::new();

impl Default for Heap {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Heap<S> {
    /// Does the same with memory from somewhere else, for a test.
    #[must_use]
    pub const fn with_source(source: S) -> Self {
        Self {
            source,
            is_busy: AtomicBool::new(false),
            blocks: UnsafeCell::new(Blocks {
                first: 0,
                size: HeapSize { total: 0, free: 0 },
            }),
        }
    }

    /// Returns how much memory it has. If the program has freed everything, all of it is free.
    #[must_use]
    pub fn size(&self) -> HeapSize {
        self.lock().size
    }

    /// Waits until no other Thread uses the free blocks. As long as a program has only one
    /// Thread, that is always so.
    fn lock(&self) -> Locked<'_> {
        while self.is_busy.swap(true, Ordering::Acquire) {
            spin_loop();
        }
        Locked {
            is_busy: &self.is_busy,
            // SAFETY: nobody else has a reference: `is_busy` was `false`, and becomes `false`
            // again only when the returned value is dropped.
            blocks: unsafe { &mut *self.blocks.get() },
        }
    }
}

/// The free blocks, as long as no other Thread can use them.
struct Locked<'a> {
    /// Says so.
    is_busy: &'a AtomicBool,
    /// The blocks.
    blocks: &'a mut Blocks,
}

impl Deref for Locked<'_> {
    type Target = Blocks;

    fn deref(&self) -> &Blocks {
        self.blocks
    }
}

impl DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut Blocks {
        self.blocks
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        self.is_busy.store(false, Ordering::Release);
    }
}

// SAFETY: `take` returns only memory from the source that is free, large enough and aligned,
// and takes it out of the list. So no two blocks in use overlap.
unsafe impl<S: PageSource> GlobalAlloc for Heap<S> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let align = layout.align().max(UNIT);
        let Some(size) = rounded(layout) else {
            return ptr::null_mut();
        };
        let mut blocks = self.lock();
        let address = blocks.take(size, align).or_else(|| {
            // The source aligns to a Page. For more than that, there must be room to skip.
            let pages = size.checked_add(align.saturating_sub(PAGE))?.div_ceil(PAGE);
            let (more, pages) = match self.source.more(pages.max(GROWTH)) {
                Some(more) => (more, pages.max(GROWTH)),
                None => (self.source.more(pages)?, pages),
            };
            let added = pages.checked_mul(PAGE)?;
            blocks.size.total = blocks.size.total.saturating_add(added);
            // SAFETY: the source gives these Pages to nobody else, and they were not in the
            // list before.
            unsafe { blocks.insert(more.as_ptr().expose_provenance(), added) };
            blocks.take(size, align)
        });
        address.map_or(ptr::null_mut(), ptr::with_exposed_provenance_mut)
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if let Some(size) = rounded(layout) {
            // SAFETY: the caller promises that `alloc` has returned the block for the same
            // layout, and that nobody uses it any more. `alloc` has taken as many bytes.
            unsafe { self.lock().insert(block.expose_provenance(), size) };
        }
    }
}

/// Returns how many bytes a block for `layout` takes, or `None` if that is no number.
fn rounded(layout: Layout) -> Option<usize> {
    layout.size().max(1).checked_next_multiple_of(UNIT)
}

/// What a free block holds in its first bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Block {
    /// How many bytes it has.
    size: usize,
    /// The address of the next one, or 0.
    next: usize,
}

/// The list of free blocks, in the order of their addresses. No two of them touch each
/// other.
#[derive(Debug)]
struct Blocks {
    /// The address of the first one, or 0.
    first: usize,
    /// How much memory there is.
    size: HeapSize,
}

impl Blocks {
    /// Reads what a block of the list holds.
    fn read(&self, address: usize) -> Block {
        // SAFETY: only `insert` and `take` put addresses into the list. They belong to free
        // memory, which nobody else uses, and `write` has filled it. A multiple of 16 is
        // aligned well enough.
        unsafe { ptr::with_exposed_provenance::<Block>(address).read() }
    }

    /// Makes `address` the start of a free block. A size of 0 leaves the block out, and
    /// returns `next`. Otherwise it returns `address`.
    ///
    /// # Safety
    /// The block must be free memory from the source, start at a multiple of [`UNIT`], and
    /// have a multiple of it as its size.
    unsafe fn write(&mut self, address: usize, size: usize, next: usize) -> usize {
        if size == 0 {
            return next;
        }
        let block = ptr::with_exposed_provenance_mut::<Block>(address);
        // SAFETY: the caller promises that the memory is free, aligned, and has at least 16
        // bytes, which is the size of a `Block`.
        unsafe { block.write(Block { size, next }) };
        address
    }

    /// Lets the block at `previous` point to `next`. 0 stands for the start of the list.
    fn link(&mut self, previous: usize, next: usize) {
        if previous == 0 {
            self.first = next;
        } else {
            let Block { size, .. } = self.read(previous);
            // SAFETY: it is a block of the list already, and keeps its size.
            unsafe { self.write(previous, size, next) };
        }
    }

    /// Takes `size` bytes out of the first block that has them at a multiple of `align`.
    /// Both are multiples of [`UNIT`].
    fn take(&mut self, size: usize, align: usize) -> Option<usize> {
        let (mut previous, mut address) = (0, self.first);
        while address != 0 {
            let block = self.read(address);
            let end = address.saturating_add(block.size);
            let start = address.checked_next_multiple_of(align);
            let taken = start.and_then(|start| Some((start, start.checked_add(size)?)));
            if let Some((start, taken_end)) = taken
                && taken_end <= end
            {
                // What is left before and after it stays free. All these numbers are multiples
                // of 16, so each rest is empty or large enough for a `Block`.
                // SAFETY: both parts belong to the free block, and not to the part taken.
                let next = unsafe { self.write(taken_end, end - taken_end, block.next) };
                // SAFETY: as above.
                let next = unsafe { self.write(address, start - address, next) };
                self.link(previous, next);
                self.size.free = self.size.free.saturating_sub(size);
                return Some(start);
            }
            (previous, address) = (address, block.next);
        }
        None
    }

    /// Adds a free block, and joins it with those that it touches.
    ///
    /// # Safety
    /// The block must be memory from the source that nobody uses and that is not in the list.
    /// `address` and `size` must be multiples of [`UNIT`], and `size` not 0.
    unsafe fn insert(&mut self, address: usize, size: usize) {
        self.size.free = self.size.free.saturating_add(size);
        // The blocks before and after it.
        let (mut previous, mut next) = (0, self.first);
        while next != 0 && next < address {
            (previous, next) = (next, self.read(next).next);
        }
        let (mut size, mut after) = (size, next);
        if next != 0 && address.saturating_add(size) == next {
            let block = self.read(next);
            size = size.saturating_add(block.size);
            after = block.next;
        }
        if previous != 0 {
            let block = self.read(previous);
            if previous.saturating_add(block.size) == address {
                // SAFETY: both blocks are free and touch each other, so they are one.
                unsafe { self.write(previous, block.size.saturating_add(size), after) };
                return;
            }
        }
        // SAFETY: the caller promises that the block is free. What was added belongs to a block
        // of the list, which is not in it any more.
        unsafe { self.write(address, size, after) };
        self.link(previous, address);
    }
}
