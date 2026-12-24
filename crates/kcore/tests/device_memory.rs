//! Tests of `kcore::boot::DeviceMemory`: which addresses belong to devices, and how the
//! kernel cuts them into Untypeds. `docs/design/devices.md`, "Device memory", describes
//! it.
//!
//! The design does not name the errors, so the tests only ask for some error.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use kcore::boot::DeviceMemory;
use proptest::prelude::*;
use proptest::test_runner::Config;

const PAGE: u64 = 4096;

/// "2^47 if that is less".
const END: u64 = 1 << 47;

/// Where a piece starts, and its size as a power of two.
type Piece = (u64, u8);

/// Returns all pieces, without the smallest ones if there are more than `most`.
fn pieces(memory: &DeviceMemory, most: usize) -> Vec<Piece> {
    let piece = |index| {
        let (start, size) = memory.piece(index, most)?;
        Some((start.raw(), size.bits()))
    };
    let all: Vec<Piece> = (0..).map_while(piece).collect();
    // Nothing comes after the end.
    for index in [all.len(), all.len() + 1, usize::MAX] {
        assert_eq!(piece(index), None);
    }
    all
}

/// Takes ranges away, given by their first byte and the byte after the last one.
fn without(end: u64, ranges: &[(u64, u64)]) -> DeviceMemory {
    let mut memory = DeviceMemory::new(end);
    for (start, end) in ranges {
        assert_eq!(memory.keep(*start, end - start), Ok(()));
    }
    memory
}

/// "It starts with everything from 0 to the end".
#[test]
fn everything_is_device_memory_at_first() {
    const ALL: DeviceMemory = DeviceMemory::new(END);
    assert_eq!(pieces(&ALL, 150), [(0, 47)]);
    assert_eq!(ALL.count(), 1);
    let small = DeviceMemory::new(3 * PAGE);
    assert_eq!(pieces(&small, 150), [(0, 13), (2 * PAGE, 12)]);
    assert_eq!(small.count(), 2);
}

/// "what is taken away is rounded *up* to whole Pages." One byte is enough for that.
#[test]
fn what_is_taken_away_is_rounded_up() {
    for (start, end) in [
        (PAGE, 2 * PAGE),
        (PAGE, PAGE + 1),
        (2 * PAGE - 1, 2 * PAGE),
        (PAGE + 7, PAGE + 9),
    ] {
        let memory = without(4 * PAGE, &[(start, end)]);
        assert_eq!(pieces(&memory, 150), [(0, 12), (2 * PAGE, 13)]);
    }
    // Two bytes in different Pages.
    let memory = without(4 * PAGE, &[(2 * PAGE - 1, 2 * PAGE + 1)]);
    assert_eq!(pieces(&memory, 150), [(0, 12), (3 * PAGE, 12)]);
    assert_eq!(memory.count(), 2);
}

/// "Entries can overlap", and lie next to each other, in any order.
#[test]
fn ranges_can_overlap() {
    let expected = [(0, 12), (6 * PAGE, 13)];
    for ranges in [
        vec![(PAGE, 6 * PAGE)],
        vec![(PAGE, 4 * PAGE), (3 * PAGE, 6 * PAGE)],
        vec![(3 * PAGE, 6 * PAGE), (PAGE, 4 * PAGE)],
        vec![(2 * PAGE, 3 * PAGE), (PAGE, 6 * PAGE)],
        vec![(PAGE, 6 * PAGE), (2 * PAGE, 3 * PAGE), (PAGE, 6 * PAGE)],
        vec![(4 * PAGE, 6 * PAGE), (PAGE, 2 * PAGE), (2 * PAGE, 4 * PAGE)],
        // Half Pages that meet.
        vec![(PAGE + 5, 3 * PAGE + 1), (3 * PAGE + 1, 5 * PAGE + 1)],
    ] {
        let memory = without(8 * PAGE, &ranges);
        assert_eq!(pieces(&memory, 150), expected, "{ranges:x?}");
    }
}

/// Ranges at both ends, past the end, and all of it.
#[test]
fn ranges_can_touch_the_ends() {
    let end = 8 * PAGE;
    let memory = without(
        end,
        &[(0, 1), (end - 1, end), (end, end + PAGE), (END, END + 1)],
    );
    let expected = [(PAGE, 12), (2 * PAGE, 13), (4 * PAGE, 13), (6 * PAGE, 12)];
    assert_eq!(pieces(&memory, 150), expected);
    let memory = without(end, &[(6 * PAGE, 1 << 60)]);
    assert_eq!(pieces(&memory, 150), [(0, 14), (4 * PAGE, 13)]);
    let memory = without(end, &[(0, end)]);
    assert_eq!((pieces(&memory, 150), memory.count()), (vec![], 0));
    // The last byte that an address of 64 bits can name.
    let memory = without(end, &[(0, u64::MAX)]);
    assert_eq!(memory.count(), 0);
}

/// AMBIGUOUS: the design does not say what a range past the last address means. Either it
/// is an error, or everything from its start on goes. It must never be ignored.
#[test]
fn a_range_past_the_last_address_is_not_ignored() {
    for (start, len) in [
        (4 * PAGE, u64::MAX),
        (4 * PAGE, u64::MAX - 4 * PAGE + 1),
        (4 * PAGE + 1, u64::MAX - PAGE),
    ] {
        let mut memory = DeviceMemory::new(8 * PAGE);
        if memory.keep(start, len).is_ok() {
            assert_eq!(pieces(&memory, 150), [(0, 14)]);
        }
    }
    // The end is a number of 64 bits, but the next Page after it is not.
    let mut memory = DeviceMemory::new(8 * PAGE);
    if memory.keep(4 * PAGE, u64::MAX - 4 * PAGE).is_ok() {
        assert_eq!(pieces(&memory, 150), [(0, 14)]);
    }
}

/// QEMU with 512 MiB: RAM below 640 KiB and from 1 MiB on, the ROM below 1 MiB, the
/// firmware's tables at the end of the RAM, and the registers of the interrupt
/// controllers.
#[test]
fn the_memory_map_of_qemu() {
    let ram = [(0, 0x9_fc00), (0x10_0000, 0x1ffe_0000)];
    let registers = [(0xfec0_0000, 0xfec0_1000), (0xfee0_0000, 0xfef0_0000)];
    let memory = without(1 << 40, &[ram, registers].concat());
    let mut expected = vec![
        // The old screen and the ROM. The half Page below them belongs to the RAM.
        (0xa_0000, 17),
        (0xc_0000, 18),
        // The firmware's tables, and everything up to the first controller.
        (0x1ffe_0000, 17),
        (0x2000_0000, 29),
        (0x4000_0000, 30),
        (0x8000_0000, 30),
        (0xc000_0000, 29),
        (0xe000_0000, 28),
        (0xf000_0000, 27),
        (0xf800_0000, 26),
        (0xfc00_0000, 25),
        (0xfe00_0000, 23),
        (0xfe80_0000, 22),
    ];
    // Between the two controllers.
    expected.extend((12..=20).map(|bits| (0xfec0_0000 + (1 << bits), bits)));
    expected.extend([(0xfef0_0000, 20), (0xff00_0000, 24)]);
    expected.extend((32..40).map(|bits| (1 << bits, bits)));
    assert_eq!(pieces(&memory, 150), expected);
    assert_eq!(memory.count(), expected.len());
}

/// "up to 128 gaps, in the order of their addresses".
#[test]
fn there_is_room_for_128_gaps() {
    let mut memory = DeviceMemory::new(1024 * PAGE);
    // Every second Page goes, the last one first. Each leaves a gap of one Page behind it.
    let mut expected: Vec<Piece> = Vec::new();
    for page in (0..127).rev() {
        assert_eq!(memory.keep((2 * page + 1) * PAGE, 1), Ok(()));
        expected.insert(0, (2 * page * PAGE, 12));
    }
    // Under Miri, looking for every piece would take half a minute.
    if !cfg!(miri) {
        let gaps = pieces(&memory, usize::MAX);
        assert_eq!(gaps[..127], expected);
    }
    // One more. Taking something away without a new gap still works.
    let mut full = without(1024 * PAGE, &[]);
    for page in 0..127 {
        full.keep((2 * page + 1) * PAGE, 1).unwrap();
    }
    assert_eq!(full.keep(1000 * PAGE, 24 * PAGE), Ok(()));
    assert_eq!(full.keep(0, PAGE), Ok(()));
    assert_eq!(full.keep(500 * PAGE, 1), Ok(()));
    assert!(full.keep(600 * PAGE, 1).is_err());
}

/// "Returns piece `index` in the order of addresses, without the smallest ones if there
/// are more than `most`."
#[test]
fn the_smallest_pieces_are_left_out() {
    // 1, 2, 4 and 8 Pages, a hole of one Page, and 15 more.
    let memory = without(32 * PAGE, &[(0, PAGE), (16 * PAGE, 17 * PAGE)]);
    let all = [
        (PAGE, 12),
        (2 * PAGE, 13),
        (4 * PAGE, 14),
        (8 * PAGE, 15),
        (17 * PAGE, 12),
        (18 * PAGE, 13),
        (20 * PAGE, 14),
        (24 * PAGE, 15),
    ];
    assert_eq!(pieces(&memory, 8), all);
    for (most, least) in [(6, 13), (4, 14), (2, 15)] {
        let left: Vec<Piece> = all.into_iter().filter(|(_, bits)| *bits >= least).collect();
        assert_eq!(pieces(&memory, most), left);
        // `count` tells how many there are, so that the kernel can say that it left
        // some out.
        assert_eq!(memory.count(), 8);
    }
    assert_eq!(pieces(&memory, 0), []);
    // Which of two equal ones goes is left open.
    let seven = pieces(&memory, 7);
    assert_eq!(seven.len(), 7);
    assert!(seven.is_sorted() && seven.iter().all(|piece| all.contains(piece)));
}

// Random memory maps, compared with a list of single Pages.

/// Cuts the Pages that are left into aligned powers of two, "like free RAM": from each
/// address, the largest one that starts there and fits.
fn cut(is_free: &[bool]) -> Vec<Piece> {
    let mut found = Vec::new();
    let mut page = 0;
    while page < is_free.len() {
        if !is_free[page] {
            page += 1;
            continue;
        }
        let free = is_free[page..].iter().take_while(|free| **free).count();
        let mut size = 1;
        while page.is_multiple_of(2 * size) && 2 * size <= free {
            size *= 2;
        }
        let bits = 12 + u8::try_from(size.ilog2()).unwrap();
        found.push((u64::try_from(page).unwrap() * PAGE, bits));
        page += size;
    }
    found
}

/// Up to 40 ranges in the first 2 MiB. Many start or end near the edge of a Page.
fn any_ranges() -> impl Strategy<Value = Vec<(u64, u64)>> {
    let near = |pages: u64| {
        let offset = prop_oneof![
            4 => Just(0_u64),
            1 => Just(1),
            1 => Just(PAGE - 1),
            2 => 0..PAGE,
        ];
        (0..pages, offset).prop_map(|(page, offset)| page * PAGE + offset)
    };
    let len = prop_oneof![6 => near(6), 2 => near(60), 1 => near(600)];
    let range = (near(520), len).prop_map(|(start, len)| (start, start + len.max(1)));
    prop::collection::vec(range, if cfg!(miri) { 0..4 } else { 0..40 })
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 2 } else { 1000 },
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn a_random_map_is_cut_like_single_pages(
        ranges in any_ranges(),
        pages in prop_oneof![Just(512_u64), 1..512_u64],
        most in 0..60_usize,
    ) {
        let memory = without(pages * PAGE, &ranges);
        let is_free: Vec<bool> = (0..pages)
            .map(|page| {
                let touches = |(start, end): &(u64, u64)| {
                    *start < (page + 1) * PAGE && page * PAGE < *end
                };
                !ranges.iter().any(touches)
            })
            .collect();
        let expected = cut(&is_free);
        prop_assert_eq!(memory.count(), expected.len());
        prop_assert_eq!(&pieces(&memory, usize::MAX), &expected);

        let left = pieces(&memory, most);
        prop_assert_eq!(left.len(), most.min(expected.len()));
        prop_assert!(left.is_sorted());
        prop_assert!(left.iter().all(|piece| expected.contains(piece)));
        let least = left.iter().map(|(_, bits)| *bits).min();
        let mut gone = expected.iter().filter(|piece| !left.contains(piece));
        prop_assert!(gone.all(|(_, bits)| Some(*bits) <= least || most == 0));
    }
}
