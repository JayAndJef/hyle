//! What a client does with the newer requests of `docs/spec/files.md`.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use protocol::files::{
    Create, Details, How, Moment, NOT_A_LINK, Origin, Place, TOO_FAR, TOO_MANY_LINKS, Thing,
};
use protocol::{Argument, Error, Failure};
use runtime::files::{Files, Member};
use runtime::streams::Stream;

use crate::paper::{BUFFER_SIZE, with_paper};

const OPEN: u64 = 0x6_0010;
const SEEK: u64 = 0x6_001b;
const READ_AT: u64 = 0x6_001c;
const WRITE_AT: u64 = 0x6_001d;
const SET_SIZE: u64 = 0x6_001e;
const LOOK_AT: u64 = 0x6_001f;
const SET_TIME: u64 = 0x6_0020;
const MAKE_LINK: u64 = 0x6_0021;
const READ_LINK: u64 = 0x6_0022;
const ENTRIES: u64 = 0x6_0023;
const SPACE_AT: u64 = 0x6_0024;

const fn wrong(argument: Argument) -> Failure {
    Failure::Error(Error::InvalidArgument(argument))
}

fn moment(seconds: u64, billionths: u32) -> Moment {
    Moment::new(seconds, billionths).unwrap()
}

/// Returns an entry with the bytes that the page names.
fn entry(name: &str, kind: u8, size: u64, number: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend(size.to_le_bytes());
    bytes.extend(3_u64.to_le_bytes());
    bytes.extend(number.to_le_bytes());
    bytes.extend(4_u32.to_le_bytes());
    bytes.extend([kind, u8::try_from(name.len()).unwrap(), 0, 0]);
    bytes.extend(name.as_bytes());
    bytes
}

/// Returns what such an entry means.
fn member(name: &str, thing: Thing, size: u64, number: u64) -> Member {
    Member {
        name: name.into(),
        thing,
        size,
        time: moment(3, 4),
        number,
    }
}

#[test]
fn a_file_can_be_opened_without_following_a_link() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        let new = How::Write {
            also_read: false,
            append: false,
            create: Create::IfMissing,
            empty: false,
        };
        for (how, sum) in [(How::Read, 1), (new, 10)] {
            for (follow, bit) in [(true, 0), (false, 64)] {
                desk.answer([7, 20, 0, 0]);
                let opened = files.open_or_refuse("a.txt", how, follow).unwrap();
                assert_eq!((opened.stream.number(), opened.size), (7, 20));
                desk.has_sent(OPEN, [5, sum + bit, 0, 0], b"a.txt");
            }
            // The older function follows it.
            desk.answer([7, 20, 0, 0]);
            files.open("a.txt", how).unwrap();
            desk.has_sent(OPEN, [5, sum, 0, 0], b"a.txt");
        }
        desk.refuse(TOO_MANY_LINKS);
        let result = files.open_or_refuse("a", How::Read, false).map(drop);
        assert_eq!(result, Err(Failure::Error(TOO_MANY_LINKS)));
    });
}

#[test]
fn places_in_a_file() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        let stream = Stream::new(desk.link, 7);
        for (by, word) in [(5, 5), (-1, u64::MAX), (i64::MIN, 1 << 63)] {
            for (from, number) in [(Origin::Start, 0), (Origin::Position, 1), (Origin::End, 2)] {
                desk.answer([19, 20, 0, 0]);
                assert_eq!(files.seek(stream, by, from), Ok((19, 20)));
                desk.has_sent(SEEK, [7, word, number, 0], b"");
            }
        }
        for size in [0, 5, (1 << 48) - 1] {
            desk.answer([0; 4]);
            assert_eq!(files.set_size(stream, size), Ok(()));
            desk.has_sent(SET_SIZE, [7, size, 0, 0], b"");
        }
        for size in [1 << 48, u64::MAX] {
            assert_eq!(files.set_size(stream, size), Err(TOO_FAR.into()));
        }
        assert!(desk.take().is_empty());
    });
}

#[test]
fn reading_and_writing_at_a_place() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        let stream = Stream::new(desk.link, 7);
        let mut bytes = [b'.'; 5];
        desk.answer_with([3, 0, 0, 0], b"abcde");
        assert_eq!(files.read_at(stream, 1_000, &mut bytes), Ok(3));
        assert_eq!(&bytes, b"abc..");
        desk.has_sent(READ_AT, [7, 5, 1_000, 0], b"");
        desk.answer([2, 0, 0, 0]);
        assert_eq!(files.write_at(stream, 1_000, b"xyz"), Ok(2));
        desk.has_sent(WRITE_AT, [7, 3, 1_000, 0], b"xyz");

        // One request takes as much as the buffer holds.
        let size = BUFFER_SIZE as u64;
        let mut large = vec![9; 100_000];
        desk.answer([size, 0, 0, 0]);
        assert_eq!(files.write_at(stream, 5, &large), Ok(BUFFER_SIZE));
        desk.has_sent(WRITE_AT, [7, size, 5, 0], &large[..BUFFER_SIZE]);
        desk.answer_with([size, 0, 0, 0], &vec![4; BUFFER_SIZE]);
        assert_eq!(files.read_at(stream, 5, &mut large), Ok(BUFFER_SIZE));
        assert_eq!(large[BUFFER_SIZE - 1..=BUFFER_SIZE], [4, 9]);
        desk.has_sent(READ_AT, [7, size, 5, 0], b"");

        assert_eq!(files.read_at(stream, 5, &mut []), Ok(0));
        assert_eq!(files.write_at(stream, 5, b""), Ok(0));
        assert!(desk.take().is_empty());
        // The server decides about a place that is too far.
        let far = wrong(Argument::Word3);
        for _ in 0..2 {
            desk.refuse(Error::InvalidArgument(Argument::Word3));
        }
        assert_eq!(files.read_at(stream, 1 << 48, &mut bytes), Err(far));
        assert_eq!(files.write_at(stream, 1 << 48, b"x"), Err(far));
        desk.take();
        for count in [0, 2] {
            desk.answer([count, 0, 0, 0]);
            let result = files.write_at(stream, 0, b"x");
            assert_eq!(result, Err(Failure::Malformed));
        }
        desk.answer([6, 0, 0, 0]);
        let result = files.read_at(stream, 0, &mut bytes);
        assert_eq!(result, Err(Failure::Malformed));
    });
}

#[test]
fn looking_at_a_path_and_at_a_stream() {
    let details = Details {
        thing: Thing::Link,
        size: 5,
        time: moment(9, 8),
        number: 3,
        place: Place::Tmp,
        may_change: true,
    };
    let bytes = details.to_bytes();
    with_paper(|desk| {
        let files = Files::new(desk.link);
        for (follow, word) in [(true, 0), (false, 1)] {
            desk.answer_with([48, 0, 0, 0], &bytes);
            assert_eq!(files.look_at("/tmp/x", follow), Ok(details));
            desk.has_sent(LOOK_AT, [6, 0, word, 0], b"/tmp/x");
        }
        let stream = Stream::new(desk.link, 7);
        desk.answer_with([48, 0, 0, 0], &bytes);
        assert_eq!(files.look_at_stream(stream), Ok(details));
        desk.has_sent(LOOK_AT, [0, 7, 0, 0], b"");
        // Bytes that no server may write.
        let mut damaged = bytes;
        damaged[47] = 1;
        desk.answer_with([48, 0, 0, 0], &damaged);
        assert_eq!(files.look_at("x", true), Err(Failure::Malformed));
        desk.answer_with([47, 0, 0, 0], &bytes);
        assert_eq!(files.look_at("x", true), Err(Failure::Malformed));
        desk.refuse(Error::NotFound);
        let result = files.look_at("x", true);
        assert_eq!(result, Err(Failure::Error(Error::NotFound)));
    });
}

/// `look_at_stream` can be the first request of a program: the page demands a buffer.
#[test]
fn looking_at_a_stream_asks_for_a_buffer_first() {
    with_paper(|desk| {
        desk.refuse(Error::NotFound);
        let stream = Stream::new(desk.link, 7);
        assert!(Files::new(desk.link).look_at_stream(stream).is_err());
        assert_eq!(desk.take()[0].buffer.len(), BUFFER_SIZE);
    });
}

#[test]
fn setting_the_time() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        let link = 1 << 32;
        let time = moment(77, 999_999_999);
        for (follow, bit) in [(true, 0), (false, link)] {
            desk.answer([0; 4]);
            assert_eq!(files.set_time("ab", follow, time), Ok(()));
            desk.has_sent(SET_TIME, [2, 0, 77, bit + 999_999_999], b"ab");
        }
        desk.answer([0; 4]);
        let stream = Stream::new(desk.link, 7);
        assert_eq!(files.set_time_of_stream(stream, time), Ok(()));
        desk.has_sent(SET_TIME, [0, 7, 77, 999_999_999], b"");
    });
}

#[test]
fn links() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        desk.answer([0; 4]);
        assert_eq!(files.make_link("../a", "b/c"), Ok(()));
        // "The target lies at the start of the buffer, and the path of the new link behind it."
        desk.has_sent(MAKE_LINK, [4, 3, 0, 0], b"../ab/c");
        desk.answer_with([4, 0, 0, 0], b"../a");
        assert_eq!(files.read_link("b/c").unwrap(), b"../a");
        desk.has_sent(READ_LINK, [3, 0, 0, 0], b"b/c");
        desk.refuse(NOT_A_LINK);
        assert_eq!(files.read_link("b"), Err(NOT_A_LINK.into()));
        // The target cannot be longer than the buffer.
        desk.answer([BUFFER_SIZE as u64 + 1, 0, 0, 0]);
        assert_eq!(files.read_link("b"), Err(Failure::Malformed));
    });
}

#[test]
fn what_is_behind_links() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        // `a/b` leads to `c`, that to `/d/e`, and nothing is there.
        desk.answer_with([1, 0, 0, 0], b"c");
        desk.answer_with([4, 0, 0, 0], b"/d/e");
        desk.refuse(Error::NotFound);
        assert_eq!(files.behind_links("a/b", 0).unwrap(), "/d/e");
        let asked = desk.take();
        let paths: Vec<_> = asked
            .iter()
            .map(|one| &one.buffer[..usize::try_from(one.words[0]).unwrap()])
            .collect();
        assert_eq!(paths, [&b"a/b"[..], b"a/c", b"/d/e"]);
        desk.refuse(NOT_A_LINK);
        assert_eq!(files.behind_links("file", 0).unwrap(), "file");
        desk.refuse(Error::NotAllowed);
        let refused = Err(Failure::Error(Error::NotAllowed));
        assert_eq!(files.behind_links("file", 0), refused);
        desk.take();

        // "The path leads through more than 40 links."
        for _ in 0..40 {
            desk.answer_with([1, 0, 0, 0], b"x");
        }
        desk.refuse(NOT_A_LINK);
        assert_eq!(files.behind_links("x", 0).unwrap(), "x");
        desk.take();
        for _ in 0..41 {
            desk.answer_with([1, 0, 0, 0], b"x");
        }
        assert_eq!(files.behind_links("x", 0), Err(TOO_MANY_LINKS.into()));
        assert_eq!(desk.take().len(), 41);
    });
}

#[test]
fn a_long_folder_comes_in_pieces() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        let first = [entry("a", 1, 5, 11), entry("bc", 2, 0, 12)].concat();
        let second = entry("d", 3, 9, 13);
        desk.answer_with([first.len() as u64, 1, 0, 0], &first);
        desk.answer_with([second.len() as u64, 0, 0, 0], &second);
        let expected = [
            member("a", Thing::File, 5, 11),
            member("bc", Thing::Folder, 0, 12),
            member("d", Thing::Link, 9, 13),
        ];
        assert_eq!(files.entries("/x").unwrap(), expected);
        let requests = desk.take();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].label, ENTRIES);
        assert_eq!(requests[0].words, [2, 0, 0, 0]);
        // "Repeats the request with the last name that it has seen."
        assert_eq!(requests[1].words, [2, 2, 0, 0]);
        assert!(requests[1].buffer.starts_with(b"/xbc"));
        desk.answer([0; 4]);
        assert_eq!(files.entries("/x").unwrap(), []);
    });
}

#[test]
fn lists_that_no_server_may_send() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        let [a, b] = ["a", "b"].map(|name| entry(name, 1, 5, 11));
        let mut damaged = a.clone();
        damaged[31] = 1;
        for bytes in [
            // Not in order, twice, cut off, and with a byte that must be 0.
            [&b[..], &a].concat(),
            [&a[..], &a].concat(),
            a[..32].to_vec(),
            damaged,
        ] {
            desk.answer_with([bytes.len() as u64, 0, 0, 0], &bytes);
            assert_eq!(files.entries("x"), Err(Failure::Malformed), "{bytes:x?}");
        }
        // The next piece begins again, or is empty. A client would never come to an end.
        for second in [&a[..], b""] {
            desk.answer_with([a.len() as u64, 1, 0, 0], &a);
            desk.answer_with([second.len() as u64, 1, 0, 0], second);
            assert_eq!(files.entries("x"), Err(Failure::Malformed));
        }
        desk.answer([BUFFER_SIZE as u64 + 1, 0, 0, 0]);
        assert_eq!(files.entries("x"), Err(Failure::Malformed));
        desk.take();
    });
}

#[test]
fn the_space_at_a_place() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        for (place, number) in [
            (Place::Main, 1),
            (Place::Bin, 2),
            (Place::Usr, 3),
            (Place::Tmp, 4),
            (Place::Stick, 5),
        ] {
            desk.answer([90, 80, number, 0]);
            assert_eq!(files.space_at("/usb"), Ok((90, 80, place)));
            desk.has_sent(SPACE_AT, [4, 0, 0, 0], b"/usb");
        }
    });
}

#[test]
fn paths_that_no_request_can_have() {
    with_paper(|desk| {
        let files = Files::new(desk.link);
        let long = "a".repeat(1_025);
        let time = Moment::default();
        let first = Err(wrong(Argument::Word1));
        assert_eq!(files.look_at(&long, true).map(drop), first);
        assert_eq!(files.set_time(&long, true, time), first);
        assert_eq!(files.read_link(&long).map(drop), first);
        assert_eq!(files.entries(&long).map(drop), first);
        assert_eq!(files.space_at(&long).map(drop), first);
        assert_eq!(files.make_link(&long, "x"), first);
        let second = Err(wrong(Argument::Word2));
        assert_eq!(files.make_link("x", &long), second);
        // 0 would mean a stream there.
        assert_eq!(files.look_at("", true).map(drop), first);
        assert_eq!(files.set_time("", true, time), first);
        assert!(desk.take().is_empty());
        // The longest ones.
        let longest = "a".repeat(1_024);
        desk.answer([0; 4]);
        assert_eq!(files.make_link(&longest, &longest), Ok(()));
        let both = [longest.as_bytes(), longest.as_bytes()].concat();
        desk.has_sent(MAKE_LINK, [1_024, 1_024, 0, 0], &both);
    });
}
