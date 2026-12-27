//! `docs/spec/files.md`.

use std::num::NonZeroU64;

use proptest::prelude::*;
use protocol::files::{
    self, Answer, Create, Entries, Entry, EntryKind, How, Position, Request, Rights, VERSION,
    check_name, check_path,
};
use protocol::{Argument, TypedRequest};

use crate::{BUFFER, check, check_malformed, check_unknown, message, program, wrong};

const OPEN: u64 = 0x6_0010;
const REMOVE: u64 = 0x6_0013;
const MOVE_TO: u64 = 0x6_0016;
const ADMIT_TO: u64 = 0x6_0017;

#[test]
fn requests_and_answers_are_those_of_the_page() {
    let version = VERSION;
    let describe = Answer::Describe { version };
    check(
        Request::Describe,
        message(0x6_0000, [0; 4]),
        0,
        describe,
        [6, 2, 0, 0],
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
    let request = Request::Open { path: 10, how };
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
    check_unknown::<Request>(&[0, 0x5_0010, 0x6_0002, 0x6_000f, 0x6_001b, 0x1_0006_0010]);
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
        ] {
            assert!(Request::decode(&message(label, words)).is_ok(), "{label:x}");
        }
    }
}

#[test]
fn how_a_file_is_opened_follows_the_rules_of_the_page() {
    for number in 0..200 {
        let has = |bit: u64| number & bit != 0;
        let is_valid = number < 64
            && (has(1) || has(2))
            && (has(2) || number & 0b11_1100 == 0)
            && (has(8) || !has(32));
        let decoded = Request::decode(&message(OPEN, [1, number, 0, 0]));
        let Ok(Request::Open { how, .. }) = decoded else {
            assert!(!is_valid, "{number}");
            assert_eq!(decoded, wrong(Argument::Word2));
            continue;
        };
        assert!(is_valid, "{number}");
        assert_eq!(how.number(), number);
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
        (6, 2, "files")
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
    ];
    assert_eq!(
        errors.map(|error| error.number()),
        [100, 101, 102, 103, 104, 105, 106, 107]
    );
    let lengths = (files::MAX_NAME, files::MAX_PATH, files::MAX_FROM_TOP);
    assert_eq!(lengths, (252, 1_024, 4_096));
    assert_eq!((files::BUFFER_PAGES, files::MAX_CLIENTS), (16, 128));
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

proptest! {
    #[test]
    fn no_bytes_make_a_list_that_never_ends(bytes: Vec<u8>) {
        let entries: Vec<_> = Entries::new(&bytes).collect();
        prop_assert!(entries.len() <= bytes.len());
        let wrong = entries.iter().position(Option::is_none);
        prop_assert!(wrong.is_none_or(|place| place + 1 == entries.len()));
    }
}
