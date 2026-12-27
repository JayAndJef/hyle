//! `docs/spec/files.md`.

use std::num::NonZeroU64;

use proptest::prelude::*;
use protocol::files::{
    self, Answer, Create, Details, Entries, Entry, EntryKind, How, LongEntries, LongEntry, Moment,
    Origin, Place, Position, Request, Rights, Thing, VERSION, What, check_name, check_path,
};
use protocol::{Argument, TypedRequest};

use crate::{BUFFER, check, check_malformed, check_unknown, message, program, wrong};

const OPEN: u64 = 0x6_0010;
const REMOVE: u64 = 0x6_0013;
const MOVE_TO: u64 = 0x6_0016;
const ADMIT_TO: u64 = 0x6_0017;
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

/// The highest place in a file, and the highest number of seconds.
const LAST: u64 = (1 << 48) - 1;

/// The kinds with their numbers.
const THINGS: [(Thing, u8); 3] = [(Thing::File, 1), (Thing::Folder, 2), (Thing::Link, 3)];

/// The places with their numbers.
const PLACES: [(Place, u8); 5] = [
    (Place::Main, 1),
    (Place::Bin, 2),
    (Place::Usr, 3),
    (Place::Tmp, 4),
    (Place::Stick, 5),
];

fn path(length: u64, follow: bool) -> What {
    let length = NonZeroU64::new(length).unwrap();
    What::Path { length, follow }
}

fn stream(number: u64) -> What {
    What::Stream(NonZeroU64::new(number).unwrap())
}

#[test]
fn requests_and_answers_are_those_of_the_page() {
    let version = VERSION;
    let describe = Answer::Describe { version };
    check(
        Request::Describe,
        message(0x6_0000, [0; 4]),
        0,
        describe,
        [6, 3, 0, 0],
        2,
    );
    check(
        Request::Buffer,
        message(0x6_0001, [0; 4]),
        0,
        Answer::Buffer(BUFFER),
        [9, 16, 0, 0],
        2,
    );
    // Steps 1, 2, 4, 5, 7 and 8 of the example.
    let request = Request::MakeFolder { path: 4 };
    check(
        request,
        message(0x6_0012, [4, 0, 0, 0]),
        1,
        Answer::MakeFolder,
        [0; 4],
        0,
    );
    let how = How::Write {
        also_read: false,
        append: false,
        create: Create::IfMissing,
        empty: false,
    };
    let request = Request::Open {
        path: 10,
        how,
        follow: true,
    };
    let answer = Answer::Open { stream: 7, size: 0 };
    check(
        request,
        message(OPEN, [10, 10, 0, 0]),
        2,
        answer,
        [7, 0, 0, 0],
        2,
    );
    for (kind, number) in [(EntryKind::File, 1), (EntryKind::Folder, 2)] {
        let request = Request::Remove { path: 4, kind };
        check(
            request,
            message(REMOVE, [4, number, 0, 0]),
            2,
            Answer::Remove,
            [0; 4],
            0,
        );
        let request = Request::LookUp { path: 11 };
        let answer = Answer::LookUp {
            kind,
            size: 6,
            time: 1_782_604_800,
            number: NonZeroU64::new(3).unwrap(),
        };
        let words = [number, 6, 1_782_604_800, 3];
        check(
            request,
            message(0x6_0015, [11, 0, 0, 0]),
            1,
            answer,
            words,
            4,
        );
    }
    let request = Request::Rename { old: 10, new: 5 };
    check(
        request,
        message(0x6_0014, [10, 5, 0, 0]),
        2,
        Answer::Rename,
        [0; 4],
        0,
    );
    for more in [false, true] {
        let request = Request::List { path: 1, after: 0 };
        let answer = Answer::List { bytes: 43, more };
        check(
            request,
            message(0x6_0011, [1, 0, 0, 0]),
            2,
            answer,
            [43, more.into(), 0, 0],
            2,
        );
    }

    let position = Position::new((1 << 48) - 1).unwrap();
    let request = Request::MoveTo {
        stream: 7,
        position,
    };
    let sent = message(MOVE_TO, [7, 0xffff_ffff_ffff, 0, 0]);
    check(
        request,
        sent,
        2,
        Answer::MoveTo { size: 6 },
        [6, 0, 0, 0],
        1,
    );
    for (rights, number) in [(Rights::Read, 1), (Rights::ReadWrite, 3)] {
        let request = Request::AdmitTo {
            program: program(31),
            top: 10,
            current: 12,
            rights,
        };
        check(
            request,
            message(ADMIT_TO, [31, 10, 12, number]),
            4,
            Answer::AdmitTo,
            [0; 4],
            0,
        );
    }
    let request = Request::SetFolder { path: 4 };
    check(
        request,
        message(0x6_0018, [4, 0, 0, 0]),
        1,
        Answer::SetFolder,
        [0; 4],
        0,
    );
    let answer = Answer::Folder { path: 5 };
    check(
        Request::Folder,
        message(0x6_0019, [0; 4]),
        0,
        answer,
        [5, 0, 0, 0],
        1,
    );
    let answer = Answer::Space {
        pages: 4_096,
        free: 4_000,
    };
    check(
        Request::Space,
        message(0x6_001a, [0; 4]),
        0,
        answer,
        [4_096, 4_000, 0, 0],
        2,
    );
}

#[test]
fn requests_about_places_in_a_file_are_those_of_the_page() {
    // "In the way in which processors store negative numbers."
    for (by, word) in [
        (0, 0),
        (5, 5),
        (-1, u64::MAX),
        (-6, 0xffff_ffff_ffff_fffa),
        (i64::MAX, 0x7fff_ffff_ffff_ffff),
        (i64::MIN, 0x8000_0000_0000_0000),
    ] {
        for (from, number) in [(Origin::Start, 0), (Origin::Position, 1), (Origin::End, 2)] {
            let request = Request::Seek {
                stream: 7,
                by,
                from,
            };
            let answer = Answer::Seek {
                position: LAST,
                size: 6,
            };
            let sent = message(SEEK, [7, word, number, 0]);
            check(request, sent, 3, answer, [LAST, 6, 0, 0], 2);
        }
    }
    // Whether the place is too far is for the server, because the buffer counts first.
    for place in [0, 5, LAST, 1 << 48, u64::MAX] {
        let request = Request::ReadAt {
            stream: 7,
            most: 100,
            place,
        };
        let sent = message(READ_AT, [7, 100, place, 0]);
        for count in [0, 100] {
            let answer = Answer::ReadAt { count };
            check(request, sent, 3, answer, [count, 0, 0, 0], 1);
        }
        check_malformed(&request, &[[101, 0, 0, 0]]);
        let request = Request::WriteAt {
            stream: 7,
            count: 100,
            place,
        };
        let sent = message(WRITE_AT, [7, 100, place, 0]);
        for count in [1, 100] {
            let answer = Answer::WriteAt { count };
            check(request, sent, 3, answer, [count, 0, 0, 0], 1);
        }
        check_malformed(&request, &[[101, 0, 0, 0], [0; 4]]);
    }
    for size in [0, 5, LAST] {
        let request = Request::SetSize {
            stream: 7,
            size: Position::new(size).unwrap(),
        };
        let sent = message(SET_SIZE, [7, size, 0, 0]);
        check(request, sent, 2, Answer::SetSize, [0; 4], 0);
    }
}

#[test]
fn requests_about_paths_and_links_are_those_of_the_page() {
    for (what, words) in [
        (path(11, true), [11, 0, 0, 0]),
        (path(11, false), [11, 0, 1, 0]),
        (stream(7), [0, 7, 0, 0]),
    ] {
        let request = Request::LookAt { what };
        let sent = message(LOOK_AT, words);
        check(request, sent, 3, Answer::LookAt, [48, 0, 0, 0], 1);
        check_malformed(&request, &[[0; 4], [47, 0, 0, 0], [49, 0, 0, 0]]);
    }
    let link = 1 << 32;
    for (what, seconds, billionths, words) in [
        (path(11, true), 0, 0, [11, 0, 0, 0]),
        (path(11, true), 9, 999_999_999, [11, 0, 9, 999_999_999]),
        (path(11, false), LAST, 0, [11, 0, LAST, link]),
        (path(11, false), 9, 5, [11, 0, 9, link + 5]),
        (stream(7), 9, 5, [0, 7, 9, 5]),
    ] {
        let time = Moment::new(seconds, billionths).unwrap();
        let request = Request::SetTime { what, time };
        let sent = message(SET_TIME, words);
        check(request, sent, 4, Answer::SetTime, [0; 4], 0);
    }
    let request = Request::MakeLink { target: 4, path: 9 };
    let sent = message(MAKE_LINK, [4, 9, 0, 0]);
    check(request, sent, 2, Answer::MakeLink, [0; 4], 0);
    let request = Request::ReadLink { path: 9 };
    let sent = message(READ_LINK, [9, 0, 0, 0]);
    for target in [1, 1_024] {
        let answer = Answer::ReadLink { target };
        check(request, sent, 1, answer, [target, 0, 0, 0], 1);
    }
    let request = Request::Entries { path: 1, after: 3 };
    let sent = message(ENTRIES, [1, 3, 0, 0]);
    for more in [false, true] {
        let answer = Answer::Entries { bytes: 70, more };
        check(request, sent, 2, answer, [70, more.into(), 0, 0], 2);
    }
    check_malformed(&request, &[[70, 2, 0, 0]]);
    let request = Request::SpaceAt { path: 4 };
    let sent = message(SPACE_AT, [4, 0, 0, 0]);
    for (place, number) in PLACES {
        let answer = Answer::SpaceAt {
            pages: 4_096,
            free: 4_000,
            place,
        };
        let words = [4_096, 4_000, number.into(), 0];
        check(request, sent, 1, answer, words, 3);
    }
    // No more can be free than there is.
    check_malformed(&request, &[[4, 4, 0, 0], [4, 4, 6, 0], [4, 5, 1, 0]]);
}

#[test]
fn wrong_requests_about_paths_and_streams_get_the_errors_in_order() {
    use Argument::{Unused, Word2, Word3, Word4};
    let billion = 1_000_000_000;
    let link = 1 << 32;
    for (label, words, argument) in [
        (SEEK, [7, 0, 3, 0], Word3),
        (SEEK, [7, 0, u64::MAX, 0], Word3),
        (SEEK, [7, 0, 3, 1], Unused),
        (SET_SIZE, [7, 1 << 48, 0, 0], Word2),
        (SET_SIZE, [7, u64::MAX, 0, 0], Word2),
        (SET_SIZE, [7, 1 << 48, 1, 0], Unused),
        // Word 3 counts before the words 1 and 2.
        (LOOK_AT, [11, 0, 2, 0], Word3),
        (LOOK_AT, [0, 0, 2, 0], Word3),
        (LOOK_AT, [11, 7, u64::MAX, 0], Word3),
        (LOOK_AT, [0, 0, 0, 0], Word2),
        (LOOK_AT, [11, 7, 0, 0], Word2),
        (LOOK_AT, [11, 7, 1, 0], Word2),
        (LOOK_AT, [0, 0, 2, 1], Unused),
        // Here the words 1 and 2 count first.
        (SET_TIME, [0, 0, 0, 0], Word2),
        (SET_TIME, [11, 7, 0, 0], Word2),
        (SET_TIME, [0, 0, 1 << 48, billion], Word2),
        (SET_TIME, [11, 0, 1 << 48, 0], Word3),
        (SET_TIME, [0, 7, u64::MAX, billion], Word3),
        (SET_TIME, [11, 0, 0, billion], Word4),
        (SET_TIME, [11, 0, 0, link + billion], Word4),
        (SET_TIME, [11, 0, 0, link - 1], Word4),
        (SET_TIME, [11, 0, 0, 2 * link], Word4),
        (SET_TIME, [11, 0, 0, 3 * link], Word4),
        (SET_TIME, [11, 0, 0, 1 << 63], Word4),
        (SET_TIME, [0, 7, 0, link], Word4),
        (SET_TIME, [0, 7, 0, billion], Word4),
    ] {
        let decoded = Request::decode(&message(label, words));
        assert_eq!(decoded, wrong(argument), "{label:x} {words:x?}");
    }
}

/// The page lists no error for a stream with 1 in word 3. A stream never leads to a link, so it
/// means the same as 0.
#[test]
fn a_stream_has_no_link_to_look_at() {
    let decoded = Request::decode(&message(LOOK_AT, [0, 7, 1, 0]));
    assert_eq!(decoded, Ok(Request::LookAt { what: stream(7) }));
}

#[test]
fn wrong_requests_get_the_error_of_the_page() {
    for (label, words, argument) in [
        (REMOVE, [4, 0, 0, 0], Argument::Word2),
        (REMOVE, [4, 3, 0, 0], Argument::Word2),
        (MOVE_TO, [7, 1 << 48, 0, 0], Argument::Word2),
        (ADMIT_TO, [0, 1, 1, 2], Argument::Word1),
        (ADMIT_TO, [1 << 48, 1, 1, 1], Argument::Word1),
        (ADMIT_TO, [31, 1, 1, 0], Argument::Word4),
        (ADMIT_TO, [31, 1, 1, 2], Argument::Word4),
        (ADMIT_TO, [31, 1, 1, 4], Argument::Word4),
    ] {
        assert_eq!(
            Request::decode(&message(label, words)),
            wrong(argument),
            "{words:x?}"
        );
    }
    check_unknown::<Request>(&[0, 0x5_0010, 0x6_0002, 0x6_000f, 0x6_0025, 0x1_0006_0010]);
}

#[test]
fn a_wrong_length_is_for_the_server_because_a_missing_buffer_counts_first() {
    for length in [0, 1_025, u64::MAX] {
        for (label, words) in [
            (OPEN, [length, 1, 0, 0]),
            (0x6_0011, [length, length, 0, 0]),
            (0x6_0012, [length, 0, 0, 0]),
            (REMOVE, [length, 1, 0, 0]),
            (0x6_0014, [length, length, 0, 0]),
            (0x6_0015, [length, 0, 0, 0]),
            (ADMIT_TO, [31, length, length, 1]),
            (0x6_0018, [length, 0, 0, 0]),
            (READ_AT, [7, length, 1 << 48, 0]),
            (WRITE_AT, [7, length, 1 << 48, 0]),
            (MAKE_LINK, [length, length, 0, 0]),
            (READ_LINK, [length, 0, 0, 0]),
            (ENTRIES, [length, length, 0, 0]),
            (SPACE_AT, [length, 0, 0, 0]),
        ] {
            assert!(Request::decode(&message(label, words)).is_ok(), "{label:x}");
        }
    }
}

#[test]
fn how_a_file_is_opened_follows_the_rules_of_the_page() {
    for number in 0..200 {
        let has = |bit: u64| number & bit != 0;
        // Bit 64 says that a link at the end is not followed, and goes with everything.
        let is_valid = number < 128
            && (has(1) || has(2))
            && (has(2) || (!has(4) && !has(16)))
            && (has(8) || !has(32));
        let decoded = Request::decode(&message(OPEN, [1, number, 0, 0]));
        let Ok(Request::Open { how, follow, .. }) = decoded else {
            assert!(!is_valid, "{number}");
            assert_eq!(decoded, wrong(Argument::Word2));
            continue;
        };
        assert!(is_valid, "{number}");
        assert_eq!(follow, !has(64), "{number}");
        assert_eq!(how.number(), number & 63);
        let request = decoded.unwrap();
        assert_eq!(request.encode(), message(OPEN, [1, number, 0, 0]));
        assert_eq!((how.can_read(), how.can_write()), (has(1), has(2)));
    }
    let far = Request::decode(&message(OPEN, [1, 1 | 1 << 63, 0, 0]));
    assert_eq!(far, wrong(Argument::Word2));
}

#[test]
fn answers_that_make_no_sense_are_refused() {
    check_malformed(&Request::List { path: 1, after: 0 }, &[[0, 2, 0, 0]]);
    let answers = [[0, 0, 0, 1], [3, 0, 0, 1], [1, 0, 0, 0]];
    check_malformed(&Request::LookUp { path: 1 }, &answers);
    check_malformed(&Request::Space, &[[4, 5, 0, 0]]);
}

#[test]
fn constants_are_those_of_the_page() {
    assert_eq!(
        (files::NUMBER.get(), VERSION.get(), files::SERVICE),
        (6, 3, "files")
    );
    let errors = [
        files::NOT_A_FOLDER,
        files::IS_A_FOLDER,
        files::NOT_EMPTY,
        files::FULL,
        files::TOO_FAR,
        files::PATH_TOO_LONG,
        files::DISK_FAILED,
        files::OTHER_PLACE,
        files::NOT_A_LINK,
        files::TOO_MANY_LINKS,
    ];
    assert_eq!(
        errors.map(|error| error.number()),
        [100, 101, 102, 103, 104, 105, 106, 107, 108, 109]
    );
    let lengths = (files::MAX_NAME, files::MAX_PATH, files::MAX_FROM_TOP);
    assert_eq!(lengths, (252, 1_024, 4_096));
    assert_eq!((files::BUFFER_PAGES, files::MAX_CLIENTS), (16, 256));
    let small = (files::SMALL_BUFFER_PAGES, files::FULL_BUFFERS);
    assert_eq!(small, (4, 64));
    assert_eq!((files::MAX_LINKS, files::POSITION_END), (40, 1 << 48));
    assert_eq!((Details::SIZE, files::LONG_HEADER), (48, 32));
    let large = (files::LARGE_BUFFER_PAGES, files::LARGE_BUFFERS);
    assert_eq!(large, (64, 16));
    assert_eq!((files::MAX_GAP, files::DEFAULT_LIMIT), (1_048_576, 4_096));
}

#[test]
fn names_and_paths_have_their_longest_length() {
    let name = "é".repeat(126);
    assert_eq!(check_name(name.as_bytes()), Some(&*name));
    assert_eq!(check_name(format!("{name}a").as_bytes()), None);
    // 1,024 bytes: 8 names of 127 bytes, each with a `/`.
    let path = format!("/{}", "a".repeat(127)).repeat(8);
    assert_eq!(check_path(path.as_bytes()), Some(&*path));
    assert_eq!(check_path(format!("{path}a").as_bytes()), None);
    assert_eq!(check_path(b"a/\xff"), None);
    // Three dots are an ordinary name.
    assert_eq!(check_name(b"..."), Some("..."));
}

#[test]
fn a_list_has_the_bytes_of_the_page() {
    let file = Entry {
        name: "a.txt",
        kind: EntryKind::File,
        size: 0x102,
        time: 3,
    };
    let folder = Entry {
        name: "b",
        kind: EntryKind::Folder,
        size: 0,
        time: 4,
    };
    let mut bytes = [0xff; 50];
    assert_eq!(file.write_to(&mut bytes), Some(23));
    assert_eq!(folder.write_to(&mut bytes[23..]), Some(19));
    let start = b"\x02\x01\0\0\0\0\0\0\x03\0\0\0\0\0\0\0\x01\x05a.txt\0\0";
    assert!(bytes.starts_with(start), "{bytes:x?}");
    let entries: Vec<_> = Entries::new(&bytes[..42]).collect();
    assert_eq!(entries, [Some(file), Some(folder)]);

    // One byte too few, on both sides.
    let mut short = [0xff; 22];
    assert_eq!(file.write_to(&mut short), None);
    assert_eq!(short, [0xff; 22]);
    let entries: Vec<_> = Entries::new(&bytes[..41]).collect();
    assert_eq!(entries, [Some(file), None]);
    let bad = Entry {
        name: "a/b",
        ..file
    };
    assert_eq!(bad.write_to(&mut bytes), None);
}

/// The bytes of [`details`], as the table of the page has them.
const DETAILS: [u8; 48] = [
    0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, // The size.
    0x16, 0x15, 0x14, 0x13, 0x12, 0x11, 0, 0, // The seconds.
    0x28, 0x27, 0x26, 0x25, 0x24, 0x23, 0x22, 0x21, // The number.
    0xff, 0xc9, 0x9a, 0x3b, // 999,999,999 billionths.
    1, 0, 0, 0, // A file.
    5, 0, 0, 0, // In `/usb`.
    1, 0, 0, 0, // The caller may change something.
    0, 0, 0, 0, 0, 0, 0, 0,
];

fn details() -> Details {
    Details {
        thing: Thing::File,
        size: 0x0102_0304_0506_0708,
        time: Moment::new(0x1112_1314_1516, 999_999_999).unwrap(),
        number: 0x2122_2324_2526_2728,
        place: Place::Stick,
        may_change: true,
    }
}

#[test]
fn details_have_the_bytes_of_the_page() {
    assert_eq!(details().to_bytes(), DETAILS);
    assert_eq!(Details::from_bytes(&DETAILS), Some(details()));
    for (thing, kind) in THINGS {
        for (place, number) in PLACES {
            for may_change in [false, true] {
                let mut bytes = DETAILS;
                (bytes[28], bytes[32], bytes[36]) = (kind, number, may_change.into());
                let size = if thing == Thing::Folder {
                    bytes[..8].fill(0);
                    0
                } else {
                    details().size
                };
                let details = Details {
                    thing,
                    place,
                    may_change,
                    size,
                    ..details()
                };
                assert_eq!(details.to_bytes(), bytes);
                assert_eq!(Details::from_bytes(&bytes), Some(details));
            }
        }
    }
}

#[test]
fn damaged_details_are_refused() {
    let damages: [(usize, &[u8]); 21] = [
        // The seconds are 2^48 or more.
        (14, &[1]),
        (15, &[0x80]),
        // The number is 0.
        (16, &[0; 8]),
        // 1,000,000,000 billionths, and more.
        (24, &[0, 0xca, 0x9a, 0x3b]),
        (24, &[0xff; 4]),
        // Kinds, places and rights that do not exist, also in the higher bytes.
        (28, &[0]),
        (28, &[4]),
        (29, &[1]),
        (31, &[1]),
        (32, &[0]),
        (32, &[6]),
        (33, &[1]),
        (35, &[1]),
        (36, &[2]),
        (37, &[1]),
        (39, &[1]),
        // The rest is 0.
        (40, &[1]),
        (43, &[1]),
        (44, &[1]),
        (46, &[0x80]),
        (47, &[1]),
    ];
    for (place, damage) in damages {
        let mut bytes = DETAILS;
        bytes[place..place + damage.len()].copy_from_slice(damage);
        assert_eq!(Details::from_bytes(&bytes), None, "{damage:x?} at {place}");
    }
}

/// The bytes of [`long_file`].
const LONG_FILE: &[u8] = b"\x02\x01\0\0\0\0\0\0\x03\0\0\0\0\0\0\0\x09\x08\0\0\0\0\0\0\
    \xff\xc9\x9a\x3b\x01\x05\0\0a.txt";

const fn long_file(time: Moment) -> LongEntry<'static> {
    LongEntry {
        name: "a.txt",
        thing: Thing::File,
        size: 0x102,
        time,
        number: 0x809,
    }
}

#[test]
fn a_long_list_has_the_bytes_of_the_page() {
    let file = long_file(Moment::new(3, 999_999_999).unwrap());
    let link = LongEntry {
        name: "b",
        thing: Thing::Link,
        size: 5,
        time: Moment::new(LAST, 0).unwrap(),
        number: u64::MAX,
    };
    let folder = LongEntry {
        name: "c",
        thing: Thing::Folder,
        size: 0,
        ..link
    };
    let mut bytes = [0xff; 110];
    assert_eq!(file.write_to(&mut bytes), Some(37));
    assert_eq!(link.write_to(&mut bytes[37..]), Some(33));
    assert_eq!(folder.write_to(&mut bytes[70..]), Some(33));
    let mut expected = LONG_FILE.to_vec();
    let rest = b"\xff\xff\xff\xff\xff\xff\0\0\xff\xff\xff\xff\xff\xff\xff\xff\0\0\0\0";
    expected.extend(b"\x05\0\0\0\0\0\0\0");
    expected.extend(rest);
    expected.extend(b"\x03\x01\0\0b");
    expected.extend(b"\0\0\0\0\0\0\0\0");
    expected.extend(rest);
    expected.extend(b"\x02\x01\0\0c");
    expected.extend([0xff; 7]);
    assert_eq!(bytes, expected[..]);
    let entries: Vec<_> = LongEntries::new(&bytes[..103]).collect();
    assert_eq!(entries, [Some(file), Some(link), Some(folder)]);

    // The longest name.
    let name = "n".repeat(252);
    let long = LongEntry {
        name: &name,
        ..file
    };
    let mut bytes = [0; 300];
    assert_eq!(long.write_to(&mut bytes), Some(284));
    assert_eq!(bytes[29], 252);
    let mut entries = LongEntries::new(&bytes[..284]);
    assert_eq!(entries.next(), Some(Some(long)));
    assert_eq!(entries.next(), None);
}

#[test]
fn a_long_entry_that_does_not_fit_changes_nothing() {
    let file = long_file(Moment::new(3, 999_999_999).unwrap());
    for size in [0, 5, 31, 32, 36] {
        let mut short = vec![0xff; size];
        assert_eq!(file.write_to(&mut short), None);
        assert_eq!(short, vec![0xff; size]);
    }
    let long = "n".repeat(253);
    for name in ["", ".", "..", "a/b", "a\0", &long] {
        let mut bytes = [0xff; 300];
        let bad = LongEntry { name, ..file };
        assert_eq!(bad.write_to(&mut bytes), None, "{name:?}");
        assert_eq!(bytes, [0xff; 300]);
    }
}

#[test]
fn damaged_long_entries_end_the_list() {
    let time = Moment::new(3, 999_999_999).unwrap();
    let damages: [(usize, &[u8]); 15] = [
        // The seconds, the number, and the billionths.
        (14, &[1]),
        (15, &[1]),
        (16, &[0; 8]),
        (24, &[0, 0xca, 0x9a, 0x3b]),
        // The kind.
        (28, &[0]),
        (28, &[4]),
        // The length: no name, one that is too long, and one beyond the end.
        (29, &[0]),
        (29, &[253]),
        (29, &[6]),
        // The two bytes that are 0.
        (30, &[1]),
        (31, &[1]),
        // Names that nothing can have.
        (32, b"/"),
        (32, b"\0"),
        (32, b"\xff"),
        (36, b"\x80"),
    ];
    for (place, damage) in damages {
        let mut bytes = [LONG_FILE, LONG_FILE].concat();
        bytes[37 + place..][..damage.len()].copy_from_slice(damage);
        let entries: Vec<_> = LongEntries::new(&bytes).collect();
        let expected = [Some(long_file(time)), None];
        assert_eq!(entries, expected, "{damage:x?} at {place}");
    }
    // It is cut off.
    for end in 38..74 {
        let bytes = [LONG_FILE, LONG_FILE].concat();
        let entries: Vec<_> = LongEntries::new(&bytes[..end]).collect();
        assert_eq!(entries, [Some(long_file(time)), None], "{end} bytes");
    }
    assert_eq!(LongEntries::new(&[]).next(), None);
}

proptest! {
    #[test]
    fn damaged_long_lists_end_too(
        place in 0..74_usize, value: u8, end in 0..75_usize,
    ) {
        let mut bytes = [LONG_FILE, LONG_FILE].concat();
        bytes[place] = value;
        let entries: Vec<_> = LongEntries::new(&bytes[..end]).collect();
        prop_assert!(entries.len() <= 3);
        // What it accepts, it writes in the same way.
        let mut again = Vec::new();
        for entry in entries.iter().flatten() {
            let mut one = [0; 300];
            let length = entry.write_to(&mut one).unwrap();
            again.extend(&one[..length]);
        }
        prop_assert!(bytes.starts_with(&again));
        let is_whole = entries.iter().all(Option::is_some);
        prop_assert_eq!(is_whole, again.len() == end);
    }

    #[test]
    fn details_are_refused_or_say_all(place in 0..48_usize, value: u8) {
        let mut bytes = DETAILS;
        bytes[place] = value;
        if let Some(details) = Details::from_bytes(&bytes) {
            prop_assert_eq!(details.to_bytes(), bytes);
        }
    }

    #[test]
    fn no_bytes_make_a_list_that_never_ends(bytes: Vec<u8>) {
        let entries: Vec<_> = Entries::new(&bytes).collect();
        prop_assert!(entries.len() <= bytes.len());
        let wrong = entries.iter().position(Option::is_none);
        prop_assert!(wrong.is_none_or(|place| place + 1 == entries.len()));
    }
}
