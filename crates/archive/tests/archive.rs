//! Tests of `archive` against `docs/spec/archive.md`: archives written by the
//! crate, archives made by hand, damaged ones and random ones.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use archive::{Archive, Contents, Damaged, WriteError};
use proptest::prelude::*;
use proptest::test_runner::Config;

const HEADER: usize = 24;
const ENTRY: usize = 24;
const FORMAT: u64 = 0x6879_6c65_4100_0002;

/// What to write: names and contents.
type Input<'a> = Vec<(&'a str, Contents<'a>)>;

/// An entry to build by hand. Nothing about it has to follow a rule.
#[derive(Clone, Debug)]
struct Item {
    name: Vec<u8>,
    kind: u32,
    data: Vec<u8>,
}

fn item(name: impl AsRef<[u8]>, kind: u32, data: impl AsRef<[u8]>) -> Item {
    Item {
        name: name.as_ref().to_vec(),
        kind,
        data: data.as_ref().to_vec(),
    }
}

fn file(name: impl AsRef<[u8]>, data: impl AsRef<[u8]>) -> Item {
    item(name, 1, data)
}

fn link(name: impl AsRef<[u8]>, target: impl AsRef<[u8]>) -> Item {
    item(name, 2, target)
}

/// Returns files of length 0 with these names, in this order.
fn empty_files<N: AsRef<[u8]>>(names: &[N]) -> Vec<Item> {
    names.iter().map(|name| file(name, b"")).collect()
}

/// A writer of its own: lays the items out as the page says, in the order given,
/// and checks nothing.
fn built(items: &[Item]) -> Vec<u8> {
    let names: usize = items.iter().map(|item| item.name.len()).sum();
    let mut bytes = Vec::new();
    for number in [FORMAT, items.len() as u64, names as u64] {
        bytes.extend(number.to_le_bytes());
    }
    let mut end = HEADER + items.len() * ENTRY + names;
    let mut starts = Vec::new();
    for item in items {
        let start = end.next_multiple_of(4096);
        end = start + item.data.len();
        starts.push(start);
        bytes.extend((start as u64).to_le_bytes());
        bytes.extend((item.data.len() as u64).to_le_bytes());
        bytes.extend(u32::try_from(item.name.len()).unwrap().to_le_bytes());
        bytes.extend(item.kind.to_le_bytes());
    }
    for item in items {
        bytes.extend(&item.name);
    }
    for (item, start) in items.iter().zip(starts) {
        bytes.resize(start, 0);
        bytes.extend(&item.data);
    }
    bytes
}

/// Where the fields of entry `index` are.
fn start_at(index: usize) -> usize {
    HEADER + index * ENTRY
}

fn length_at(index: usize) -> usize {
    start_at(index) + 8
}

fn name_length_at(index: usize) -> usize {
    start_at(index) + 16
}

fn kind_at(index: usize) -> usize {
    start_at(index) + 20
}

/// Returns a copy with another number of 64 bits at `at`.
fn with(bytes: &[u8], at: usize, value: u64) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    bytes
}

/// Returns a copy with another number of 32 bits at `at`.
fn with_short(bytes: &[u8], at: usize, value: u32) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    bytes
}

/// Returns the error for an archive, or `None` if it is accepted.
fn error(bytes: &[u8]) -> Option<Damaged> {
    Archive::new(bytes).err()
}

/// Checks that an archive that breaks several rules is refused for one of them.
fn refused_for_one_of(bytes: &[u8], rules: &[Damaged]) {
    let found = error(bytes);
    assert!(
        found.is_some_and(|found| rules.contains(&found)),
        "{found:?} is none of {rules:?}"
    );
}

/// Writes an archive, over bytes that are not 0.
fn written(files: &[(&str, Contents<'_>)]) -> Vec<u8> {
    let mut bytes = vec![0xaa; archive::size(files).unwrap()];
    archive::write(files, &mut bytes).unwrap();
    bytes
}

/// Checks that the writer refuses these files and writes nothing.
fn writer_refuses(files: &[(&str, Contents<'_>)], expected: WriteError) {
    assert_eq!(archive::size(files), Err(expected));
    let mut room = [0xaa; 9000];
    assert_eq!(archive::write(files, &mut room), Err(expected));
    assert!(room.iter().all(|byte| *byte == 0xaa));
}

/// The rule for a name, written as plainly as possible.
fn good_name(name: &[u8]) -> bool {
    (1..=255).contains(&name.len())
        && name.iter().all(|b| (b'!'..=b'~').contains(b) && *b != b':')
        && name
            .split(|b| *b == b'/')
            .all(|part| !part.is_empty() && part != b"." && part != b"..")
}

fn good_target(target: &[u8]) -> bool {
    (1..=1024).contains(&target.len())
        && std::str::from_utf8(target).is_ok()
        && !target.contains(&0)
}

/// Whether `inner` lies in a folder that has the name `folder`.
fn lies_in(inner: &[u8], folder: &[u8]) -> bool {
    inner.len() > folder.len() && inner.starts_with(folder) && inner[folder.len()] == b'/'
}

/// The rules about several names, each checked against all others: the order,
/// no two the same, and no name is a folder of another.
fn broken_between_names(names: &[&[u8]]) -> Vec<Damaged> {
    let mut broken = Vec::new();
    for (at, name) in names.iter().enumerate() {
        for later in &names[at + 1..] {
            if name == later {
                broken.push(Damaged::SameName);
            }
            if name > later {
                broken.push(Damaged::NameOrder);
            }
            if lies_in(name, later) || lies_in(later, name) {
                broken.push(Damaged::Folder);
            }
        }
    }
    broken
}

/// One entry as the model reads it: name, kind, and where the contents are.
type Found = (Vec<u8>, u32, Range<usize>);

/// All rules of the page, apart from bytes that are 0. Returns the entries of a
/// good archive.
fn model(bytes: &[u8]) -> Option<Vec<Found>> {
    let number = |at: usize, size: usize| {
        let mut all = [0; 8];
        all[..size].copy_from_slice(bytes.get(at..at + size)?);
        Some(u64::from_le_bytes(all))
    };
    let size = |value: u64| usize::try_from(value).ok();
    if number(0, 8)? != FORMAT {
        return None;
    }
    let count = size(number(8, 8)?).filter(|count| *count <= 4096)?;
    let names_size = number(16, 8)?;
    let mut name_at = HEADER + count * ENTRY;
    let mut entries = Vec::new();
    let mut end = 0;
    let mut sum = 0;
    for index in 0..count {
        let start = size(number(start_at(index), 8)?)?;
        let length = size(number(length_at(index), 8)?)?;
        let name_length = size(number(name_length_at(index), 4)?)?;
        let kind = u32::try_from(number(kind_at(index), 4)?).ok()?;
        let name = bytes.get(name_at..name_at.checked_add(name_length)?)?;
        name_at += name_length;
        sum += name_length as u64;
        entries.push((name.to_vec(), kind, start..start.checked_add(length)?));
    }
    if sum != names_size {
        return None;
    }
    let names: Vec<&[u8]> = entries.iter().map(|entry| &entry.0[..]).collect();
    if !broken_between_names(&names).is_empty() {
        return None;
    }
    for (name, kind, range) in &entries {
        let data = bytes.get(range.clone())?;
        let good = match kind {
            1 => true,
            2 => good_target(data),
            _ => false,
        };
        if !good || !good_name(name) || range.start % 4096 != 0 || range.start < end.max(name_at) {
            return None;
        }
        end = range.end;
    }
    let size = if count == 0 { HEADER } else { end };
    (size == bytes.len()).then_some(entries)
}

/// Checks that `bytes` are accepted exactly if they follow the rules, and that
/// then every file and link is where its entry says. Returns whether they are
/// accepted.
fn check(bytes: &[u8]) -> bool {
    let archive = Archive::new(bytes);
    let expected = model(bytes);
    assert_eq!(archive.is_ok(), expected.is_some(), "{:?}", archive.err());
    let (Ok(archive), Some(expected)) = (archive, expected) else {
        return false;
    };
    let entries: Input<'_> = archive.entries().collect();
    assert_eq!(entries.len(), expected.len());
    let mut files = Vec::new();
    for ((name, contents), (model_name, kind, range)) in entries.iter().zip(expected) {
        assert_eq!(name.as_bytes(), model_name);
        let data = match contents {
            Contents::File(data) => {
                assert_eq!(kind, 1);
                assert_eq!(archive.file(name), Some(*data));
                files.push((*name, *data));
                *data
            }
            Contents::Link(target) => {
                assert_eq!(kind, 2);
                assert_eq!(archive.file(name), None);
                target.as_bytes()
            }
        };
        assert_eq!(data.as_ptr_range(), bytes[range].as_ptr_range());
    }
    assert!(archive.files().eq(files));
    true
}

/// Checks that the writer sorts the files, lays them out as close together as
/// the page allows, with 0 in the gaps, and that the reader gives them back.
fn check_round_trip(files: &[(&str, Contents<'_>)]) {
    let bytes = written(files);
    assert!(check(&bytes));
    let mut sorted = files.to_vec();
    sorted.sort_by_key(|(name, _)| name.as_bytes());
    let items: Vec<Item> = sorted
        .iter()
        .map(|(name, contents)| match contents {
            Contents::File(data) => file(name, data),
            Contents::Link(target) => link(name, target),
        })
        .collect();
    let mut expected = built(&items);
    if files.is_empty() {
        expected.truncate(HEADER);
    }
    assert!(bytes == expected, "not laid out as expected: {sorted:?}");
    assert!(Archive::new(&bytes).unwrap().entries().eq(sorted));
}

#[test]
fn the_numbers_of_the_page() {
    assert_eq!(archive::FORMAT, FORMAT);
    assert_eq!(&FORMAT.to_be_bytes()[..5], b"hyleA");
    assert_eq!(archive::MAX_FILES, 4096);
    assert_eq!(archive::MAX_NAME, 255);
    assert_eq!(archive::MAX_TARGET, 1024);
    assert_eq!(archive::ALIGNMENT, 4096);
}

/// The example of the specification, byte by byte.
#[test]
fn the_example_of_the_specification() {
    let (echo, init) = ([0x22; 100], [0x11; 9000]);
    let files = [
        ("init", Contents::File(&init)),
        ("bin/echo", Contents::File(&echo)),
    ];
    let mut expected = vec![0; 17_192];
    expected[0..8].copy_from_slice(&[0x02, 0x00, 0x00, 0x41, 0x65, 0x6c, 0x79, 0x68]);
    expected[8] = 2;
    expected[16] = 12;
    expected[24..26].copy_from_slice(&[0x00, 0x10]); // 4,096
    expected[32] = 100;
    expected[40] = 8;
    expected[44] = 1;
    expected[48..50].copy_from_slice(&[0x00, 0x20]); // 8,192
    expected[56..58].copy_from_slice(&[0x28, 0x23]); // 9,000
    expected[64] = 4;
    expected[68] = 1;
    expected[72..84].copy_from_slice(b"bin/echoinit");
    expected[4096..4196].fill(0x22);
    expected[8192..17_192].fill(0x11);
    let bytes = written(&files);
    let difference = (0..expected.len()).find(|at| bytes.get(*at) != Some(&expected[*at]));
    assert_eq!((difference, bytes.len()), (None, 17_192));

    let archive = Archive::new(&expected).unwrap();
    assert_eq!(archive.file("init"), Some(&init[..]));
    assert_eq!(archive.file("bin/echo"), Some(&echo[..]));
    assert_eq!(archive.files().count(), 2);
}

#[test]
fn an_archive_without_files_has_24_bytes() {
    let none: [(&str, Contents<'_>); 0] = [];
    let mut bytes = written(&none);
    assert_eq!(bytes, built(&[]));
    assert_eq!(bytes.len(), 24);
    assert!(check(&bytes));
    for len in 0..bytes.len() {
        assert_eq!(error(&bytes[..len]), Some(Damaged::BytesMissing), "{len}");
    }
    refused_for_one_of(
        &with(&bytes, 16, 1),
        &[Damaged::NamesSize, Damaged::BytesMissing],
    );
    bytes.push(0);
    assert_eq!(error(&bytes), Some(Damaged::BytesLeftOver));
}

#[test]
fn only_the_whole_name_of_a_file_finds_it() {
    let bytes = written(&[
        ("bin/init", Contents::File(b"1")),
        ("init", Contents::File(b"2")),
        ("init2", Contents::File(b"3")),
        ("sh", Contents::Link("init")),
    ]);
    let archive = Archive::new(&bytes).unwrap();
    let long = "i".repeat(256);
    for name in [
        "", "ini", "Init", "init\0", "init ", "init3", "\0", "bin", "/init", "sh", &long,
    ] {
        assert_eq!(archive.file(name), None, "{name:?}");
    }
    assert_eq!(archive.file("init"), Some(&b"2"[..]));
    assert_eq!(archive.file("bin/init"), Some(&b"1"[..]));
    assert_eq!(archive.files().count(), 3);
    assert_eq!(archive.entries().count(), 4);
}

#[test]
fn another_first_number_is_refused() {
    let good = built(&[file("a", b"x")]);
    assert!(check(&good));
    for first in [0, FORMAT - 1, FORMAT + 1, FORMAT.swap_bytes(), u64::MAX] {
        assert_eq!(error(&with(&good, 0, first)), Some(Damaged::Format));
    }
}

#[test]
fn more_than_4096_files_are_too_many() {
    let good = built(&[file("a", b"x")]);
    for count in [4097, 1 << 32, u64::MAX] {
        assert_eq!(error(&with(&good, 8, count)), Some(Damaged::TooManyFiles));
        assert_eq!(
            error(&with(&built(&[]), 8, count)),
            Some(Damaged::TooManyFiles)
        );
    }
    // A number that is allowed, but the entries are not there.
    assert_eq!(
        error(&with(&built(&[]), 8, 4096)),
        Some(Damaged::BytesMissing)
    );
}

/// 4,096 files and links are good, and one more is refused, though nothing else
/// is wrong with it.
#[test]
fn the_most_files() {
    if cfg!(miri) {
        return;
    }
    let names: Vec<String> = (0..4097).map(|number| format!("f{number:04}")).collect();
    let items: Vec<Item> = names
        .iter()
        .enumerate()
        .map(|(number, name)| {
            if number == 4095 {
                link(name, "f0000")
            } else {
                file(name, b"")
            }
        })
        .collect();
    assert!(check(&built(&items[..4096])));
    assert_eq!(error(&built(&items)), Some(Damaged::TooManyFiles));

    let files: Input<'_> = names
        .iter()
        .map(|name| (name.as_str(), Contents::File(b"")))
        .collect();
    assert_eq!(archive::size(&files), Err(WriteError::TooManyFiles));
    assert_eq!(
        archive::write(&files, &mut []),
        Err(WriteError::TooManyFiles)
    );
    // In the reverse order, so that the writer has to sort all of them.
    let most: Input<'_> = files[..4096].iter().rev().copied().collect();
    let bytes = written(&most);
    assert!(bytes == built(&empty_files(&names[..4096])));
}

/// Every byte at the start, in the middle and at the end of names, and after a
/// `/` and a `.`, where it can make a part that is not allowed.
#[test]
fn each_byte_of_a_name() {
    let step = if cfg!(miri) { 17 } else { 1 };
    for name in [
        "x", "xxx", "a/x", "x/a", ".x", "x.", "..x", "a/.x/b", "a/x./b",
    ] {
        let at_x = name.find('x').unwrap();
        for byte in (0..=u8::MAX).step_by(step) {
            let mut changed = name.as_bytes().to_vec();
            changed[at_x] = byte;
            let expected = (!good_name(&changed)).then_some(Damaged::Name);
            assert_eq!(
                error(&built(&[file(&changed, b"")])),
                expected,
                "{changed:?}"
            );
            if let Ok(changed) = std::str::from_utf8(&changed) {
                let size = archive::size(&[(changed, Contents::File(b""))]);
                assert_eq!(size.err(), expected.map(|_| WriteError::Name));
            }
        }
    }
}

#[test]
fn names_that_are_good_and_names_that_are_not() {
    let longest = "n".repeat(255);
    let deep = format!("{}a", "a/".repeat(127));
    let good = [
        "a",
        "!",
        "~",
        "...",
        ".a",
        "a.",
        "..a",
        "a..",
        "a/...",
        "usr/share/awk/a",
        "\\",
        &longest,
        &deep,
    ];
    for name in good {
        assert!(check(&built(&[file(name, b"x")])), "{name:?}");
        check_round_trip(&[(name, Contents::File(b"x"))]);
    }
    let too_long = "n".repeat(256);
    let long_parts = format!("{}/{}", "n".repeat(200), "n".repeat(200));
    let bad = [
        "",
        ".",
        "..",
        "/",
        "//",
        "/a",
        "a/",
        "a//b",
        "./a",
        "a/.",
        "a/./b",
        "../a",
        "a/..",
        "a/../b",
        ":",
        "a:b",
        "a/b:",
        " ",
        "a b",
        "a\n",
        "a\0",
        "a\0b",
        "a\u{7f}",
        "é",
        "a/ü",
        &too_long,
        &long_parts,
    ];
    for name in bad {
        assert_eq!(
            error(&built(&[file(name, b"x")])),
            Some(Damaged::Name),
            "{name:?}"
        );
        assert_eq!(
            error(&built(&[link(name, b"x")])),
            Some(Damaged::Name),
            "{name:?}"
        );
        writer_refuses(&[(name, Contents::File(b""))], WriteError::Name);
        writer_refuses(&[(name, Contents::Link("x"))], WriteError::Name);
    }
    // A bad name behind a good one.
    let bytes = built(&empty_files(&["a", "b "]));
    assert_eq!(error(&bytes), Some(Damaged::Name));
    writer_refuses(
        &[("a", Contents::File(b"1")), ("b ", Contents::File(b"2"))],
        WriteError::Name,
    );
}

#[test]
fn names_are_in_the_order_of_their_bytes() {
    let names = ["B", "a-b", "a.c", "a/b", "a0", "aa", "b"];
    assert!(check(&built(&empty_files(&names))));
    for at in 1..names.len() {
        let mut swapped = names;
        swapped.swap(at - 1, at);
        assert_eq!(
            error(&built(&empty_files(&swapped))),
            Some(Damaged::NameOrder),
            "{swapped:?}"
        );
    }
    for pair in [["a", "a"], ["usr/a", "usr/a"]] {
        assert_eq!(
            error(&built(&empty_files(&pair))),
            Some(Damaged::SameName),
            "{pair:?}"
        );
    }
    refused_for_one_of(
        &built(&empty_files(&["a", "b", "a"])),
        &[Damaged::SameName, Damaged::NameOrder],
    );
    let twice = built(&[file("a", b"x"), link("a", "x")]);
    assert_eq!(error(&twice), Some(Damaged::SameName));
}

#[test]
fn no_name_is_a_folder_of_another() {
    let refused: &[&[&str]] = &[
        &["a", "a/b"],
        &["a", "a/b/c/d"],
        &["usr/a", "usr/a/b"],
        &["usr/a", "usr/a-b", "usr/a/b"],
        // Several beginnings of the last name are names themselves.
        &["a", "a-", "a--", "a--x", "a/x"],
        &["a", "a-", "a--", "a-/x"],
        &["a", "a-", "a--", "a--/x"],
        &["a", "a!", "a!-", "a!-.", "a!/q"],
        &["a", "a-", "a-/x", "a/x"],
        &["a/b", "a/b-c", "a/b-c-d", "a/b-c/d"],
        &["a/b", "a/b-c", "a/b-c-d", "a/b/c"],
        &["a/b", "a/b-c", "a/b.d", "a/b/c"],
        // The folder stops being a beginning for a while, but not for good.
        &["a-", "a-b", "a-b-", "a-b/c"],
        &["0", "a", "a-b", "a.b", "a/b"],
    ];
    for names in refused {
        assert_eq!(
            error(&built(&empty_files(names))),
            Some(Damaged::Folder),
            "{names:?}"
        );
        let files: Input<'_> = names
            .iter()
            .rev()
            .map(|name| (*name, Contents::File(b"")))
            .collect();
        writer_refuses(&files, WriteError::Folder);
    }
    let good: &[&[&str]] = &[
        &["a-b", "a/b"],
        &["a/b", "ab"],
        &["a", "a-b/c"],
        &["a", "ab/c"],
        &["a/b", "a/c", "a/d/e"],
        &["usr/a", "usr/a-b", "usr/ab/c"],
        &["a-", "a--", "a-.", "a/-"],
        &["b/a", "c/a/a"],
    ];
    for names in good {
        assert!(check(&built(&empty_files(names))), "{names:?}");
    }
    // A link is a name like any other, and its target is not one.
    for items in [
        [link("a", "b"), file("a/b", b"")],
        [file("a", b""), link("a/b", "c")],
    ] {
        assert_eq!(error(&built(&items)), Some(Damaged::Folder));
    }
    writer_refuses(
        &[("a/b", Contents::File(b"")), ("a", Contents::Link("c"))],
        WriteError::Folder,
    );
}

/// Every set of some names that are close to each other, against the slow check.
#[test]
fn every_set_of_similar_names() {
    let names = [
        "a", "a-", "a--", "a-/a", "a-a", "a/a", "a/a-", "a/a/a", "a/b", "a0", "aa", "aa/a", "b",
    ];
    assert!(names.is_sorted());
    let step = if cfg!(miri) { 997 } else { 1 };
    for choice in (0..1_u32 << names.len()).step_by(step) {
        let chosen: Vec<&str> = (0..names.len())
            .filter(|at| choice & (1 << at) != 0)
            .map(|at| names[at])
            .collect();
        let folder = chosen.iter().any(|folder| {
            chosen
                .iter()
                .any(|inner| lies_in(inner.as_bytes(), folder.as_bytes()))
        });
        let bytes = built(&empty_files(&chosen));
        let bytes = if chosen.is_empty() {
            &bytes[..HEADER]
        } else {
            &bytes[..]
        };
        assert_eq!(
            error(bytes),
            folder.then_some(Damaged::Folder),
            "{chosen:?}"
        );
        let files: Input<'_> = chosen
            .iter()
            .rev()
            .map(|name| (*name, Contents::File(b"")))
            .collect();
        assert_eq!(
            archive::size(&files).err(),
            folder.then_some(WriteError::Folder),
            "{chosen:?}"
        );
    }
}

#[test]
fn the_sum_of_the_name_lengths_is_checked() {
    // The first file starts at 4,096, so there is room for longer names.
    let good = built(&[file("ab", b"x"), file("cd", b"y")]);
    assert!(check(&good));
    for sum in [0, 1, 3, 5, 100] {
        assert_eq!(
            error(&with(&good, 16, sum)),
            Some(Damaged::NamesSize),
            "{sum}"
        );
    }
    for sum in [1 << 32, (1 << 32) + 4, u64::MAX] {
        refused_for_one_of(
            &with(&good, 16, sum),
            &[Damaged::NamesSize, Damaged::BytesMissing, Damaged::Order],
        );
    }
    // Lengths of names whose sum does not fit into 32 bits.
    let huge = with_short(&good, name_length_at(0), u32::MAX);
    let huge = with_short(&huge, name_length_at(1), 5);
    refused_for_one_of(
        &huge,
        &[
            Damaged::NamesSize,
            Damaged::BytesMissing,
            Damaged::Name,
            Damaged::Order,
        ],
    );
}

#[test]
fn an_entry_is_a_file_or_a_link() {
    let good = built(&[file("a", b"x"), file("b", b"y")]);
    for kind in [0, 3, 0x101, 0x0001_0001, 0x0100_0000, u32::MAX] {
        for index in 0..2 {
            assert_eq!(
                error(&with_short(&good, kind_at(index), kind)),
                Some(Damaged::Kind),
                "{kind}"
            );
        }
    }
    assert!(check(&with_short(&good, kind_at(1), 2)));
}

#[test]
fn the_target_of_a_link() {
    let longest = "é".repeat(512);
    for target in ["a", "/", "..", "a b:c", "../../x//y/", "\u{1}", &longest] {
        assert!(check(&built(&[link("l", target)])), "{target:?}");
        check_round_trip(&[("l", Contents::Link(target))]);
    }
    let too_long = "t".repeat(1025);
    let too_long_in_utf8 = format!("{longest}t");
    let bad_for_both = ["", "\0", "\0a", "a\0b", "a\0", &too_long, &too_long_in_utf8];
    for target in bad_for_both {
        assert_eq!(
            error(&built(&[link("l", target)])),
            Some(Damaged::Target),
            "{target:?}"
        );
        // A file can hold the same bytes.
        assert!(check(&built(&[file("l", target)])));
        writer_refuses(&[("l", Contents::Link(target))], WriteError::Target);
    }
    // Not UTF-8: a lone byte, half a character, a surrogate and a long form.
    let not_utf8: [&[u8]; 5] = [b"\xff", b"a\x80", b"a\xc3", b"\xed\xa0\x80", b"\xc0\xaf"];
    for target in not_utf8 {
        assert_eq!(
            error(&built(&[link("l", target)])),
            Some(Damaged::Target),
            "{target:?}"
        );
        assert!(check(&built(&[file("l", target)])));
    }
    // A bad target behind good files.
    let bytes = built(&[file("a", b"x"), link("b", b"")]);
    assert_eq!(error(&bytes), Some(Damaged::Target));
}

#[test]
fn files_start_at_a_multiple_of_4096() {
    let good = built(&[file("a", [1; 5000]), file("b", [2; 10])]);
    assert!(check(&good));
    for (index, start) in [(0, 4097), (0, 4095), (1, 12_289), (1, 12_296)] {
        // Keep the size of the archive right, so that only one rule is broken.
        let mut bytes = with(&good, start_at(index), start);
        if index == 0 {
            bytes = with(&bytes, length_at(0), 100);
        } else {
            bytes.resize(usize::try_from(start).unwrap() + 10, 0);
        }
        // A start below 4,096 is still after the names.
        assert_eq!(error(&bytes), Some(Damaged::Start), "{index} {start}");
    }
}

#[test]
fn files_lie_behind_the_names_and_in_order() {
    let good = built(&[file("a", [1; 5000]), file("b", [2; 10])]);
    assert_eq!(error(&with(&good, start_at(0), 0)), Some(Damaged::Order));
    for (at, value) in [
        (start_at(1), 8192),
        (start_at(1), 4096),
        (start_at(1), 0),
        (length_at(0), 8193),
    ] {
        assert_eq!(error(&with(&good, at, value)), Some(Damaged::Order));
    }
    // One may end exactly where the next one starts.
    assert!(check(&with(&good, length_at(0), 8192)));

    let swapped = with(
        &built(&[file("a", b"1"), file("b", b"2")]),
        start_at(0),
        8192,
    );
    let swapped = with(&swapped, start_at(1), 4096);
    refused_for_one_of(&swapped, &[Damaged::Order, Damaged::BytesLeftOver]);

    // This also goes for files of length 0.
    let empty_last = built(&[file("a", b"x"), file("b", b"")]);
    assert_eq!(empty_last.len(), 8192);
    assert!(check(&empty_last));
    let early = with(&empty_last, start_at(1), 4096);
    refused_for_one_of(&early, &[Damaged::Order]);
    let empty_first = built(&[file("a", b""), file("b", b"x")]);
    assert_eq!(
        error(&with(&empty_first, start_at(0), 0)),
        Some(Damaged::Order)
    );
}

/// Names that end exactly at 4,096, and one byte later.
#[test]
fn the_first_file_starts_after_the_last_name() {
    // 15 entries end at 384, so names of 3,712 bytes end at 4,096.
    for (last, start) in [(142, 4096), (143, 8192)] {
        let mut names: Vec<String> = (0..14)
            .map(|number| format!("{number:02}{}", "n".repeat(253)))
            .collect();
        names.push("z".repeat(last));
        let mut items = empty_files(&names);
        items[0].data = vec![7];
        let bytes = built(&items);
        assert!(check(&bytes));
        assert_eq!(bytes[start], 7);
        let files: Input<'_> = names
            .iter()
            .zip(&items)
            .map(|(name, item)| (name.as_str(), Contents::File(&item.data)))
            .collect();
        check_round_trip(&files);
        if start == 8192 {
            let early = with(&bytes, start_at(0), 4096);
            assert_eq!(error(&early), Some(Damaged::Order));
        }
    }
}

#[test]
fn a_start_and_length_must_fit_into_64_bits() {
    let good = built(&[file("a", b"x")]);
    for (start, length) in [
        (4096, u64::MAX),
        (4096, u64::MAX - 4095),
        (u64::MAX - 4095, 4096),
        (u64::MAX - 4095, u64::MAX),
    ] {
        let bytes = with(&with(&good, start_at(0), start), length_at(0), length);
        assert_eq!(error(&bytes), Some(Damaged::TooLarge), "{start} {length}");
    }
    // The largest sums that fit.
    for (start, length) in [(4096, u64::MAX - 4096), (u64::MAX - 4095, 4095)] {
        let bytes = with(&with(&good, start_at(0), start), length_at(0), length);
        assert_eq!(
            error(&bytes),
            Some(Damaged::BytesMissing),
            "{start} {length}"
        );
    }
    let two = built(&[file("a", b"x"), file("b", b"y")]);
    assert_eq!(
        error(&with(&two, length_at(1), u64::MAX)),
        Some(Damaged::TooLarge)
    );
}

#[test]
fn bytes_missing_at_any_length_and_bytes_left_over() {
    let step = if cfg!(miri) { 251 } else { 1 };
    for last in [file("c", b"last"), link("c", "a"), file("c", b"")] {
        let mut bytes = built(&[file("a", b"first"), link("b", "a"), last]);
        assert!(check(&bytes));
        for len in (0..bytes.len()).step_by(step).chain([bytes.len() - 1]) {
            assert_eq!(
                error(&bytes[..len]),
                Some(Damaged::BytesMissing),
                "{len} bytes"
            );
        }
        for more in [1, 4096] {
            bytes.resize(bytes.len() + more, 0);
            assert_eq!(error(&bytes), Some(Damaged::BytesLeftOver));
        }
    }
    let good = built(&[file("a", [1; 10])]);
    assert_eq!(
        error(&with(&good, length_at(0), 11)),
        Some(Damaged::BytesMissing)
    );
    assert_eq!(
        error(&with(&good, length_at(0), 9)),
        Some(Damaged::BytesLeftOver)
    );
    assert_eq!(
        error(&with(&good, start_at(0), 8192)),
        Some(Damaged::BytesMissing)
    );
}

/// A writer may leave more room than it must, and nobody checks what is in it.
#[test]
fn gaps_can_have_any_size_and_contents() {
    let mut bytes = built(&[file("a", b"first"), file("b", b"other")]);
    bytes = with(&with(&bytes, start_at(0), 8192), start_at(1), 20_480);
    bytes.resize(20_485, 0);
    assert!(check(&bytes));
    let names_end = HEADER + 2 * ENTRY + 2;
    for gap in [names_end..8192, 8197..20_480] {
        bytes[gap].fill(0xff);
    }
    assert!(check(&bytes));
}

/// Writes up to 3 files, each with every length at which something changes, and
/// links between them.
#[test]
fn every_order_of_special_lengths_works() {
    const LENGTHS: [usize; 5] = [0, 1, 4095, 4096, 4097];
    let data = [[1; 4097], [2; 4097], [3; 4097]];
    let names = ["a", "b/c", "d"];
    let step = if cfg!(miri) { 41 } else { 1 };
    for count in 0..=3 {
        // One choice more than there are lengths: a link.
        for mut choice in (0..(LENGTHS.len() + 1).pow(count)).step_by(step) {
            let mut files = Vec::new();
            for (name, data) in names.iter().zip(&data).take(count as usize) {
                let contents = match LENGTHS.get(choice % (LENGTHS.len() + 1)) {
                    Some(length) => Contents::File(&data[..*length]),
                    None => Contents::Link("to/there"),
                };
                files.push((*name, contents));
                choice /= LENGTHS.len() + 1;
            }
            check_round_trip(&files);
        }
    }
}

#[test]
fn the_writer_takes_any_order() {
    let big = [5; 5000];
    let files = [
        ("B", Contents::File(b"upper")),
        ("a-b", Contents::Link("a0")),
        ("a/b", Contents::File(&big)),
        ("a0", Contents::File(b"")),
        ("aa", Contents::File(b"last")),
    ];
    let expected = written(&files);
    check_round_trip(&files);
    // All 120 orders.
    let step = if cfg!(miri) { 17 } else { 1 };
    for mut choice in (0..120_usize).step_by(step) {
        let mut left = files.to_vec();
        let mut order = Vec::new();
        while !left.is_empty() {
            let next = choice % left.len();
            choice /= left.len();
            order.push(left.remove(next));
        }
        assert!(written(&order) == expected, "{order:?}");
    }
}

#[test]
fn contents_can_be_given_as_bytes() {
    let plain: [(&str, &[u8]); 2] = [("b", b"two"), ("a", b"one")];
    let mut bytes = vec![0xaa; archive::size(&plain).unwrap()];
    archive::write(&plain, &mut bytes).unwrap();
    let wrapped = plain.map(|(name, data)| (name, Contents::File(data)));
    assert_eq!(bytes, written(&wrapped));
    assert_eq!(Contents::from(&b"x"[..]), Contents::File(b"x"));
}

#[test]
fn the_writer_refuses_the_same_name_twice() {
    for second in [
        Contents::File(b"1"),
        Contents::File(b"2"),
        Contents::Link("x"),
    ] {
        writer_refuses(
            &[
                ("a", Contents::File(b"1")),
                ("b", Contents::File(b"")),
                ("a", second),
            ],
            WriteError::SameName,
        );
    }
}

#[test]
fn the_writer_needs_exactly_the_size() {
    let files = [("a", Contents::File(b"1")), ("b", Contents::Link("a"))];
    let size = archive::size(&files).unwrap();
    for len in [0, HEADER, size - 1, size + 1, size + 4096] {
        let mut room = vec![0xaa; len];
        assert_eq!(
            archive::write(&files, &mut room),
            Err(WriteError::WrongRoom),
            "{len}"
        );
        assert!(room.iter().all(|byte| *byte == 0xaa));
    }
}

/// Tries every value for every byte of the header, the entries, the names and a
/// target, and one for every other byte.
#[test]
fn single_changes_never_panic() {
    let mut bytes = built(&[
        file("a", b"first"),
        file("a-b", b""),
        link("c/d", "../a"),
        file("c0", b"third"),
    ]);
    let names_end = HEADER + 4 * ENTRY + 9;
    let target = bytes.windows(4).position(|w| w == b"../a").unwrap();
    let step = if cfg!(miri) { 83 } else { 1 };
    let mut accepted = 0;
    let mut refused = 0;
    for at in (0..names_end).chain(target..target + 4) {
        let before = bytes[at];
        for value in (0..=u8::MAX).step_by(step) {
            bytes[at] = value;
            if check(&bytes) {
                accepted += 1;
            } else {
                refused += 1;
            }
        }
        bytes[at] = before;
    }
    if !cfg!(miri) {
        // At least the unchanged ones, and other letters in names and targets.
        assert!(accepted > 300, "{accepted}");
        assert!(refused > 10_000, "{refused}");
    }
    for at in (names_end..bytes.len()).step_by(if cfg!(miri) { 997 } else { 7 }) {
        if !(target..target + 4).contains(&at) {
            bytes[at] ^= 0xff;
            assert!(check(&bytes));
            bytes[at] ^= 0xff;
        }
    }
}

/// Names from few characters, so that they are often close to each other.
fn any_name() -> impl Strategy<Value = String> {
    prop_oneof![
        12 => "[ab-]{1,3}(/[ab-]{1,2}){0,2}",
        1 => "[ab./: -]{0,5}",
    ]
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

/// Archives that are good, or nearly so: often sorted, and few numbers are
/// wrong.
fn any_archive() -> impl Strategy<Value = Vec<u8>> {
    let data = prop_oneof![
        6 => prop::collection::vec(b'a'..=b'z', 1..5),
        1 => prop::collection::vec(any::<u8>(), 0..3),
        1 => (4095..4098_usize).prop_map(|length| vec![b't'; length]),
    ];
    let kind = prop_oneof![20 => 1..3_u32, 1 => 0..4_u32];
    let items = prop::collection::vec((any_name(), kind, data), 0..5);
    let change = prop::option::weighted(0.2, (0..HEADER + 4 * ENTRY, any_number()));
    (items, prop::bool::weighted(0.8), change).prop_map(|(items, sort, change)| {
        let mut items: Vec<Item> = items
            .into_iter()
            .map(|(name, kind, data)| item(name, kind, data))
            .collect();
        if sort {
            items.sort_by(|a, b| a.name.cmp(&b.name));
        }
        let bytes = built(&items);
        match change {
            // A whole field, at a place where one starts.
            Some((at, value)) if at / 8 * 8 + 8 <= bytes.len() => with(&bytes, at / 8 * 8, value),
            _ => bytes,
        }
    })
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 4 } else { 500 },
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn files_are_read_as_they_were_written(
        files in prop::collection::btree_map(
            "[!-9;-~]{1,12}",
            (any::<bool>(), prop::collection::vec(any::<u8>(), 0..5000), "[a-z./é]{1,20}"),
            0..6,
        ).prop_filter("good names", |files: &BTreeMap<String, _>| {
            let names: Vec<&[u8]> = files.keys().map(String::as_bytes).collect();
            names.iter().all(|name| good_name(name)) && broken_between_names(&names).is_empty()
        }),
    ) {
        let files: Input<'_> = files
            .iter()
            .rev()
            .map(|(name, (is_link, data, target))| {
                let contents = if *is_link {
                    Contents::Link(target)
                } else {
                    Contents::File(data)
                };
                (name.as_str(), contents)
            })
            .collect();
        check_round_trip(&files);
    }

    /// Good names in any order, some of them twice, against the slow check.
    #[test]
    fn the_rules_between_names(
        names in prop::collection::vec("[a-b!-]{1,2}(/[a-b-]{1,2}){0,2}", 1..8),
        sort in any::<bool>(),
    ) {
        let mut names = names;
        if sort {
            names.sort();
        }
        let plain: Vec<&[u8]> = names.iter().map(String::as_bytes).collect();
        let broken = broken_between_names(&plain);
        let found = error(&built(&empty_files(&names)));
        match found {
            Some(found) => prop_assert!(broken.contains(&found), "{found:?} {broken:?}"),
            None => prop_assert!(broken.is_empty(), "{broken:?}"),
        }

        // The writer sorts, so the order cannot be wrong.
        let different: BTreeSet<&str> = names.iter().map(String::as_str).collect();
        let twice = different.len() < names.len();
        let folder = broken.contains(&Damaged::Folder);
        let files: Input<'_> = names
            .iter()
            .map(|name| (name.as_str(), Contents::File(b"")))
            .collect();
        match archive::size(&files) {
            Ok(_) => prop_assert!(!twice && !folder),
            Err(WriteError::SameName) => prop_assert!(twice),
            Err(WriteError::Folder) => prop_assert!(folder),
            Err(other) => prop_assert!(false, "{other:?}"),
        }
    }

    #[test]
    fn random_bytes_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..300),
        count in prop::option::of(0..8_u8),
    ) {
        let mut bytes = bytes;
        // Often the header is right.
        if let (Some(count), Some(header)) = (count, bytes.get_mut(..24)) {
            header.copy_from_slice(&built(&[]));
            header[8] = count;
        }
        check(&bytes);
    }

    #[test]
    fn exactly_the_good_archives_are_accepted(bytes in any_archive()) {
        check(&bytes);
    }

    #[test]
    fn changed_bytes_never_panic(
        bytes in any_archive(),
        changes in prop::collection::vec((0..200_usize, any::<u8>()), 1..4),
    ) {
        let mut bytes = bytes;
        for (at, value) in changes {
            let at = at % bytes.len();
            bytes[at] = value;
        }
        check(&bytes);
    }
}

/// The random tests would prove little if nearly every archive were refused, or
/// none.
#[test]
fn random_archives_are_often_good_and_often_not() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    if cfg!(miri) {
        return;
    }
    let mut runner = TestRunner::deterministic();
    let mut accepted = 0;
    for _ in 0..500 {
        let bytes = any_archive().new_tree(&mut runner).unwrap().current();
        accepted += u32::from(check(&bytes));
    }
    assert!((75..400).contains(&accepted), "{accepted} of 500");
}
