//! Tests of `kcore::elf` with files made by hand, damaged files and random bytes.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use kcore::boot::BootError;
use kcore::elf::{Program, Segment};
use proptest::prelude::*;
use proptest::test_runner::Config;

const HEADER: usize = 64;
const ENTRY: usize = 56;

const LOWEST: u64 = 0x1000;
const LIMIT: u64 = 0x7fff_0000_0000;

const EXECUTE: u32 = 1;
const WRITE: u32 = 2;
const READ: u32 = 4;

/// An entry of the segment table, with the fields in the order of the file.
#[derive(Clone, Copy, Debug)]
struct Entry {
    kind: u32,
    flags: u32,
    offset: u64,
    address: u64,
    size_in_file: u64,
    size: u64,
}

impl Entry {
    /// An entry that loads `size` bytes to `address`, and has none in the file.
    const fn empty(flags: u32, address: u64, size: u64) -> Self {
        Self {
            kind: 1,
            flags,
            offset: 0,
            address,
            size_in_file: 0,
            size,
        }
    }

    fn write(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(self.kind.to_le_bytes());
        bytes.extend(self.flags.to_le_bytes());
        // The physical address and the alignment, which nobody looks at, are the
        // first number after `address` and the last one.
        for number in [
            self.offset,
            self.address,
            0xbad,
            self.size_in_file,
            self.size,
            0xbad,
        ] {
            bytes.extend(number.to_le_bytes());
        }
        assert_eq!(bytes.len(), ENTRY);
        bytes
    }
}

/// Writes a header, the table directly after it, and then `contents`.
fn file(entry: u64, table: &[Entry], contents: &[u8]) -> Vec<u8> {
    let mut bytes = b"\x7fELF\x02\x01\x01".to_vec();
    bytes.resize(16, 0);
    bytes.extend(2_u16.to_le_bytes()); // A program with fixed addresses.
    bytes.extend(62_u16.to_le_bytes()); // For x86-64.
    bytes.extend(1_u32.to_le_bytes()); // The version.
    bytes.extend(entry.to_le_bytes());
    bytes.extend(64_u64.to_le_bytes()); // Where the table starts.
    bytes.extend(0_u64.to_le_bytes()); // The list of sections.
    bytes.extend(0_u32.to_le_bytes()); // Flags of the processor.
    bytes.extend(64_u16.to_le_bytes()); // The size of this header.
    bytes.extend(56_u16.to_le_bytes()); // The size of an entry.
    bytes.extend(u16::try_from(table.len()).unwrap().to_le_bytes());
    bytes.resize(HEADER, 0); // Three more fields about sections.
    for entry in table {
        bytes.extend(entry.write());
    }
    bytes.extend(contents);
    bytes
}

/// Where the contents of a file with `entries` entries start.
fn contents_at(entries: usize) -> u64 {
    u64::try_from(HEADER + entries * ENTRY).unwrap()
}

const CODE: [u8; 5] = [0x90, 0x90, 0x90, 0xeb, 0xfe];
const DATA: [u8; 3] = [7, 8, 9];

/// Code at 0x40_0000, something that is not loaded, and variables at 0x40_1000.
/// The first instruction is the second byte of the code.
fn program() -> Vec<u8> {
    let start = contents_at(3);
    let table = [
        Entry {
            kind: 1,
            flags: READ | EXECUTE,
            offset: start,
            address: 0x40_0000,
            size_in_file: 5,
            size: 5,
        },
        // 0x6474e551 is a note about the stack, which linkers often add.
        Entry {
            kind: 0x6474_e551,
            flags: READ | WRITE | EXECUTE,
            offset: u64::MAX,
            address: 3,
            size_in_file: u64::MAX,
            size: 1,
        },
        Entry {
            kind: 1,
            flags: READ | WRITE,
            offset: start + 5,
            address: 0x40_1000,
            size_in_file: 3,
            size: 0x2345,
        },
    ];
    file(0x40_0001, &table, &[&CODE[..], &DATA[..]].concat())
}

/// Returns the error for a file, or `None` if it is accepted.
fn error(file: &[u8]) -> Option<BootError> {
    Program::new(file).err()
}

/// Returns `program()` with `new` written over the bytes at `at`.
fn damaged(at: usize, new: &[u8]) -> Vec<u8> {
    let mut file = program();
    file[at..at + new.len()].copy_from_slice(new);
    file
}

/// Checks the rules in `docs/design/boot.md` for a file that was accepted.
fn check_accepted(file: &[u8], program: &Program<'_>) {
    let mut segments: Vec<Segment<'_>> = Vec::new();
    while let Some(segment) = program.segment(segments.len()) {
        segments.push(segment);
    }
    assert_eq!(program.segment(segments.len() + 1), None);
    assert_eq!(program.segment(usize::MAX), None);
    let mut entry_found = false;
    for (index, segment) in segments.iter().enumerate() {
        let end = segment.address.checked_add(segment.size).unwrap();
        assert_eq!(segment.address % 4096, 0);
        assert!(segment.address >= LOWEST && end <= LIMIT);
        assert!(segment.size >= 1);
        assert!(u64::try_from(segment.bytes.len()).unwrap() <= segment.size);
        assert!(!(segment.writable && segment.executable));
        if !segment.bytes.is_empty() {
            let (all, part) = (file.as_ptr_range(), segment.bytes.as_ptr_range());
            assert!(all.start <= part.start && part.end <= all.end);
        }
        for other in &segments[..index] {
            let (first, last) = (segment.address / 4096, (end - 1) / 4096);
            let other_end = other.address + other.size;
            let (other_first, other_last) = (other.address / 4096, (other_end - 1) / 4096);
            assert!(last < other_first || other_last < first);
        }
        entry_found |= segment.executable && (segment.address..end).contains(&program.entry());
    }
    assert!(entry_found);
}

#[test]
fn a_program_is_read_as_it_was_written() {
    let file = program();
    let program = Program::new(&file).unwrap();
    assert_eq!(program.entry(), 0x40_0001);
    let code = Segment {
        address: 0x40_0000,
        bytes: &CODE,
        size: 5,
        writable: false,
        executable: true,
    };
    let data = Segment {
        address: 0x40_1000,
        bytes: &DATA,
        size: 0x2345,
        writable: true,
        executable: false,
    };
    // The entry between them loads nothing and does not count.
    assert_eq!(program.segment(0), Some(code));
    assert_eq!(program.segment(1), Some(data));
    assert_eq!(program.segment(2), None);
    check_accepted(&file, &program);
}

#[test]
fn a_file_can_start_at_any_address() {
    let file = program();
    for shift in 0..8 {
        let mut buffer = vec![0xff; shift];
        buffer.extend(&file);
        assert_eq!(error(&buffer[shift..]), None);
    }
}

#[test]
fn a_file_that_ends_early_is_refused() {
    let file = program();
    for len in 0..file.len() {
        let expected = if len < 4 {
            BootError::NotElf
        } else {
            BootError::CutShort
        };
        assert_eq!(error(&file[..len]), Some(expected), "{len} bytes");
    }
}

/// Damages each field of the header. A field that the kernel does not use may
/// have any value.
#[test]
#[cfg_attr(miri, ignore = "many files, and `elf.rs` has no unsafe code")]
fn each_field_of_the_header_is_checked_or_not_used() {
    let refused: [(usize, &[u8], BootError); 21] = [
        (0, &[0], BootError::NotElf),
        (1, b"elf", BootError::NotElf),
        (4, &[1], BootError::Not64Bit),
        (4, &[0], BootError::Not64Bit),
        (5, &[2], BootError::NotLittleEndian),
        (6, &[0], BootError::UnknownVersion),
        // 1 is an unlinked file, 3 a library or a program without fixed addresses.
        (16, &[1], BootError::NotFixedAddress),
        (16, &[3], BootError::NotFixedAddress),
        (17, &[1], BootError::NotFixedAddress),
        // 3 is 32-bit x86, and 183 is 64-bit ARM.
        (18, &[3], BootError::WrongProcessor),
        (18, &[183], BootError::WrongProcessor),
        (20, &[2], BootError::UnknownVersion),
        (
            24,
            &0x40_0005_u64.to_le_bytes(),
            BootError::EntryNotExecutable,
        ),
        (
            24,
            &0x3f_ffff_u64.to_le_bytes(),
            BootError::EntryNotExecutable,
        ),
        (
            24,
            &0x40_1000_u64.to_le_bytes(),
            BootError::EntryNotExecutable,
        ),
        (32, &u64::MAX.to_le_bytes(), BootError::CutShort),
        (32, &(u64::MAX - 55).to_le_bytes(), BootError::CutShort),
        (54, &[32], BootError::WrongEntrySize),
        (54, &[0], BootError::WrongEntrySize),
        (56, &[0], BootError::EntryNotExecutable),
        (56, &[0xff, 0xff], BootError::CutShort),
    ];
    for (at, new, expected) in refused {
        assert_eq!(error(&damaged(at, new)), Some(expected), "{new:x?} at {at}");
    }
    // The system and its version, padding, sections, processor flags, the size of
    // the header, and three more fields about sections.
    for unused in [7..16, 40..48, 48..52, 52..54, 58..64] {
        let new = vec![0xff; unused.len()];
        assert_eq!(error(&damaged(unused.start, &new)), None, "{unused:?}");
    }
}

/// Damages each field of the entry for the variables, which is the last one.
#[test]
#[cfg_attr(miri, ignore = "many files, and `elf.rs` has no unsafe code")]
fn each_field_of_a_segment_is_checked_or_not_used() {
    let entry = HEADER + 2 * ENTRY;
    let number = |at: usize, value: u64| damaged(entry + at, &value.to_le_bytes());
    let refused = [
        // Only its flags differ from code.
        (damaged(entry + 4, &[7]), BootError::WritableAndExecutable),
        (damaged(entry + 4, &[3]), BootError::WritableAndExecutable),
        (number(8, contents_at(3) + 6), BootError::CutShort),
        (number(8, u64::MAX), BootError::CutShort),
        (number(8, u64::MAX - 2), BootError::CutShort),
        (number(16, 0x40_1001), BootError::SegmentNotAligned),
        (number(16, 0x40_1800), BootError::SegmentNotAligned),
        (number(16, 0), BootError::SegmentOutOfRange),
        (number(16, LIMIT - 0x2000), BootError::SegmentOutOfRange),
        (number(16, u64::MAX - 0xfff), BootError::SegmentOutOfRange),
        (number(16, 0x40_0000), BootError::SegmentsOverlap),
        // It ends in the page of the code.
        (number(16, 0x3f_e000), BootError::SegmentsOverlap),
        (number(32, 4), BootError::CutShort),
        (number(32, 0x2345), BootError::CutShort),
        (number(32, 0x2346), BootError::SegmentTooSmall),
        (number(32, u64::MAX), BootError::SegmentTooSmall),
        (number(40, 2), BootError::SegmentTooSmall),
        (number(40, 0), BootError::SegmentTooSmall),
        (number(40, u64::MAX), BootError::SegmentOutOfRange),
        (
            number(40, LIMIT - 0x40_1000 + 1),
            BootError::SegmentOutOfRange,
        ),
    ];
    for (index, (file, expected)) in refused.iter().enumerate() {
        assert_eq!(error(file), Some(*expected), "case {index}");
    }
    let accepted = [
        // An entry of another kind loads nothing, whatever it says.
        damaged(entry, &[2]),
        damaged(entry + 4, &[0]),
        damaged(entry + 4, &[4, 0xff, 0xff, 0xff]),
        number(8, 0),
        number(16, LOWEST),
        number(16, LIMIT - 0x3000),
        number(24, u64::MAX),
        number(32, 0),
        number(40, 3),
        number(40, LIMIT - 0x40_1000),
        number(48, 0),
    ];
    for (index, file) in accepted.iter().enumerate() {
        let program = Program::new(file);
        assert!(program.is_ok(), "case {index}: {program:?}");
        check_accepted(file, &program.unwrap());
    }
}

/// The table can be anywhere in the file, and segments in any order.
#[test]
fn the_order_in_the_file_does_not_matter() {
    let code = Entry::empty(EXECUTE, 0x5000, 0x1000);
    let table = [
        Entry::empty(READ, 0x6000, 1),
        code,
        Entry::empty(READ, 0x4000, 0x1000),
    ];
    assert_eq!(error(&file(0x5fff, &table, &[])), None);
    let reversed: Vec<_> = table.into_iter().rev().collect();
    assert_eq!(error(&file(0x5fff, &reversed, &[])), None);

    // The table moves to an odd place at the end of the file.
    let mut moved = file(0x5000, &[], &[0xff; 3]);
    moved.extend(code.write());
    moved[32] = 67;
    moved[56] = 1;
    assert_eq!(error(&moved), None);
}

/// A segment without bytes in the file may give any offset, and one without bytes
/// in RAM is no segment at all.
#[test]
fn empty_segments_are_harmless() {
    let code = Entry::empty(EXECUTE, 0x5000, 1);
    let nowhere = Entry {
        offset: u64::MAX,
        ..code
    };
    assert_eq!(error(&file(0x5000, &[nowhere], &[])), None);
    let nothing = Entry::empty(WRITE | EXECUTE, 3, 0);
    let bytes = file(0x5000, &[nothing, code, nothing], &[]);
    let program = Program::new(&bytes).unwrap();
    assert_eq!(program.segment(0).unwrap().address, 0x5000);
    assert_eq!(program.segment(1), None);
    let only_nothing = file(3, &[nothing], &[]);
    assert_eq!(error(&only_nothing), Some(BootError::EntryNotExecutable));
}

#[test]
fn segments_in_the_same_page_are_refused() {
    let code = Entry::empty(EXECUTE, 0x5000, 0x1001);
    let same = Some(BootError::SegmentsOverlap);
    // The code uses one byte of the page at 0x6000.
    let after = Entry::empty(READ, 0x6000, 1);
    assert_eq!(error(&file(0x5000, &[code, after], &[])), same);
    assert_eq!(error(&file(0x5000, &[after, code], &[])), same);
    let around = Entry::empty(READ, 0x1000, 0x10_0000);
    assert_eq!(error(&file(0x5000, &[around, code], &[])), same);
    // Not only neighbours in the table are compared.
    let other = Entry::empty(READ, 0x9000, 1);
    assert_eq!(error(&file(0x5000, &[code, other, after], &[])), same);
    let next = Entry::empty(READ, 0x7000, 1);
    assert_eq!(error(&file(0x5000, &[code, next], &[])), None);
}

/// Numbers at which something changes, and any others.
fn any_number() -> impl Strategy<Value = u64> {
    let special = prop::sample::select(vec![
        0,
        1,
        LOWEST,
        0x40_0000,
        0x40_1000,
        0x40_2000,
        LIMIT - 0x1000,
        LIMIT,
        u64::MAX - 0xfff,
        u64::MAX,
    ]);
    prop_oneof![
        4 => special,
        3 => (0..0x1000_u64).prop_map(|page| page << 12),
        3 => 0..400_u64,
        1 => any::<u64>(),
    ]
}

/// Entries that could be right, with a few numbers that are not.
fn any_entry() -> impl Strategy<Value = Entry> {
    let kind = prop_oneof![9 => Just(1), 1 => any::<u32>()];
    let flags = prop_oneof![9 => prop::sample::select(vec![1, 2, 4, 5, 6]), 1 => any::<u32>()];
    let small = || prop_oneof![19 => 0..150_u64, 1 => any_number()];
    let address = prop_oneof![19 => (1..24_u64).prop_map(|page| page << 12), 1 => any_number()];
    let size = prop_oneof![19 => 100..0x2800_u64, 1 => any_number()];
    (kind, flags, small(), address, small(), size).prop_map(
        |(kind, flags, offset, address, size_in_file, size)| Entry {
            kind,
            flags,
            offset,
            address,
            size_in_file,
            size,
        },
    )
}

/// Files with up to 3 segments. The first instruction is mostly near the start of
/// one of them.
fn any_file() -> impl Strategy<Value = Vec<u8>> {
    let table = prop::collection::vec(any_entry(), 0..4);
    let entry = (any::<prop::sample::Index>(), 0..200_u64, any_number());
    (table, entry).prop_map(|(table, (index, offset, other))| {
        let entry = if table.is_empty() {
            other
        } else {
            index.get(&table).address.saturating_add(offset)
        };
        file(entry, &table, &[0xcc; 100])
    })
}

/// Reads a file and checks the result, if there is one.
fn read(file: &[u8]) {
    if let Ok(program) = Program::new(file) {
        check_accepted(file, &program);
    }
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 1 } else { 4000 },
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn arbitrary_bytes_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..300),
        starts_well in any::<bool>(),
    ) {
        let mut file = bytes;
        if starts_well {
            // Everything up to the version is right.
            let start = &program()[..24];
            let len = file.len().min(24);
            file[..len].copy_from_slice(&start[..len]);
        }
        read(&file);
    }

    #[test]
    fn damaged_bytes_never_panic(
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..4),
        numbers in prop::collection::vec((4..29_usize, any_number()), 0..3),
        len in any::<prop::sample::Index>(),
        cut in prop::bool::weighted(0.1),
    ) {
        let mut file = program();
        for (at, value) in numbers {
            // Every number of 8 bytes in the header and the table is at a multiple
            // of 8.
            file[at * 8..at * 8 + 8].copy_from_slice(&value.to_le_bytes());
        }
        for (at, value) in changes {
            let at = at.index(file.len());
            file[at] = value;
        }
        if cut {
            file.truncate(len.index(file.len()));
        }
        read(&file);
    }

    #[test]
    fn accepted_segments_meet_the_rules(file in any_file()) {
        read(&file);
    }
}

/// The random tests above would prove nothing if every file were refused.
#[test]
#[cfg_attr(miri, ignore = "needs many files, and Miri is slow")]
fn random_files_are_accepted_often_enough() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    let mut runner = TestRunner::deterministic();
    let mut accepted = 0;
    for _ in 0..2000 {
        let file = any_file().new_tree(&mut runner).unwrap().current();
        accepted += u32::from(Program::new(&file).is_ok());
    }
    assert!(
        accepted >= 200,
        "only {accepted} of 2000 files were accepted"
    );
}
