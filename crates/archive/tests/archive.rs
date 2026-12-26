//! Tests of `archive` with archives written by the crate, archives made by hand,
//! damaged ones and random bytes.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use std::collections::BTreeSet;

use archive::{Archive, Damaged, WriteError};
use proptest::prelude::*;
use proptest::test_runner::Config;

const HEADER: usize = 16;
const ENTRY: usize = 40;

/// A file to write: its name and its contents.
type File<'a> = (&'a str, &'a [u8]);

/// Writes an archive, over bytes that are not 0.
fn written(files: &[File<'_>]) -> Vec<u8> {
    let mut bytes = vec![0xaa; archive::size(files).unwrap()];
    archive::write(files, &mut bytes).unwrap();
    bytes
}

/// Returns the error for an archive, or `None` if it is accepted.
fn error(bytes: &[u8]) -> Option<Damaged> {
    Archive::new(bytes).err()
}

/// An entry as numbers and bytes, so that it can break every rule.
#[derive(Clone, Debug)]
struct Entry {
    name: [u8; 24],
    start: u64,
    length: u64,
}

impl Entry {
    fn new(name: &str, start: u64, length: u64) -> Self {
        let mut stored = [0; 24];
        stored[..name.len()].copy_from_slice(name.as_bytes());
        Self {
            name: stored,
            start,
            length,
        }
    }
}

/// Makes an archive of `size` bytes by hand. All files are full of zeros.
fn by_hand(entries: &[Entry], size: usize) -> Vec<u8> {
    let mut bytes = 0x6879_6c65_4100_0001_u64.to_le_bytes().to_vec();
    bytes.extend(u64::try_from(entries.len()).unwrap().to_le_bytes());
    for entry in entries {
        bytes.extend(entry.name);
        bytes.extend(entry.start.to_le_bytes());
        bytes.extend(entry.length.to_le_bytes());
    }
    assert!(bytes.len() <= size);
    bytes.resize(size, 0);
    bytes
}

/// Reads the number at `at`, which must be there.
fn number(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// Decides in another way than the crate whether `bytes` follow the
/// specification. The sums have 128 bits, so none of them overflows.
fn follows_the_rules(bytes: &[u8]) -> bool {
    if bytes.len() < HEADER || bytes[..8] != *b"\x01\x00\x00Aelyh" {
        return false;
    }
    let count = number(bytes, 8);
    if count > 256 {
        return false;
    }
    let count = usize::try_from(count).unwrap();
    let entries_end = HEADER + count * ENTRY;
    if bytes.len() < entries_end {
        return false;
    }
    let mut names = BTreeSet::new();
    let mut end = entries_end as u128;
    for entry in bytes[HEADER..entries_end].chunks(ENTRY) {
        let text = String::from_utf8_lossy(&entry[..24]).into_owned();
        let name = text.trim_end_matches('\0');
        let good = !name.is_empty() && name.chars().all(|c| ('!'..='~').contains(&c));
        let start = u128::from(number(entry, 24));
        let length = u128::from(number(entry, 32));
        if !good || !names.insert(name.to_owned()) || start % 4096 != 0 || start < end {
            return false;
        }
        end = start + length;
    }
    end == bytes.len() as u128
}

/// Checks that `bytes` are accepted exactly if they follow the rules, and that
/// then every file is where its entry says. Returns whether they are accepted.
fn check(bytes: &[u8]) -> bool {
    let archive = Archive::new(bytes);
    assert_eq!(archive.is_ok(), follows_the_rules(bytes), "{archive:?}");
    let Ok(archive) = archive else {
        return false;
    };
    let files: Vec<File<'_>> = archive.files().collect();
    assert_eq!(u64::try_from(files.len()).unwrap(), number(bytes, 8));
    for (index, (name, contents)) in files.iter().enumerate() {
        let entry = &bytes[HEADER + index * ENTRY..][..ENTRY];
        assert_eq!(&entry[..name.len()], name.as_bytes());
        let start = usize::try_from(number(entry, 24)).unwrap();
        let length = usize::try_from(number(entry, 32)).unwrap();
        assert_eq!(
            contents.as_ptr_range(),
            bytes[start..start + length].as_ptr_range()
        );
        let found = archive.file(name).unwrap();
        assert_eq!(found.as_ptr_range(), contents.as_ptr_range());
    }
    true
}

/// Checks that files are the same after writing and reading them, and that the
/// archive is as small as the format allows.
fn check_round_trip(files: &[File<'_>]) {
    let bytes = written(files);
    assert!(check(&bytes));
    let archive = Archive::new(&bytes).unwrap();
    assert!(archive.files().eq(files.iter().copied()));
    let mut used = HEADER + files.len() * ENTRY;
    let base = bytes.as_ptr().addr();
    for (_, contents) in archive.files() {
        let start = contents.as_ptr().addr() - base;
        assert_eq!(start, used.div_ceil(4096) * 4096);
        assert!(bytes[used..start].iter().all(|byte| *byte == 0));
        used = start + contents.len();
    }
    assert_eq!(bytes.len(), used);
}

/// Returns `count` different names.
fn names(count: usize) -> Vec<String> {
    (0..count).map(|number| format!("file-{number}")).collect()
}

/// The example of the specification, byte by byte.
#[test]
fn the_example_of_the_specification() {
    let (init, echo) = ([0x11; 9000], [0x22; 100]);
    let bytes = written(&[("init", &init), ("echo", &echo)]);
    let mut expected = vec![0; 16_484];
    expected[0..8].copy_from_slice(&[0x01, 0x00, 0x00, 0x41, 0x65, 0x6c, 0x79, 0x68]);
    expected[8] = 2;
    expected[16..20].copy_from_slice(b"init");
    expected[40..42].copy_from_slice(&[0x00, 0x10]); // 4,096
    expected[48..50].copy_from_slice(&[0x28, 0x23]); // 9,000
    expected[56..60].copy_from_slice(b"echo");
    expected[80..82].copy_from_slice(&[0x00, 0x40]); // 16,384
    expected[88] = 100;
    expected[4096..13_096].fill(0x11);
    expected[16_384..16_484].fill(0x22);
    let difference = (0..expected.len()).find(|at| bytes.get(*at) != Some(&expected[*at]));
    assert_eq!((difference, bytes.len()), (None, 16_484));

    let archive = Archive::new(&expected).unwrap();
    assert_eq!(archive.file("init"), Some(&init[..]));
    assert_eq!(archive.file("echo"), Some(&echo[..]));
    assert_eq!(archive.files().count(), 2);
}

#[test]
fn only_the_whole_name_finds_a_file() {
    let bytes = written(&[("init", b"1"), ("init2", b"2")]);
    let archive = Archive::new(&bytes).unwrap();
    let long = "i".repeat(25);
    for name in ["", "ini", "Init", "init\0", "init ", "init3", "\0", &long] {
        assert_eq!(archive.file(name), None, "{name:?}");
    }
    assert_eq!(archive.file("init2"), Some(&b"2"[..]));
}

/// Breaks one rule at a time. Without the change, each archive is accepted.
#[test]
fn each_broken_rule_is_reported() {
    let good = [Entry::new("a", 4096, 5000), Entry::new("b", 12_288, 10)];
    let size = 12_298;
    assert!(check(&by_hand(&good, size)));
    let change = |index: usize, change: fn(&mut Entry)| {
        let mut entries = good.clone();
        change(&mut entries[index]);
        by_hand(&entries, size)
    };
    let header = |at: usize, value: u64| {
        let mut bytes = by_hand(&good, size);
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        bytes
    };
    let cases = [
        (header(0, 0), Damaged::Format),
        (header(0, 0x6879_6c65_4100_0002), Damaged::Format),
        (header(8, 257), Damaged::TooManyFiles),
        (header(8, u64::MAX), Damaged::TooManyFiles),
        // The bytes of the first file become entries, but not names.
        (header(8, 3), Damaged::Name),
        // The second file and its entry are left over.
        (header(8, 1), Damaged::BytesLeftOver),
        (change(0, |e| e.name = [0; 24]), Damaged::Name),
        (change(1, |e| e.name[0] = b' '), Damaged::Name),
        (change(1, |e| e.name[2] = b'c'), Damaged::Name),
        (change(1, |e| e.name[23] = b'c'), Damaged::Name),
        (change(1, |e| e.name[0] = b'a'), Damaged::SameName),
        (change(0, |e| e.start = 4097), Damaged::Start),
        (change(1, |e| e.start = 12_289), Damaged::Start),
        (change(0, |e| e.start = 0), Damaged::Order),
        (change(1, |e| e.start = 8192), Damaged::Order),
        (change(1, |e| e.start = 4096), Damaged::Order),
        (change(0, |e| e.length = 8193), Damaged::Order),
        (change(0, |e| e.length = u64::MAX), Damaged::TooLarge),
        (change(0, |e| e.length = u64::MAX - 4095), Damaged::TooLarge),
        (change(0, |e| e.length = u64::MAX - 4096), Damaged::Order),
        (change(1, |e| e.length = u64::MAX), Damaged::TooLarge),
        (
            change(1, |e| e.start = u64::MAX - 4095),
            Damaged::BytesMissing,
        ),
        (change(1, |e| e.start = 16_384), Damaged::BytesMissing),
        (change(1, |e| e.length = 11), Damaged::BytesMissing),
        (change(1, |e| e.length = 9), Damaged::BytesLeftOver),
    ];
    for (index, (bytes, expected)) in cases.iter().enumerate() {
        assert_eq!(error(bytes), Some(*expected), "case {index}");
        assert!(!check(bytes));
    }
}

/// Breaks the order at the edges: with empty files, and with entries that reach
/// into the second 4,096 bytes.
#[test]
fn files_lie_after_the_entries_and_in_order() {
    let empty_first = |start| by_hand(&[Entry::new("a", 4096, 1), Entry::new("b", start, 0)], 8192);
    assert_eq!(error(&empty_first(8192)), None);
    // Its length is 0, but it still starts before the file ahead of it ends.
    assert_eq!(error(&empty_first(4096)), Some(Damaged::Order));
    let swapped = [Entry::new("a", 8192, 1), Entry::new("b", 4096, 1)];
    assert_eq!(error(&by_hand(&swapped, 8193)), Some(Damaged::Order));

    let empty_at = |count: usize, start| {
        let entries: Vec<Entry> = names(count)
            .iter()
            .map(|n| Entry::new(n, start, 0))
            .collect();
        by_hand(&entries, 8192)
    };
    // 102 entries end exactly at 4,096.
    assert_eq!(error(&empty_at(102, 8192)), None);
    assert_eq!(error(&empty_at(102, 4096)), Some(Damaged::BytesLeftOver));
    assert_eq!(error(&empty_at(103, 8192)), None);
    assert_eq!(error(&empty_at(103, 4096)), Some(Damaged::Order));
}

/// A writer may leave more room than it must, and nobody checks what is in it.
#[test]
fn gaps_can_have_any_size_and_contents() {
    let mut bytes = by_hand(
        &[Entry::new("a", 8192, 5), Entry::new("b", 20_480, 5)],
        20_485,
    );
    assert!(check(&bytes));
    for gap in [96..8192, 8197..20_480] {
        bytes[gap].fill(0xff);
    }
    assert!(check(&bytes));
}

#[test]
fn an_archive_that_ends_early_or_late_is_refused() {
    let mut bytes = written(&[("a", b"first"), ("b", b"second")]);
    for len in 0..bytes.len() {
        assert_eq!(
            error(&bytes[..len]),
            Some(Damaged::BytesMissing),
            "{len} bytes"
        );
    }
    bytes.push(0);
    assert_eq!(error(&bytes), Some(Damaged::BytesLeftOver));
    let mut empty = written(&[]);
    assert_eq!(empty.len(), 16);
    assert_eq!(error(&empty), None);
    empty.push(0);
    assert_eq!(error(&empty), Some(Damaged::BytesLeftOver));
}

/// Tries every byte at every position of names of every length.
#[test]
fn names_follow_the_rules() {
    for len in 0..=24 {
        for at in 0..24 {
            for byte in 0..=u8::MAX {
                let mut entry = Entry::new(&"x".repeat(len), 4096, 0);
                entry.name[at] = byte;
                // What follows from the rules for a name that was good before.
                let good = match byte {
                    0 => at + 1 == len && at > 0 || at >= len && len > 0,
                    b'!'..=b'~' => at <= len,
                    _ => false,
                };
                let expected = (!good).then_some(Damaged::Name);
                assert_eq!(
                    error(&by_hand(&[entry], 4096)),
                    expected,
                    "{byte} at {at} of {len}"
                );
            }
        }
    }
}

/// Tries every character at each end of a name.
#[test]
fn the_writer_refuses_what_a_reader_would_refuse() {
    for character in (0..=0x2ff).filter_map(char::from_u32) {
        for name in [format!("{character}x"), format!("x{character}")] {
            let good = ('!'..='~').contains(&character);
            let expected = if good {
                Ok(4097)
            } else {
                Err(WriteError::Name)
            };
            assert_eq!(archive::size(&[(&name, b"1")]), expected, "{name:?}");
        }
    }
    let refused = |files: &[File<'_>], expected| {
        assert_eq!(archive::size(files), Err(expected));
        let mut room = [0xaa; 9000];
        assert_eq!(archive::write(files, &mut room), Err(expected));
        assert!(room.iter().all(|byte| *byte == 0xaa));
    };
    refused(&[("", b"")], WriteError::Name);
    refused(&[(&"x".repeat(25), b"")], WriteError::Name);
    refused(
        &[("a", b"1"), ("b", b""), ("a", b"2")],
        WriteError::SameName,
    );
    check_round_trip(&[("x", b"1"), (&"x".repeat(24), b"24")]);
}

#[test]
fn the_room_must_have_the_right_size() {
    for len in [0, 15, 16, 4096, 4098, 9000] {
        let mut room = vec![0xaa; len];
        let result = archive::write(&[("a", b"1")], &mut room);
        assert_eq!(result, Err(WriteError::WrongRoom));
        assert!(room.iter().all(|byte| *byte == 0xaa));
    }
}

/// Writes and reads archives with every possible number of files.
#[test]
fn an_archive_has_0_to_256_files() {
    let names = names(257);
    let files: Vec<File<'_>> = names.iter().map(|n| (n.as_str(), n.as_bytes())).collect();
    for count in 0..=256 {
        check_round_trip(&files[..count]);
    }
    let start_of_first = |count: usize| number(&written(&files[..count]), 40);
    // 102 entries end exactly at 4,096.
    assert_eq!([102, 103].map(start_of_first), [4096, 8192]);
    assert_eq!(archive::size(&files), Err(WriteError::TooManyFiles));
    assert_eq!(
        archive::write(&files, &mut []),
        Err(WriteError::TooManyFiles)
    );
    // The same number, in an archive that is good apart from that.
    let entries: Vec<Entry> = names.iter().map(|n| Entry::new(n, 12_288, 0)).collect();
    assert_eq!(error(&by_hand(&entries[..256], 12_288)), None);
    assert_eq!(
        error(&by_hand(&entries, 12_288)),
        Some(Damaged::TooManyFiles)
    );
}

/// Writes and reads up to 4 files, each with every length at which something
/// changes. This has empty files at the start, in the middle and at the end.
#[test]
fn every_order_of_special_lengths_works() {
    const LENGTHS: [usize; 5] = [0, 1, 4095, 4096, 4097];
    let contents = [[1; 4097], [2; 4097], [3; 4097], [4; 4097]];
    let names = ["a", "b", "c", "d"];
    for count in 0..=4 {
        for mut choice in 0..LENGTHS.len().pow(count) {
            let mut files: Vec<File<'_>> = Vec::new();
            for (name, contents) in names.iter().zip(&contents).take(count as usize) {
                files.push((name, &contents[..LENGTHS[choice % LENGTHS.len()]]));
                choice /= LENGTHS.len();
            }
            check_round_trip(&files);
        }
    }
}

/// Tries every value for every byte of the header and the entries, and one for
/// every other byte.
#[test]
fn single_changes_never_panic() {
    let mut bytes = written(&[("a", b"first"), ("b", b""), ("c", b"third")]);
    let entries_end = HEADER + 3 * ENTRY;
    let mut accepted = 0;
    for at in 0..entries_end {
        let before = bytes[at];
        for value in 0..=u8::MAX {
            bytes[at] = value;
            accepted += u32::from(check(&bytes));
        }
        bytes[at] = before;
    }
    // At least the unchanged ones, and other letters as names.
    assert!(accepted > 300, "{accepted}");
    for at in entries_end..bytes.len() {
        bytes[at] ^= 0xff;
        assert!(check(&bytes));
    }
}

/// Numbers at which something changes, and any others.
fn any_number() -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => (0..6_u64).prop_map(|page| page * 4096),
        4 => 0..5000_u64,
        1 => prop::sample::select(vec![u64::MAX, u64::MAX - 4095, 1 << 63]),
        1 => any::<u64>(),
    ]
}

/// Archives that are good, or nearly so: each file starts one to three times
/// 4,096 bytes after the last one, and few numbers are wrong.
fn any_archive() -> impl Strategy<Value = Vec<u8>> {
    let wrong = || prop::option::weighted(0.05, any_number());
    let file = ("[a-c]{1,2}", 0..4097_u64, 0..3_u64, wrong(), wrong());
    let files = prop::collection::vec(file, 0..5);
    (files, prop::option::weighted(0.1, 0..30_000_usize)).prop_map(|(files, wrong_size)| {
        let mut end = u64::try_from(HEADER + files.len() * ENTRY).unwrap();
        let mut entries = Vec::new();
        for (name, length, gap, wrong_start, wrong_length) in files {
            let start = end.next_multiple_of(4096) + gap * 4096;
            end = start + length;
            let start = wrong_start.unwrap_or(start);
            entries.push(Entry::new(&name, start, wrong_length.unwrap_or(length)));
        }
        let least = HEADER + entries.len() * ENTRY;
        let size = wrong_size.unwrap_or(usize::try_from(end).unwrap());
        by_hand(&entries, size.max(least))
    })
}

proptest! {
    #![proptest_config(Config {
        cases: 2000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn files_are_read_as_they_were_written(
        files in prop::collection::btree_map(
            "[!-~]{1,24}",
            prop::collection::vec(any::<u8>(), 0..9000),
            0..8,
        ),
    ) {
        let files: Vec<File<'_>> = files.iter().map(|(n, c)| (n.as_str(), &c[..])).collect();
        check_round_trip(&files);
    }

    #[test]
    fn random_bytes_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..300),
        count in prop::option::of(0..8_u8),
    ) {
        let mut bytes = bytes;
        // Often the header is right.
        if let (Some(count), Some(header)) = (count, bytes.get_mut(..16)) {
            header.copy_from_slice(&by_hand(&[], 16));
            header[8] = count;
        }
        check(&bytes);
    }

    #[test]
    fn exactly_the_good_archives_are_accepted(bytes in any_archive()) {
        check(&bytes);
    }
}

/// The last random test would prove little if nearly every archive were refused,
/// or none.
#[test]
fn random_archives_are_often_good_and_often_not() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    let mut runner = TestRunner::deterministic();
    let mut accepted = 0;
    for _ in 0..2000 {
        let bytes = any_archive().new_tree(&mut runner).unwrap().current();
        accepted += u32::from(check(&bytes));
    }
    assert!((400..1600).contains(&accepted), "{accepted} of 2000");
}
