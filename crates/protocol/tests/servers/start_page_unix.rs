//! `docs/spec/start-page.md`, version 2: the page for Unix programs.
//!
//! [`Page`] writes it from the tables of that page, without the code of the crate.

use proptest::prelude::*;
use protocol::programs::SignalSet;
use protocol::start_page::{
    Alarm, Descriptor, MAX_SIZE, Nowhere, Object, StartPage, Stream, Streams, UnixPage, UnixStart,
    Use, write_unix,
};
use protocol::{Name, ProgramNumber};

/// A stream as the page has it: the name of the service, and the number.
#[derive(Clone, Default)]
struct RawStream(Vec<u8>, u64);

impl RawStream {
    fn new(service: &str, number: u64) -> Self {
        Self(service.into(), number)
    }

    fn put(&self, page: &mut Vec<u8>) {
        assert!(self.0.len() <= 24);
        let start = page.len();
        page.extend(&self.0);
        page.resize(start + 24, 0);
        page.extend(self.1.to_le_bytes());
    }
}

#[derive(Clone, Default)]
struct RawDescriptor {
    number: u32,
    kind: u32,
    usage: u32,
    same_as: u32,
    stream: RawStream,
    path: Vec<u8>,
}

/// A page of version 2, in which every field can be wrong.
#[derive(Clone)]
struct Page {
    streams: [RawStream; 3],
    terminal: Vec<u8>,
    program: u64,
    creator: u64,
    ignored: u64,
    blocked: u64,
    alarm: (u64, u64),
    interval: u64,
    umask: u32,
    nowhere: u32,
    words: Vec<Vec<u8>>,
    environment: Vec<Vec<u8>>,
    descriptors: Vec<RawDescriptor>,
}

impl Default for Page {
    /// The smallest one.
    fn default() -> Self {
        Self {
            streams: Default::default(),
            terminal: Vec::new(),
            program: 1,
            creator: 1,
            ignored: 0,
            blocked: 0,
            alarm: (0, 0),
            interval: 0,
            umask: 0,
            nowhere: 0,
            words: Vec::new(),
            environment: Vec::new(),
            descriptors: Vec::new(),
        }
    }
}

fn length(length: usize) -> [u8; 4] {
    u32::try_from(length).unwrap().to_le_bytes()
}

impl Page {
    fn bytes(&self) -> Vec<u8> {
        let mut page = b"hyle-run".to_vec();
        page.extend(2_u32.to_le_bytes());
        // How many bytes are used, which is known at the end.
        page.extend([0; 4]);
        page.extend(length(self.words.len()));
        page.extend(length(self.descriptors.len()));
        for stream in &self.streams {
            stream.put(&mut page);
        }
        assert_eq!(page.len(), 120);
        page.extend(&self.terminal);
        page.resize(144, 0);
        for number in [
            self.program,
            self.creator,
            self.ignored,
            self.blocked,
            self.alarm.0,
            self.alarm.1,
            self.interval,
        ] {
            page.extend(number.to_le_bytes());
        }
        for number in [length(self.environment.len()), self.umask.to_le_bytes()] {
            page.extend(number);
        }
        page.extend(self.nowhere.to_le_bytes());
        page.extend([0; 4]);
        assert_eq!(page.len(), 216);
        for entry in self.words.iter().chain(&self.environment) {
            page.extend(length(entry.len()));
            page.extend(entry);
        }
        for descriptor in &self.descriptors {
            let start = page.len();
            let fields = [
                descriptor.number,
                descriptor.kind,
                descriptor.usage,
                descriptor.same_as,
            ];
            for field in fields {
                page.extend(field.to_le_bytes());
            }
            descriptor.stream.put(&mut page);
            page.extend(length(descriptor.path.len()));
            page.extend([0; 4]);
            assert_eq!(page.len() - start, 56);
            page.extend(&descriptor.path);
        }
        let used = length(page.len());
        page[12..16].copy_from_slice(&used);
        page
    }

    /// Returns the page with one change.
    fn with(&self, change: impl FnOnce(&mut Self)) -> Vec<u8> {
        let mut page = self.clone();
        change(&mut page);
        page.bytes()
    }
}

/// A page with nothing but these descriptors.
fn only(descriptors: Vec<RawDescriptor>) -> Page {
    Page {
        descriptors,
        ..Page::default()
    }
}

fn descriptor(number: u32, kind: u32) -> RawDescriptor {
    RawDescriptor {
        number,
        kind,
        usage: 1,
        same_as: number,
        stream: if kind == 1 {
            RawStream::new("files", 7)
        } else {
            RawStream::default()
        },
        path: if kind == 2 {
            b"/home".to_vec()
        } else {
            Vec::new()
        },
    }
}

/// A page with something in every part. Its descriptors are, in this order: a stream (0), the
/// same from `dup` (1), a folder (3), `/dev/null` (4), `/dev/zero` (5) and `/dev/random` (255).
fn full() -> Page {
    let mut same = descriptor(1, 1);
    same.same_as = 0;
    Page {
        streams: [
            RawStream::new("terminal/1", 1),
            RawStream::default(),
            RawStream::new("terminal/1", 2),
        ],
        terminal: b"terminal/1".to_vec(),
        program: 31,
        creator: 20,
        ignored: 0x8000_0000_0000_0001,
        blocked: 6,
        alarm: (1_800_000_000, 5),
        interval: 17,
        umask: 0o022,
        nowhere: 2,
        words: vec![b"env".to_vec(), Vec::new()],
        environment: vec![b"HOME=/home".to_vec(), b"A=\xff\n".to_vec()],
        descriptors: vec![
            descriptor(0, 1),
            same,
            descriptor(3, 2),
            descriptor(4, 3),
            descriptor(5, 4),
            descriptor(255, 5),
        ],
    }
}

/// Where the parts of [`full`] are.
const WORDS_AT: usize = 216;
const ENVIRONMENT_AT: usize = WORDS_AT + 4 + 3 + 4;
const DESCRIPTORS_AT: usize = ENVIRONMENT_AT + 4 + 10 + 4 + 4;
/// The folder is the third descriptor.
const FOLDER_AT: usize = DESCRIPTORS_AT + 2 * 56;

fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

fn stream(service: &str, id: u64) -> Stream {
    Stream {
        service: Name::new(service).unwrap(),
        number: id.try_into().unwrap(),
    }
}

/// Asserts that neither a Unix program nor one for Hyle takes the page.
#[track_caller]
fn refused_by_both(page: &[u8], what: &str) {
    assert!(UnixPage::read(page).is_none(), "Unix: {what}");
    assert!(StartPage::read(page).is_none(), "Hyle: {what}");
}

/// Asserts that only a Unix program refuses it, because it is in a part that only it uses.
#[track_caller]
fn refused_by_unix(page: &[u8], what: &str) {
    assert!(UnixPage::read(page).is_none(), "Unix: {what}");
    assert!(StartPage::read(page).is_some(), "Hyle: {what}");
}

fn patched(page: &[u8], place: usize, bytes: &[u8]) -> Vec<u8> {
    let mut page = page.to_vec();
    page[place..place + bytes.len()].copy_from_slice(bytes);
    page
}

#[test]
fn a_full_page_is_read_as_its_bytes_say() {
    let page = full().bytes();
    assert_eq!(
        page.len(),
        DESCRIPTORS_AT + 6 * 56 + "/home".len(),
        "the test knows where the parts are"
    );
    let unix = UnixPage::read(&page).unwrap();
    let streams = Streams {
        stdin: Some(stream("terminal/1", 1)),
        stdout: None,
        stderr: Some(stream("terminal/1", 2)),
    };
    let nowhere = Nowhere {
        stdout: true,
        ..Nowhere::default()
    };
    let start = UnixStart {
        streams,
        nowhere,
        terminal: Name::new("terminal/1"),
        program: number(31),
        creator: number(20),
        ignored: SignalSet(0x8000_0000_0000_0001),
        blocked: SignalSet(6),
        alarm: Some(Alarm {
            seconds: 1_800_000_000,
            nanoseconds: 5,
        }),
        interval: 17,
        umask: 0o022,
    };
    assert_eq!(unix.start(), start);
    assert!(unix.words().eq([&b"env"[..], b""]));
    assert!(unix.environment().eq([&b"HOME=/home"[..], b"A=\xff\n"]));
    let at = |number, object, same_as| Descriptor {
        number,
        object,
        usage: Use::READ,
        same_as,
    };
    let file = Object::Stream(stream("files", 7));
    let descriptors = [
        at(0, file, 0),
        at(1, file, 0),
        at(3, Object::Folder(b"/home"), 3),
        at(4, Object::Null, 4),
        at(5, Object::Zero, 5),
        at(255, Object::Random, 255),
    ];
    assert!(unix.descriptors().eq(descriptors));

    // The writer of the crate makes the same bytes.
    let mut written: Vec<u8> = Vec::new();
    let words = [&b"env"[..], b""];
    let environment = [&b"HOME=/home"[..], b"A=\xff\n"];
    let used = write_unix(&start, words, environment, descriptors, |bytes| {
        written.extend(bytes);
    });
    assert_eq!((used, written), (Some(page.len()), page.clone()));

    // A program for Hyle takes the words, the streams, and which of them lead nowhere.
    let hyle = StartPage::read(&page).unwrap();
    assert!(hyle.words().eq(["env", ""]));
    assert_eq!((hyle.streams(), hyle.nowhere()), (streams, nowhere));
}

#[test]
fn the_smallest_page_has_216_bytes() {
    let page = Page::default().bytes();
    assert_eq!(page.len(), 216);
    let unix = UnixPage::read(&page).unwrap();
    let start = unix.start();
    assert_eq!((start.terminal, start.alarm), (None, None));
    let counts = (
        unix.words().count(),
        unix.environment().count(),
        unix.descriptors().count(),
    );
    assert_eq!(counts, (0, 0, 0));
    assert!(StartPage::read(&page).is_some());

    // One byte fewer, also if the page says so.
    let short = patched(&page[..215], 12, &length(215));
    refused_by_both(&short, "215 bytes");
    let header = |used: usize| {
        let mut header = *page.first_chunk::<120>().unwrap();
        header[12..16].copy_from_slice(&length(used));
        StartPage::used_size(&header)
    };
    let sizes = [120, 215, 216, 262_144, 262_145, usize::from(u16::MAX) << 16].map(header);
    assert_eq!(sizes, [None, None, Some(216), Some(262_144), None, None]);
}

#[test]
fn a_page_has_a_largest_size() {
    let page = Page {
        words: vec![vec![b'a'; MAX_SIZE - 216 - 4]],
        ..Page::default()
    };
    let bytes = page.bytes();
    assert_eq!(bytes.len(), 262_144);
    assert!(UnixPage::read(&bytes).is_some());
    assert!(StartPage::read(&bytes).is_some());
    let larger = page.with(|page| page.words[0].push(b'a'));
    refused_by_both(&larger, "262,145 bytes");

    // The writer gives up instead, and has written nothing. This counts for every part.
    let start = UnixPage::read(&bytes).unwrap().start();
    let word = &page.words[0][..];
    let null = Descriptor {
        number: 0,
        object: Object::Null,
        usage: Use::NONE,
        same_as: 0,
    };
    let write = |words: &[&[u8]], environment: &[&[u8]], descriptors: &[Descriptor<'_>]| {
        let mut size = 0;
        let used = write_unix(
            &start,
            words.iter().copied(),
            environment.iter().copied(),
            descriptors.iter().copied(),
            |bytes| size += bytes.len(),
        );
        assert_eq!(used.unwrap_or(0), size);
        used
    };
    assert_eq!(write(&[word], &[], &[]), Some(262_144));
    assert_eq!(write(&[word, b""], &[], &[]), None);
    assert_eq!(write(&[word], &[b""], &[]), None);
    assert_eq!(write(&[word], &[], &[null]), None);
}

#[test]
fn the_bytes_that_both_versions_have_are_checked() {
    let page = full().bytes();
    let changes: [(usize, &[u8]); 9] = [
        (0, b"H"),
        (7, b"m"),
        (8, &[0]),
        (8, &[1]),
        (8, &[3]),
        (11, &[1]),
        (15, &[1]),
        // Fewer words than there are, and many more.
        (16, &[1]),
        (19, &[0xff]),
    ];
    for (place, bytes) in changes {
        let page = patched(&page, place, bytes);
        // With one word fewer, a program for Hyle cannot see that something is left.
        if (place, bytes) == (16, &[1][..]) {
            refused_by_unix(&page, "one word fewer");
        } else {
            refused_by_both(&page, &format!("{place}: {bytes:x?}"));
        }
    }
    // The used bytes are not those that there are.
    for used in [page.len() - 1, page.len() + 1] {
        refused_by_both(&patched(&page, 12, &length(used)), "another size");
    }
    // Version 1 is not for Unix programs.
    let streams = Streams::default();
    let mut old = Vec::new();
    protocol::start_page::write(&streams, ["a"; 30], |bytes| old.extend(bytes)).unwrap();
    assert!(old.len() >= 216);
    assert!(StartPage::read(&old).is_some());
    assert!(UnixPage::read(&old).is_none());
}

#[test]
fn every_stream_of_the_page_is_checked() {
    let wrong = [
        RawStream::new("files", 0),
        RawStream::new("", 1),
        RawStream::new("two words", 1),
        RawStream::new("\x7f", 1),
        RawStream::new("a\0b", 1),
    ];
    for wrong in wrong {
        for place in 0..3 {
            let page = full().with(|page| {
                page.nowhere = 0;
                page.streams[place] = wrong.clone();
            });
            refused_by_both(
                &page,
                &format!("stream {place}: {:x?}, {}", wrong.0, wrong.1),
            );
        }
    }
}

#[test]
fn a_stream_leads_nowhere_only_without_a_name() {
    for sum in 0..8 {
        let mut page = full();
        page.streams = Default::default();
        page.nowhere = sum;
        let bytes = page.bytes();
        let expected = Nowhere {
            stdin: sum & 1 != 0,
            stdout: sum & 2 != 0,
            stderr: sum & 4 != 0,
        };
        assert_eq!(UnixPage::read(&bytes).unwrap().start().nowhere, expected);
        assert_eq!(StartPage::read(&bytes).unwrap().nowhere(), expected);

        // Each of the three with a name.
        for place in 0..3 {
            let bytes = page.with(|page| page.streams[place] = RawStream::new("files", 1));
            if sum & (1 << place) == 0 {
                assert!(UnixPage::read(&bytes).is_some(), "{sum}, {place}");
                assert!(StartPage::read(&bytes).is_some(), "{sum}, {place}");
            } else {
                refused_by_both(&bytes, &format!("nowhere {sum} with a stream {place}"));
            }
        }
    }
    // There is no fourth stream.
    for sum in [8, 10, 0x100, 0x8000_0000, u32::MAX] {
        let bytes = full().with(|page| page.nowhere = sum);
        refused_by_both(&bytes, &format!("nowhere {sum:#x}"));
    }
}

#[test]
fn what_has_a_fixed_place_is_checked_for_unix_programs() {
    let largest = (1 << 48) - 1;
    for number in [1, largest] {
        let page = full().with(|page| (page.program, page.creator) = (number, number));
        assert!(UnixPage::read(&page).is_some(), "{number}");
    }
    for wrong in [0, largest + 1, u64::MAX] {
        let page = full().with(|page| page.program = wrong);
        refused_by_unix(&page, "the number of the program");
        let page = full().with(|page| page.creator = wrong);
        refused_by_unix(&page, "the number of the creator");
    }

    for wrong in ["two words", "\0a", "a\0b", "\u{e9}"] {
        let page = full().with(|page| page.terminal = wrong.into());
        refused_by_unix(&page, wrong);
    }
    let page = full().with(|page| page.terminal = vec![b'x'; 24]);
    assert!(UnixPage::read(&page).is_some());

    let alarm = |alarm| {
        let page = full().with(|page| {
            page.alarm = alarm;
            if alarm == (0, 0) {
                page.interval = 0;
            }
        });
        assert!(StartPage::read(&page).is_some(), "{alarm:?}");
        UnixPage::read(&page).map(|unix| unix.start().alarm)
    };
    let due = |seconds, nanoseconds| {
        Some(Some(Alarm {
            seconds,
            nanoseconds,
        }))
    };
    assert_eq!(alarm((0, 0)), Some(None));
    assert_eq!(alarm((0, 1)), due(0, 1));
    assert_eq!(alarm((1, 0)), due(1, 0));
    assert_eq!(alarm((u64::MAX, 999_999_999)), due(u64::MAX, 999_999_999));
    assert_eq!(alarm((1, 1_000_000_000)), None);
    assert_eq!(alarm((0, u64::MAX)), None);

    // Bytes 212 to 215 are 0.
    for place in 212..216 {
        refused_by_unix(&patched(&full().bytes(), place, &[1]), "212 to 215");
    }
}

#[test]
fn words_and_entries_have_any_bytes_but_0() {
    let every: Vec<u8> = (1..=255).collect();
    let page = full().with(|page| {
        page.words = vec![every.clone()];
        page.environment = vec![every.clone(), Vec::new()];
    });
    let unix = UnixPage::read(&page).unwrap();
    assert!(unix.words().eq([&every[..]]));
    assert!(unix.environment().eq([&every[..], b""]));
    // Not text, so a program for Hyle does not take it.
    assert!(StartPage::read(&page).is_none());
    // But it does not care about the environment.
    let page = full().with(|page| page.environment = vec![every]);
    assert!(StartPage::read(&page).is_some());

    for zero in [&b"\0"[..], b"\0a", b"a\0", b"a\0b"] {
        // A program for Hyle takes such a word, as in version 1.
        let page = full().with(|page| page.words[1] = zero.to_vec());
        refused_by_unix(&page, "a zero in a word");
        let words = StartPage::read(&page).unwrap().words();
        assert!(words.map(str::as_bytes).eq([b"env", zero]), "{zero:?}");
        let page = full().with(|page| page.environment[0] = zero.to_vec());
        refused_by_unix(&page, "a zero in the environment");
    }
    // A word that is not UTF-8.
    for wrong in [&b"\xff"[..], b"\xc3", b"\xed\xa0\x80"] {
        let page = full().with(|page| page.words[1] = wrong.to_vec());
        assert!(UnixPage::read(&page).is_some(), "{wrong:x?}");
        assert!(StartPage::read(&page).is_none(), "{wrong:x?}");
    }
}

#[test]
fn every_part_ends_within_the_used_bytes() {
    let page = full().bytes();
    // A word and an entry that end too late.
    for place in [WORDS_AT, ENVIRONMENT_AT] {
        for wrong in [page.len(), usize::try_from(u32::MAX).unwrap()] {
            let patched = patched(&page, place, &length(wrong));
            if place == WORDS_AT {
                refused_by_both(&patched, "a word that is too long");
            } else {
                refused_by_unix(&patched, "an entry that is too long");
            }
        }
    }
    // More and fewer entries and descriptors than there are.
    for wrong in [0, 1, 3, 100, u32::MAX] {
        refused_by_unix(&patched(&page, 200, &wrong.to_le_bytes()), "entries");
    }
    for wrong in [0, 5, 7, 100, u32::MAX] {
        refused_by_unix(&patched(&page, 20, &wrong.to_le_bytes()), "descriptors");
    }
    // The path of the folder ends too late, or the next descriptor does not start where it
    // should.
    for wrong in [4, 6, u32::try_from(page.len()).unwrap(), u32::MAX] {
        let patched = patched(&page, FOLDER_AT + 48, &wrong.to_le_bytes());
        refused_by_unix(&patched, "the length of a path");
    }
    // The last descriptor or its path is cut off.
    let cut = |page: &[u8], count: usize| {
        let used = page.len() - count;
        patched(&page[..used], 12, &length(used))
    };
    for count in [1, 55, 56] {
        refused_by_unix(&cut(&page, count), "a descriptor that is cut off");
    }
    let one = only(vec![descriptor(0, 2)]);
    refused_by_unix(&cut(&one.bytes(), 1), "a path that is cut off");
    // Something is left after the last descriptor.
    for extra in [1, 4, 56] {
        let mut longer = page.clone();
        longer.resize(page.len() + extra, 0);
        let used = length(longer.len());
        refused_by_unix(&patched(&longer, 12, &used), "bytes that are left");
    }
}

#[test]
fn descriptors_rise_and_each_number_comes_once() {
    let page = |numbers: &[u32]| {
        only(
            numbers
                .iter()
                .map(|number| descriptor(*number, 3))
                .collect(),
        )
        .bytes()
    };
    let all: Vec<u32> = (0..=255).collect();
    let unix = page(&all);
    assert_eq!(UnixPage::read(&unix).unwrap().descriptors().count(), 256);
    assert!(UnixPage::read(&page(&[255])).is_some());
    for wrong in [
        &[1, 0][..],
        &[0, 2, 1],
        &[0, 0],
        &[3, 4, 4],
        &[255, 255],
        &[256],
        &[0, 256],
        // The lowest byte is that of a right number.
        &[0x101],
        &[u32::MAX],
    ] {
        refused_by_unix(&page(wrong), &format!("{wrong:?}"));
    }
}

#[test]
fn each_kind_has_its_stream_or_path_and_nothing_else() {
    let one = |descriptor: RawDescriptor| only(vec![descriptor]).bytes();
    for kind in 1..=5 {
        assert!(
            UnixPage::read(&one(descriptor(2, kind))).is_some(),
            "{kind}"
        );
    }
    for kind in [0, 6, 0x101, u32::MAX] {
        for like in 1..=5 {
            let mut wrong = descriptor(2, like);
            wrong.kind = kind;
            refused_by_unix(&one(wrong), &format!("kind {kind}"));
        }
    }
    // A stream where none may be, and none or a wrong one where it has to be.
    for kind in 2..=5 {
        for stream in [
            RawStream::new("files", 7),
            RawStream::new("files", 0),
            RawStream::new("", 7),
        ] {
            let mut wrong = descriptor(2, kind);
            wrong.stream = stream;
            refused_by_unix(&one(wrong), &format!("a stream for kind {kind}"));
        }
    }
    for stream in [
        RawStream::default(),
        RawStream::new("files", 0),
        RawStream::new("", 7),
        RawStream::new("two words", 7),
    ] {
        let mut wrong = descriptor(2, 1);
        wrong.stream = stream;
        refused_by_unix(&one(wrong), "no right stream");
    }
    // A path where none may be.
    for kind in [1, 3, 4, 5] {
        let mut wrong = descriptor(2, kind);
        wrong.path = b"/".to_vec();
        refused_by_unix(&one(wrong), &format!("a path for kind {kind}"));
    }
    // Bytes 52 to 55.
    for place in 52..56 {
        let page = patched(&one(descriptor(2, 3)), 216 + place, &[1]);
        refused_by_unix(&page, "52 to 55");
    }
}

#[test]
fn a_descriptor_has_only_the_four_ways_of_use() {
    let flags = [Use::READ, Use::WRITE, Use::APPEND, Use::NEVER_WAIT];
    for sum in 0..16_u32 {
        let mut null = descriptor(0, 3);
        null.usage = sum;
        let page = only(vec![null]).bytes();
        let unix = UnixPage::read(&page).unwrap();
        let usage = unix.descriptors().next().unwrap().usage;
        for (bit, flag) in flags.into_iter().enumerate() {
            assert_eq!(usage.has(flag), sum & (1 << bit) != 0, "{sum}");
        }
    }
    for sum in [16, 17, 0x100, 0x8000_0000] {
        let page = full().with(|page| page.descriptors[3].usage = sum);
        refused_by_unix(&page, &format!("use {sum:#x}"));
    }
}

#[test]
fn a_duplicate_names_the_lowest_descriptor_that_is_the_same() {
    let page = |same_as: &[(u32, u32)]| {
        let descriptors = same_as
            .iter()
            .map(|&(number, same_as)| {
                let mut one = descriptor(number, 3);
                one.same_as = same_as;
                one
            })
            .collect();
        only(descriptors).bytes()
    };
    for right in [
        &[(0, 0), (1, 0), (2, 0)][..],
        &[(2, 2), (7, 2), (9, 9), (200, 2), (201, 9)],
        // Two that were opened on their own.
        &[(0, 0), (1, 1)],
    ] {
        assert!(UnixPage::read(&page(right)).is_some(), "{right:?}");
    }
    for (wrong, what) in [
        (&[(1, 0)][..], "missing"),
        (&[(0, 0), (2, 1)], "missing between others"),
        (&[(0, 1), (1, 1)], "later"),
        (&[(0, 5)], "higher and missing"),
        (&[(0, 0), (1, 0), (2, 1)], "a chain"),
        (&[(0, 256)], "no number"),
        (&[(0, 0), (1, 0x100)], "the lowest byte is right"),
    ] {
        refused_by_unix(&page(wrong), what);
    }
    // It has to be the same object.
    let others = [
        (descriptor(0, 3), descriptor(1, 4)),
        (descriptor(0, 1), {
            let mut other = descriptor(1, 1);
            other.stream = RawStream::new("files", 8);
            other
        }),
        (descriptor(0, 2), {
            let mut other = descriptor(1, 2);
            other.path = b"/bin".to_vec();
            other
        }),
    ];
    for (first, mut second) in others {
        second.same_as = 0;
        refused_by_unix(&only(vec![first, second]).bytes(), "another object");
    }
}

#[test]
fn without_an_alarm_there_is_no_interval() {
    for interval in [1, 17, u64::MAX] {
        let page = full().with(|page| (page.alarm, page.interval) = ((0, 0), interval));
        refused_by_unix(&page, "an interval without an alarm");
        // Either half of the time alone is an alarm.
        for alarm in [(0, 1), (1, 0)] {
            let page = full().with(|page| (page.alarm, page.interval) = (alarm, interval));
            let unix = UnixPage::read(&page).unwrap();
            assert_eq!(unix.start().interval, interval, "{alarm:?}");
        }
    }
    let page = full().with(|page| page.interval = 0);
    assert_eq!(UnixPage::read(&page).unwrap().start().interval, 0);
}

#[test]
fn a_duplicate_has_the_same_bytes_as_the_lowest_one() {
    // The third one differs from the first one in one thing, and also says that it is the same.
    let page = |kind, change: fn(&mut RawDescriptor)| {
        let mut second = descriptor(1, kind);
        second.same_as = 0;
        let mut third = second.clone();
        third.number = 2;
        change(&mut third);
        only(vec![descriptor(0, kind), second, third]).bytes()
    };
    for kind in 1..=5 {
        assert!(UnixPage::read(&page(kind, |_| {})).is_some(), "{kind}");
        for usage in [0, 2, 3, 5, 9] {
            let mut wrong = only(vec![descriptor(0, kind), descriptor(1, kind)]);
            wrong.descriptors[1].same_as = 0;
            wrong.descriptors[1].usage = usage;
            refused_by_unix(&wrong.bytes(), &format!("kind {kind} with use {usage}"));
        }
        refused_by_unix(&page(kind, |third| third.usage = 3), "another use");
    }
    refused_by_unix(&page(3, |third| third.kind = 4), "another kind");
    refused_by_unix(&page(1, |third| third.stream.1 = 8), "another stream");
    refused_by_unix(
        &page(1, |third| third.stream.0 = b"pipes".to_vec()),
        "another service",
    );
    for path in [&b"/bin"[..], b"/hom", b"/home/"] {
        let mut wrong = only(vec![descriptor(0, 2), descriptor(1, 2)]);
        wrong.descriptors[1].same_as = 0;
        wrong.descriptors[1].path = path.to_vec();
        refused_by_unix(&wrong.bytes(), "another path");
    }
}

#[test]
fn the_path_of_a_folder_has_any_bytes_but_0_and_is_not_empty() {
    let page = |path: &[u8]| {
        let mut folder = descriptor(3, 2);
        folder.path = path.to_vec();
        only(vec![folder, descriptor(4, 3)]).bytes()
    };
    let every: Vec<u8> = (1..=255).collect();
    for right in [&b"/"[..], b"x", b"\xff\xfe", &every] {
        let page = page(right);
        let unix = UnixPage::read(&page).unwrap();
        let object = unix.descriptors().next().unwrap().object;
        assert_eq!(object, Object::Folder(right));
    }
    for wrong in [&b""[..], b"\0", b"\0/home", b"/home\0", b"/ho\0me"] {
        refused_by_unix(&page(wrong), &format!("{wrong:?}"));
    }
}

#[test]
fn an_unknown_number_or_part_of_a_sum_is_wrong() {
    let full = full();
    for version in [0, 3, 0x102, u32::MAX] {
        let page = patched(&full.bytes(), 8, &version.to_le_bytes());
        refused_by_both(&page, &format!("version {version}"));
    }
    // A program for Hyle uses the sum of the streams that lead nowhere, and nothing else here.
    let page = full.with(|page| page.nowhere |= 8);
    refused_by_both(&page, "a fourth stream");
    let page = full.with(|page| page.descriptors[3].kind = 6);
    refused_by_unix(&page, "a kind");
    let page = full.with(|page| page.descriptors[3].usage |= 16);
    refused_by_unix(&page, "a use");
}

/// What a random page holds. It owns what [`Descriptor`] only borrows.
#[derive(Debug, Clone)]
struct Contents {
    start: UnixStart,
    words: Vec<Vec<u8>>,
    environment: Vec<Vec<u8>>,
    descriptors: Vec<Owned>,
}

#[derive(Debug, Clone)]
struct Owned {
    number: u8,
    kind: u32,
    usage: u32,
    same_as: u8,
    stream: (String, u64),
    path: Vec<u8>,
}

impl Owned {
    fn descriptor(&self) -> Descriptor<'_> {
        let flags = [Use::READ, Use::WRITE, Use::APPEND, Use::NEVER_WAIT];
        let usage = (0..4)
            .filter(|bit| self.usage & (1 << bit) != 0)
            .fold(Use::NONE, |usage, bit| usage.with(flags[bit]));
        Descriptor {
            number: self.number,
            object: match self.kind {
                1 => Object::Stream(stream(&self.stream.0, self.stream.1)),
                2 => Object::Folder(&self.path),
                3 => Object::Null,
                4 => Object::Zero,
                _ => Object::Random,
            },
            usage,
            same_as: self.same_as,
        }
    }

    fn raw(&self) -> RawDescriptor {
        RawDescriptor {
            number: self.number.into(),
            kind: self.kind,
            usage: self.usage,
            same_as: self.same_as.into(),
            stream: if self.kind == 1 {
                RawStream::new(&self.stream.0, self.stream.1)
            } else {
                RawStream::default()
            },
            path: if self.kind == 2 {
                self.path.clone()
            } else {
                Vec::new()
            },
        }
    }
}

impl Contents {
    fn page(&self) -> Page {
        let start = &self.start;
        let raw = |stream: Option<Stream>| {
            stream.map_or_else(RawStream::default, |stream| {
                RawStream::new(stream.service.as_str(), stream.number.get())
            })
        };
        let nowhere = start.nowhere;
        Page {
            streams: [
                raw(start.streams.stdin),
                raw(start.streams.stdout),
                raw(start.streams.stderr),
            ],
            terminal: start
                .terminal
                .map_or_else(Vec::new, |name| name.as_str().into()),
            program: start.program.get(),
            creator: start.creator.get(),
            ignored: start.ignored.0,
            blocked: start.blocked.0,
            alarm: start
                .alarm
                .map_or((0, 0), |alarm| (alarm.seconds, alarm.nanoseconds)),
            interval: start.interval,
            umask: start.umask,
            nowhere: u32::from(nowhere.stdin)
                + 2 * u32::from(nowhere.stdout)
                + 4 * u32::from(nowhere.stderr),
            words: self.words.clone(),
            environment: self.environment.clone(),
            descriptors: self.descriptors.iter().map(Owned::raw).collect(),
        }
    }
}

const NAME: &str = "[!-~]{1,24}";

/// A stream of the page: one, none, or one that leads nowhere.
fn standard() -> impl Strategy<Value = (Option<Stream>, bool)> {
    prop_oneof![
        Just((None, false)),
        Just((None, true)),
        (NAME, 1..=u64::MAX).prop_map(|(name, id)| (Some(stream(&name, id)), false)),
    ]
}

fn entries() -> impl Strategy<Value = Vec<Vec<u8>>> {
    let text = prop_oneof![
        prop::collection::vec(1..=255_u8, 0..12),
        "[^\0]{0,6}".prop_map(String::into_bytes),
    ];
    prop::collection::vec(text, 0..5)
}

fn descriptors() -> impl Strategy<Value = Vec<Owned>> {
    let one = (
        1..=5_u32,
        0..16_u32,
        (NAME, 1..=u64::MAX),
        prop::collection::vec(1..=255_u8, 1..10),
    );
    let numbers = prop::collection::btree_set(any::<u8>(), 0..8);
    let rest = prop::collection::vec((one, any::<prop::sample::Index>(), any::<bool>()), 8);
    (numbers, rest).prop_map(|(numbers, rest)| {
        let mut all: Vec<Owned> = Vec::new();
        for (number, ((kind, usage, stream, path), index, is_dup)) in numbers.into_iter().zip(rest)
        {
            let mut one = Owned {
                number,
                kind,
                usage,
                same_as: number,
                stream,
                path,
            };
            // The same as an earlier one, and so as the lowest one of those.
            if is_dup && !all.is_empty() {
                let earlier = &all[index.index(all.len())];
                one = Owned {
                    number,
                    ..earlier.clone()
                };
            }
            all.push(one);
        }
        all
    })
}

fn contents() -> impl Strategy<Value = Contents> {
    let numbers = (1..1_u64 << 48, 1..1_u64 << 48);
    let alarm = prop::option::of((1..=u64::MAX, 0..1_000_000_000_u64));
    let fixed = (
        [standard(), standard(), standard()],
        prop::option::of(NAME),
        numbers,
        any::<(u64, u64)>(),
        alarm,
        any::<(u64, u32)>(),
    );
    let start = fixed.prop_map(
        |(standard, terminal, numbers, sets, alarm, rest)| UnixStart {
            streams: Streams {
                stdin: standard[0].0,
                stdout: standard[1].0,
                stderr: standard[2].0,
            },
            nowhere: Nowhere {
                stdin: standard[0].1,
                stdout: standard[1].1,
                stderr: standard[2].1,
            },
            terminal: terminal.and_then(|name| Name::new(&name)),
            program: number(numbers.0),
            creator: number(numbers.1),
            ignored: SignalSet(sets.0),
            blocked: SignalSet(sets.1),
            alarm: alarm.map(|(seconds, nanoseconds)| Alarm {
                seconds,
                nanoseconds,
            }),
            // Without an alarm, there is no interval.
            interval: if alarm.is_some() { rest.0 } else { 0 },
            umask: rest.1,
        },
    );
    (start, entries(), entries(), descriptors()).prop_map(
        |(start, words, environment, descriptors)| Contents {
            start,
            words,
            environment,
            descriptors,
        },
    )
}

/// What is accepted obeys the rules: written again from what was read, it has the same bytes, so
/// all that has to be 0 is 0, and the counts and sizes are right.
fn check_accepted(bytes: &[u8]) -> Result<(), TestCaseError> {
    let Some(unix) = UnixPage::read(bytes) else {
        return Ok(());
    };
    let start = unix.start();
    let mut again: Vec<u8> = Vec::new();
    let used = write_unix(
        &start,
        unix.words(),
        unix.environment(),
        unix.descriptors(),
        |part| again.extend(part),
    );
    prop_assert_eq!(used, Some(bytes.len()));
    prop_assert_eq!(&again, bytes);

    let mut all = unix.words().chain(unix.environment());
    prop_assert!(all.all(|entry| !entry.contains(&0)));
    let nowhere = start.nowhere;
    prop_assert!(!(nowhere.stdin && start.streams.stdin.is_some()));
    prop_assert!(!(nowhere.stdout && start.streams.stdout.is_some()));
    prop_assert!(!(nowhere.stderr && start.streams.stderr.is_some()));
    if let Some(alarm) = start.alarm {
        prop_assert!(alarm.nanoseconds < 1_000_000_000);
    } else {
        prop_assert_eq!(start.interval, 0);
    }
    let descriptors: Vec<_> = unix.descriptors().collect();
    prop_assert!(
        descriptors
            .windows(2)
            .all(|two| two[0].number < two[1].number)
    );
    for one in &descriptors {
        let first = descriptors.iter().find(|other| other.number == one.same_as);
        let first = first.unwrap();
        prop_assert!(first.number <= one.number);
        prop_assert_eq!(first.same_as, first.number);
        prop_assert_eq!(first.object, one.object);
        prop_assert_eq!(first.usage, one.usage);
        if let Object::Folder(path) = one.object {
            prop_assert!(!path.is_empty() && !path.contains(&0));
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn random_contents_come_back_as_they_were(contents in contents()) {
        let bytes = contents.page().bytes();
        let mut written: Vec<u8> = Vec::new();
        let used = write_unix(
            &contents.start,
            contents.words.iter().map(Vec::as_slice),
            contents.environment.iter().map(Vec::as_slice),
            contents.descriptors.iter().map(Owned::descriptor),
            |part| written.extend(part),
        );
        prop_assert_eq!(used, Some(bytes.len()));
        prop_assert_eq!(&written, &bytes);

        let unix = UnixPage::read(&bytes).unwrap();
        prop_assert_eq!(unix.start(), contents.start);
        prop_assert!(unix.words().eq(contents.words.iter().map(Vec::as_slice)));
        prop_assert!(unix.environment().eq(contents.environment.iter().map(Vec::as_slice)));
        prop_assert!(unix.descriptors().eq(contents.descriptors.iter().map(Owned::descriptor)));
        check_accepted(&bytes)?;

        let words: Option<Vec<_>> = contents
            .words
            .iter()
            .map(|word| str::from_utf8(word).ok())
            .collect();
        let hyle = StartPage::read(&bytes);
        prop_assert_eq!(hyle.is_some(), words.is_some());
        if let (Some(hyle), Some(words)) = (hyle, words) {
            prop_assert!(hyle.words().eq(words));
            prop_assert_eq!(hyle.streams(), contents.start.streams);
            prop_assert_eq!(hyle.nowhere(), contents.start.nowhere);
        }
    }

    #[test]
    fn random_damage_never_panics(
        contents in contents(),
        damage in prop::collection::vec(
            (any::<prop::sample::Index>(), prop_oneof![0..=8_u8, any::<u8>()]),
            1..5,
        ),
        length_change in prop_oneof![Just(0_isize), -80..80_isize],
        says_so: bool,
    ) {
        let mut bytes = contents.page().bytes();
        for (index, byte) in damage {
            let place = index.index(bytes.len());
            bytes[place] = byte;
        }
        let size = bytes.len().saturating_add_signed(length_change);
        bytes.resize(size, 0);
        // Often the page also says the new size, so that the rest of it is read.
        if says_so && size >= 16 {
            bytes[12..16].copy_from_slice(&length(size));
        }
        check_accepted(&bytes)?;
        if let Some((header, _)) = bytes.split_first_chunk() {
            let _ = StartPage::used_size(header);
        }
        if let Some(hyle) = StartPage::read(&bytes) {
            prop_assert!(hyle.words().count() <= bytes.len() / 4);
        }
    }
}
