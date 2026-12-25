//! `docs/spec/start-page.md`.

use proptest::prelude::*;
use protocol::Name;
use protocol::start_page::{HEADER_SIZE, MAX_SIZE, StartPage, Stream, Streams, write};

fn stream(service: &str, number: u64) -> Option<Stream> {
    Some(Stream {
        service: Name::new(service).unwrap(),
        number: number.try_into().unwrap(),
    })
}

/// Writes a page into a list.
fn written(streams: &Streams, words: &[&str]) -> Option<Vec<u8>> {
    let mut page = Vec::new();
    let size = write(streams, words.iter().copied(), |bytes| page.extend(bytes));
    assert_eq!(size.unwrap_or(0), page.len());
    size.map(|_| page)
}

/// The page of the example.
fn example() -> Vec<u8> {
    let streams = Streams {
        stdin: stream("terminal/1", 1),
        stdout: stream("files", 5),
        stderr: stream("terminal/1", 2),
    };
    written(&streams, &["ls", "-l"]).unwrap()
}

#[test]
fn the_example_has_the_bytes_of_the_page() {
    let mut bytes = b"locOSrun\x01\0\0\0\x84\0\0\0\x02\0\0\0\0\0\0\0".to_vec();
    for (service, number) in [("terminal/1", 1), ("files", 5), ("terminal/1", 2)] {
        let start = bytes.len();
        bytes.extend(service.as_bytes());
        bytes.resize(start + 24, 0);
        bytes.extend(u64::to_le_bytes(number));
    }
    bytes.extend(b"\x02\0\0\0ls\x02\0\0\0-l");
    assert_eq!(example(), bytes);
}

#[test]
fn a_page_without_streams_and_words_is_right() {
    let page = written(&Streams::default(), &[]).unwrap();
    assert_eq!(page.len(), 120);
    let start = StartPage::read(&page).unwrap();
    let found = (start.streams(), start.words().count());
    assert_eq!(found, (Streams::default(), 0));
}

#[test]
fn every_check_of_the_page_is_made() {
    let page = example();
    assert!(StartPage::read(&page).is_some());
    let changes: [(usize, &[u8]); 14] = [
        // The mark, the version, how many bytes are used, and the zeros behind.
        (0, b"L"),
        (8, &[2]),
        (8, &[0]),
        (12, &[131]),
        (12, &[133]),
        (15, &[1]),
        (20, &[1]),
        // Fewer words than there are, and more.
        (16, &[1]),
        (16, &[3]),
        // A stream without a number, one without a name, and one with a space in its name.
        (48, &[0]),
        (24, &[0; 24]),
        (24, b" "),
        // A word that ends too late, and one that is not UTF-8.
        (126, &[3]),
        (130, &[0xff]),
    ];
    for (place, bytes) in changes {
        let mut page = page.clone();
        page[place..place + bytes.len()].copy_from_slice(bytes);
        assert!(StartPage::read(&page).is_none(), "{place}: {bytes:x?}");
    }
}

#[test]
fn a_page_has_a_largest_size() {
    let streams = Streams::default();
    let word = "a".repeat(MAX_SIZE - HEADER_SIZE - 4);
    let page = written(&streams, &[&word]).unwrap();
    assert_eq!(page.len(), MAX_SIZE);
    assert!(StartPage::read(&page).is_some());
    assert_eq!(written(&streams, &[&word, ""]), None);

    // The size is checked before the rest is read.
    let size = |used: u32| {
        let mut header = *example().first_chunk::<HEADER_SIZE>().unwrap();
        header[12..16].copy_from_slice(&used.to_le_bytes());
        StartPage::used_size(&header)
    };
    let sizes = [119, 120, 262_144, 262_145].map(size);
    assert_eq!(sizes, [None, Some(120), Some(262_144), None]);
}

proptest! {
    #[test]
    fn words_come_back_as_they_were(words: Vec<String>) {
        let words: Vec<_> = words.iter().map(String::as_str).collect();
        let page = written(&Streams::default(), &words).unwrap();
        prop_assert!(StartPage::read(&page).unwrap().words().eq(words));
    }

    #[test]
    fn damaged_pages_never_panic(place in 0..132_usize, byte: u8, length in 0..=132_usize) {
        let mut page = example();
        page[place] = byte;
        if let Some(start) = StartPage::read(&page[..length]) {
            prop_assert!(start.words().count() <= 3);
        }
    }
}
