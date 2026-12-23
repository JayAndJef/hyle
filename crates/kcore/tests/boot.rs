//! Random memory maps for `kcore::boot`. Each one is used up in the way the
//! kernel does it, and every byte is accounted for.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a helper that fails must stop the test"
)]

use kcore::addr::{PhysAddr, SizeBits};
use kcore::boot::{Block, BootError, FreeRam};
use proptest::prelude::*;
use proptest::test_runner::Config;

const PAGE: u64 = 4096;

/// From the first address up to, but not including, the second one.
type Range = (u64, u64);

/// Memory maps with up to 20 blocks. Between them are holes, or nothing.
fn any_map() -> impl Strategy<Value = Vec<Range>> {
    let step = || {
        prop_oneof![
            3 => (0..40_u64).prop_map(|pages| pages * PAGE),
            2 => 0..0x3_0000_u64,
            1 => 0..0x1_0000_0000_u64,
            1 => Just(0),
        ]
    };
    let first = prop_oneof![3 => 0..0x10_0000_u64, 1 => 0..1_u64 << 52];
    (
        first,
        prop::collection::vec((step(), step()), if cfg!(miri) { 1..6 } else { 1..20 }),
    )
        .prop_map(|(first, steps)| {
            let mut at = first;
            let mut map = Vec::new();
            for (hole, len) in steps {
                map.push((at + hole, at + hole + len));
                at += hole + len;
            }
            map
        })
}

/// Sizes that the kernel takes: mostly Pages and PageTables.
fn any_sizes() -> impl Strategy<Value = Vec<u8>> {
    let size = prop_oneof![6 => Just(12_u8), 2 => Just(11), 3 => 13..18_u8, 1 => 0..30_u8];
    prop::collection::vec(size, if cfg!(miri) { 0..10 } else { 0..60 })
}

/// Returns the pages that lie completely inside a range.
fn whole_pages((start, end): Range) -> Range {
    let start = start.next_multiple_of(PAGE);
    (start, (end / PAGE * PAGE).max(start))
}

/// The parts of `block` that no range in `used` covers. Fails if two of those
/// overlap.
fn holes(block: Range, used: &[Range]) -> Vec<Range> {
    let mut used: Vec<_> = used
        .iter()
        .copied()
        .filter(|(start, _)| (block.0..block.1).contains(start))
        .collect();
    used.sort_unstable();
    let mut holes = Vec::new();
    let mut at = block.0;
    for (start, end) in used {
        assert!(at <= start, "{start:#x} is in use twice");
        holes.push((at, start));
        at = end;
    }
    assert!(at <= block.1, "{at:#x} is outside its block");
    holes.push((at, block.1));
    holes.retain(|(start, end)| start < end);
    holes
}

/// Returns whether an object fits into a range at a multiple of its size.
fn fits((start, end): Range, size: u64) -> bool {
    start.next_multiple_of(size) + size <= end
}

fn check_map(map: &[Range], order: &[prop::sample::Index], sizes: &[u8]) {
    let mut ram = FreeRam::new();
    // Add the blocks in any order.
    let mut left = map.to_vec();
    for index in order {
        if left.is_empty() {
            break;
        }
        let (start, end) = left.swap_remove(index.index(left.len()));
        let block = Block {
            start: PhysAddr::new(start),
            len: end - start,
        };
        assert_eq!(ram.add(block), Ok(()));
    }
    let added: Vec<Range> = map
        .iter()
        .filter(|range| !left.contains(range))
        .copied()
        .map(whole_pages)
        .filter(|(start, end)| start < end)
        .collect();

    // The 16 largest blocks are there, in address order.
    let blocks: Vec<Range> = ram
        .blocks()
        .iter()
        .map(|block| (block.start.raw(), block.start.raw() + block.len))
        .collect();
    assert_eq!(blocks.len(), added.len().min(16));
    assert!(blocks.is_sorted());
    assert!(blocks.iter().all(|block| added.contains(block)));
    let smallest = blocks.iter().map(|(start, end)| end - start).min();
    for (start, end) in added.iter().filter(|range| !blocks.contains(range)) {
        assert!(Some(end - start) <= smallest);
    }

    let mut used: Vec<Range> = Vec::new();
    let all_holes = |used: &[Range]| -> Vec<Range> {
        blocks
            .iter()
            .flat_map(|block| holes(*block, used))
            .collect()
    };
    for bits in sizes {
        let size = 1 << bits;
        let free = all_holes(&used);
        match ram.take(SizeBits::new(*bits).unwrap()) {
            Ok(object) => {
                let start = object.raw();
                assert_eq!(start % size, 0);
                let hole = free
                    .iter()
                    .find(|(from, to)| *from <= start && start + size <= *to);
                let (from, to) = hole.unwrap();
                for (other_from, other_to) in &free {
                    // Fragments of pages may have been given up.
                    let other = (*other_from, *other_to);
                    let is_larger = other_to - other_from > to - from;
                    assert!(!is_larger || !fits(other, size) || !fits(other, PAGE));
                }
                used.push((start, start + size));
            }
            Err(BootError::NotEnoughRam) => {
                // An object smaller than a page can miss a cut-off fragment.
                let missed = free.iter().filter(|hole| fits(**hole, size));
                for (from, to) in missed {
                    assert!(!fits((*from, *to), PAGE), "missed {from:#x}..{to:#x}");
                }
            }
            Err(BootError::TooManyPieces) => assert!(free.len() >= 32),
            Err(error) => panic!("{error:?}"),
        }
    }

    // The kernel still has to reach what it took.
    assert_eq!(ram.blocks().len(), blocks.len());
    let mut last = u64::MAX;
    while let Some((start, size)) = ram.next_untyped() {
        let (start, size) = (start.raw(), size.bytes());
        assert!(size >= PAGE && size <= last, "{size:#x} after {last:#x}");
        assert_eq!(start % size, 0);
        used.push((start, start + size));
        last = size;
    }
    // Nothing is lost except fragments of pages.
    for hole in all_holes(&used) {
        assert!(!fits(hole, PAGE), "{hole:x?} is lost");
    }
    assert!(used.iter().all(|(start, end)| {
        let inside = |block: &Range| block.0 <= *start && *end <= block.1;
        blocks.iter().any(inside)
    }));
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 2 } else { 2000 },
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn every_byte_has_one_use(
        map in any_map(),
        order in prop::collection::vec(any::<prop::sample::Index>(), 20),
        sizes in any_sizes(),
    ) {
        check_map(&map, &order, &sizes);
    }
}
