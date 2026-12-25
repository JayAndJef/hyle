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

/// The page of the example, with 4,096 bytes.
fn example() -> Vec<u8> {
    let streams = Streams {
        stdin: stream("terminal/1", 1),
        stdout: stream("files", 5),
        stderr: stream("terminal/1", 2),
    };
    let mut page = vec![0xff; 4096];
    assert_eq!(write(&mut page, &streams, ["ls", "-l"]), Some(132));
    page
}

#[test]
fn the_example_has_the_bytes_of_the_page() {
    let page = example();
    let mut bytes = b"locOSrun\x01\0\0\0\x84\0\0\0\x02\0\0\0\0\0\0\0".to_vec();
    for (service, number) in [("terminal/1", 1), ("files", 5), ("terminal/1", 2)] {
        let start = bytes.len();
        bytes.extend(service.as_bytes());
        bytes.resize(start + 24, 0);
        bytes.extend(u64::to_le_bytes(number));
    }
    bytes.extend(b"\x02\0\0\0ls\x02\0\0\0-l");
    // Zeros up to the end, also if something else was there before.
    bytes.resize(4096, 0);
    assert_eq!(page, bytes);
}

#[test]
fn a_page_without_streams_and_words_is_right() {
    let mut page = [0xff; HEADER_SIZE];
    assert_eq!(write(&mut page, &Streams::default(), []), Some(120));
    let start = StartPage::read(&page).unwrap();
    assert_eq!(
        (start.streams(), start.words().count()),
        (Streams::default(), 0)
    );
}

#[test]
fn every_check_of_the_page_is_made() {
    let used = 132;
    let page = &example()[..used];
    assert!(StartPage::read(page).is_some());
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
        let mut page = page.to_vec();
        page[place..place + bytes.len()].copy_from_slice(bytes);
        assert!(StartPage::read(&page).is_none(), "{place}: {bytes:x?}");
    }
}

#[test]
fn a_page_has_a_largest_size() {
    let streams = Streams::default();
    let word = "a".repeat(MAX_SIZE - HEADER_SIZE - 4);
    let mut page = vec![0; MAX_SIZE + 4096];
    assert_eq!(write(&mut page, &streams, [&*word]), Some(MAX_SIZE));
    assert!(StartPage::read(&page[..MAX_SIZE]).is_some());
    assert_eq!(write(&mut page, &streams, [&*word, ""]), None);
    // The page itself is too small.
    assert_eq!(write(&mut page[..HEADER_SIZE + 5], &streams, ["ab"]), None);
    assert_eq!(write(&mut page[..HEADER_SIZE - 1], &streams, []), None);

    // Before the rest is read, its size is checked.
    let size = |used: u32| {
        let mut header = [0; HEADER_SIZE];
        header.copy_from_slice(&example()[..HEADER_SIZE]);
        header[12..16].copy_from_slice(&used.to_le_bytes());
        StartPage::used_size(&header)
    };
    assert_eq!(
        [119, 120, 262_144, 262_145].map(size),
        [None, Some(120), Some(262_144), None]
    );
}

proptest! {
    #[test]
    fn words_come_back_as_they_were(words: Vec<String>) {
        let mut page = vec![0; MAX_SIZE];
        let used = write(&mut page, &Streams::default(), words.iter().map(String::as_str));
        let start = StartPage::read(&page[..used.unwrap()]).unwrap();
        prop_assert!(start.words().eq(words));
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
