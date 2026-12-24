//! The heap, on memory of the test.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::alloc::{GlobalAlloc, Layout};
use std::ptr::NonNull;
use std::sync::Mutex;

use proptest::prelude::*;
use runtime::heap::{Heap, HeapSize, PageSource};

const PAGE: usize = 4096;

/// Pages in a row, of which the heap gets some at a time.
struct Arena {
    /// The address of the first one.
    start: usize,
    /// How many there are.
    pages: usize,
    /// How many the heap has, and the sizes for which it has asked.
    given: Mutex<(usize, Vec<usize>)>,
    /// How many Pages to leave out each time, so that two pieces do not touch.
    gap: usize,
}

impl Arena {
    fn new(pages: usize, gap: usize) -> Self {
        let layout = Layout::from_size_align(pages * PAGE, 1 << 16).unwrap();
        // SAFETY: the size is not 0.
        let start = unsafe { std::alloc::alloc(layout) };
        assert!(!start.is_null());
        Self {
            start: start.expose_provenance(),
            pages,
            given: Mutex::new((0, Vec::new())),
            gap,
        }
    }

    fn asked(&self) -> Vec<usize> {
        self.given.lock().unwrap().1.clone()
    }
}

// SAFETY: each Page is given out once, and all of them exist until the test ends, because
// nobody frees them. They come from one block, so two pieces can be used as one.
unsafe impl PageSource for &Arena {
    fn more(&self, pages: usize) -> Option<NonNull<u8>> {
        let mut given = self.given.lock().unwrap();
        given.1.push(pages);
        let first = given.0;
        if first + pages > self.pages {
            return None;
        }
        given.0 += pages + self.gap;
        let address = std::num::NonZero::new(self.start + first * PAGE)?;
        Some(NonNull::with_exposed_provenance(address))
    }
}

fn layout(size: usize, align: usize) -> Layout {
    Layout::from_size_align(size, align).unwrap()
}

fn alloc(heap: &Heap<&Arena>, layout: Layout) -> Option<NonNull<u8>> {
    // SAFETY: no test asks for 0 bytes.
    NonNull::new(unsafe { heap.alloc(layout) })
}

fn dealloc(heap: &Heap<&Arena>, block: NonNull<u8>, layout: Layout) {
    // SAFETY: every test gives back what it has got, with the same layout and once.
    unsafe { heap.dealloc(block.as_ptr(), layout) };
}

#[test]
fn it_grows_and_reuses_what_was_freed() {
    let arena = Arena::new(64, 0);
    let heap = Heap::with_source(&arena);
    assert_eq!(heap.size(), HeapSize { total: 0, free: 0 });
    let first = alloc(&heap, layout(100, 8)).unwrap();
    assert_eq!(arena.asked(), [16]);
    let size = heap.size();
    assert_eq!((size.total, size.total - size.free), (16 * PAGE, 112));
    dealloc(&heap, first, layout(100, 8));
    // The same place again and again, without asking for more.
    for _ in 0..1000 {
        let block = alloc(&heap, layout(100, 8)).unwrap();
        assert_eq!(block, first);
        dealloc(&heap, block, layout(100, 8));
    }
    assert_eq!(arena.asked(), [16]);

    // Larger than one piece. Both pieces touch each other, and together they are enough.
    let large = layout(20 * PAGE, 16);
    let block = alloc(&heap, large).unwrap();
    assert_eq!((block, arena.asked()), (first, vec![16, 20]));
    dealloc(&heap, block, large);
    let all = heap.size();
    assert_eq!((all.total, all.free), (36 * PAGE, 36 * PAGE));
}

#[test]
fn without_memory_it_returns_null_and_goes_on() {
    let arena = Arena::new(20, 0);
    let heap = Heap::with_source(&arena);
    assert_eq!(alloc(&heap, layout(21 * PAGE, 8)), None);
    let first = alloc(&heap, layout(10 * PAGE, 8)).unwrap();
    // It has 6 Pages left, and the source 4. First it asks for many, and then for no more
    // than it needs.
    assert_eq!(alloc(&heap, layout(10 * PAGE, 8)), None);
    assert_eq!(arena.asked(), [21, 21, 16, 16, 10]);
    assert!(alloc(&heap, layout(6 * PAGE, 8)).is_some());
    dealloc(&heap, first, layout(10 * PAGE, 8));
    assert_eq!(alloc(&heap, layout(10 * PAGE, 8)), Some(first));
}

#[test]
fn it_asks_for_no_more_than_it_needs_if_little_is_left() {
    let arena = Arena::new(18, 0);
    let heap = Heap::with_source(&arena);
    let first = alloc(&heap, layout(16 * PAGE, 8)).unwrap();
    let second = alloc(&heap, layout(8000, 8)).unwrap();
    assert_eq!(arena.asked(), [16, 16, 2]);
    assert_eq!(alloc(&heap, layout(1000, 8)), None);
    // What it has is still all right.
    dealloc(&heap, second, layout(8000, 8));
    assert_eq!(alloc(&heap, layout(8192, 8)), Some(second));
    dealloc(&heap, first, layout(16 * PAGE, 8));
}

#[test]
fn it_aligns_to_more_than_a_page() {
    let arena = Arena::new(200, 1);
    let heap = Heap::with_source(&arena);
    let small = alloc(&heap, layout(1, 1)).unwrap();
    for power in 0..=16 {
        let layout = layout(3 * PAGE, 1 << power);
        let block = alloc(&heap, layout).unwrap();
        assert!(block.addr().get().is_multiple_of(1 << power), "{power}");
        dealloc(&heap, block, layout);
    }
    dealloc(&heap, small, layout(1, 1));
    let size = heap.size();
    assert_eq!(size.total, size.free);
}

#[test]
fn sizes_near_the_end_of_all_numbers_are_refused() {
    let arena = Arena::new(20, 0);
    let heap = Heap::with_source(&arena);
    let largest = isize::MAX as usize;
    assert_eq!(alloc(&heap, layout(largest, 1)), None);
    assert_eq!(alloc(&heap, layout(largest - (1 << 40), 1 << 40)), None);
    assert_eq!(alloc(&heap, layout(1, 1 << 62)), None);
    assert_eq!(heap.size().total, heap.size().free);
}

#[test]
fn several_threads_can_use_it() {
    let arena = Arena::new(256, 0);
    let heap = Heap::with_source(&arena);
    std::thread::scope(|scope| {
        for mark in 1..=4_u8 {
            let heap = &heap;
            scope.spawn(move || {
                let layout = layout(64 * usize::from(mark), 8);
                for _ in 0..2000 {
                    let block = alloc(heap, layout).unwrap();
                    // SAFETY: the block has so many bytes, and nobody else has it.
                    unsafe { block.as_ptr().write_bytes(mark, layout.size()) };
                    // SAFETY: as above, and all of them were written a line ago.
                    let bytes =
                        unsafe { std::slice::from_raw_parts(block.as_ptr(), layout.size()) };
                    assert!(bytes.iter().all(|byte| *byte == mark));
                    dealloc(heap, block, layout);
                }
            });
        }
    });
    let size = heap.size();
    assert_eq!(size.total, size.free);
}

/// A block that a random test has got.
struct Taken {
    block: NonNull<u8>,
    layout: Layout,
    /// What it is filled with.
    mark: u8,
}

impl Taken {
    fn range(&self) -> std::ops::Range<usize> {
        let start = self.block.addr().get();
        start..start + self.layout.size()
    }

    fn check(&self) {
        // SAFETY: the test has filled so many bytes, and has not freed the block yet.
        let bytes = unsafe { std::slice::from_raw_parts(self.block.as_ptr(), self.layout.size()) };
        assert!(
            bytes.iter().all(|byte| *byte == self.mark),
            "it has changed"
        );
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    /// Asks for so many bytes, aligned to this power of two.
    Take(usize, u32),
    /// Frees one of the blocks.
    Free(usize),
}

fn step() -> impl Strategy<Value = Step> {
    let size = prop_oneof![
        4 => 1_usize..200,
        2 => 200_usize..5000,
        1 => 5000_usize..200_000,
    ];
    prop_oneof![
        5 => (size, 0_u32..14).prop_map(|(size, power)| Step::Take(size, power)),
        4 => any::<usize>().prop_map(Step::Free),
    ]
}

proptest! {
    /// No two blocks overlap, each one is aligned and keeps what was written to it, and in the
    /// end everything is free. `gap` decides whether the pieces from the source touch.
    #[test]
    fn it_behaves_like_a_list_of_blocks(
        steps in prop::collection::vec(step(), 1..300),
        gap in 0_usize..2,
    ) {
        let arena = Arena::new(300, gap);
        let heap = Heap::with_source(&arena);
        let mut taken: Vec<Taken> = Vec::new();
        for (step, mark) in steps.into_iter().zip((1..=255).cycle()) {
            match step {
                Step::Take(size, power) => {
                    let layout = layout(size, 1 << power);
                    let Some(block) = alloc(&heap, layout) else {
                        continue;
                    };
                    let new = Taken { block, layout, mark };
                    let range = new.range();
                    prop_assert!(range.start.is_multiple_of(1 << power));
                    let arena = arena.start..arena.start + arena.pages * PAGE;
                    prop_assert!(arena.start <= range.start && range.end <= arena.end);
                    for other in taken.iter().map(Taken::range) {
                        prop_assert!(range.end <= other.start || other.end <= range.start);
                    }
                    // SAFETY: the block has so many bytes, and overlaps no other.
                    unsafe { block.as_ptr().write_bytes(mark, size) };
                    taken.push(new);
                }
                Step::Free(index) if !taken.is_empty() => {
                    let old = taken.swap_remove(index % taken.len());
                    old.check();
                    dealloc(&heap, old.block, old.layout);
                }
                Step::Free(_) => {}
            }
            let size = heap.size();
            let used: usize = taken.iter().map(|t| t.layout.size().next_multiple_of(16)).sum();
            prop_assert_eq!(size.total - size.free, used);
        }
        for old in taken {
            old.check();
            dealloc(&heap, old.block, old.layout);
        }
        let size = heap.size();
        prop_assert_eq!(size.free, size.total);
        // The free blocks have become one again, so all of it can be used at once.
        if gap == 0 && size.total > 0 {
            let asked = arena.asked().len();
            prop_assert!(alloc(&heap, layout(size.total, 16)).is_some());
            prop_assert_eq!(arena.asked().len(), asked);
        }
    }
}
