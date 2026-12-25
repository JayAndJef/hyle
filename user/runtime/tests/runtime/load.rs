//! Programs from files, also from damaged ones.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use proptest::prelude::*;
use protocol::memory::{Access, Limit, PAGE_SIZE};
use protocol::programs::{self, Ending, Permission, Priority};
use protocol::start_page::{StartPage, Stream, Streams};
use protocol::{Error, Failure, Name};
use runtime::either::Either;
use runtime::root::{MAX_ENTRIES, Root, Settings, StartError};
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

const PAGE: usize = 4096;

/// A segment of a file.
#[derive(Clone, Debug)]
struct Part {
    address: u64,
    /// What it holds. The rest is zeros.
    bytes: Vec<u8>,
    size: u64,
    /// 1 for Execute, 2 for Write and 4 for Read, as ELF has them.
    flags: u32,
}

/// Makes an ELF file. The contents of each segment start at a multiple of `align`, plus
/// `shift`.
fn elf(entry: u64, parts: &[Part], align: usize, shift: usize) -> Vec<u8> {
    let mut file = vec![0; 64 + 56 * parts.len()];
    file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    file[16] = 2;
    file[18] = 62;
    file[20] = 1;
    file[24..32].copy_from_slice(&entry.to_le_bytes());
    file[32] = 64;
    file[54] = 56;
    file[56..58].copy_from_slice(&u16::try_from(parts.len()).unwrap().to_le_bytes());
    for (index, part) in parts.iter().enumerate() {
        // Not 0, so that a test notices if it gets into the program.
        file.resize(file.len().next_multiple_of(align) + shift, 0xee);
        let offset = file.len() as u64;
        file.extend(&part.bytes);
        let entry = &mut file[64 + 56 * index..][..56];
        entry[0] = 1;
        entry[4..8].copy_from_slice(&part.flags.to_le_bytes());
        let length = part.bytes.len() as u64;
        for (at, number) in [
            (8, offset),
            (16, part.address),
            (32, length),
            (40, part.size),
        ] {
            entry[at..at + 8].copy_from_slice(&number.to_le_bytes());
        }
    }
    file.extend([0xee; 100]);
    file
}

/// Bytes at a multiple of 4,096, as in an archive.
struct Aligned {
    bytes: Vec<u8>,
    start: usize,
    length: usize,
}

impl Aligned {
    fn new(file: &[u8]) -> Self {
        let mut bytes = vec![0; file.len() + PAGE];
        let start = bytes.as_ptr().align_offset(PAGE);
        bytes[start..start + file.len()].copy_from_slice(file);
        Self {
            bytes,
            start,
            length: file.len(),
        }
    }

    fn get(&self) -> &[u8] {
        &self.bytes[self.start..][..self.length]
    }
}

const ENTRY: u64 = 0x40_0010;

/// Code of a bit more than 70 Pages, constants, and variables with zeros behind them.
fn parts() -> Vec<Part> {
    let bytes = |count: usize, step: usize| (0..count).map(|i| (i * step % 251) as u8).collect();
    let part = |address, bytes: Vec<u8>, more, flags| Part {
        address,
        size: bytes.len() as u64 + more,
        bytes,
        flags,
    };
    vec![
        part(0x40_0000, bytes(70 * PAGE + 123, 1), 0, 5),
        part(0x44_7000, bytes(PAGE, 3), 0, 4),
        part(0x44_8000, bytes(100, 7), 3 * PAGE_SIZE, 6),
    ]
}

fn settings(limit: u64) -> Settings<'static> {
    Settings {
        limit: Limit::new(limit).unwrap(),
        priority: Priority::new(9).unwrap(),
        avx512: false,
        services: &[],
    }
}

/// Checks that a new program holds exactly these segments.
fn check(stand_in: &StandIn<RootStandIn>, program: protocol::ProgramNumber, parts: &[Part]) {
    let server = stand_in.server();
    for part in parts {
        let access = match part.flags {
            5 => Access::ReadExecute,
            6 => Access::ReadWrite,
            _ => Access::Read,
        };
        let mut expected = part.bytes.clone();
        expected.resize((part.size as usize).next_multiple_of(PAGE), 0);
        for (number, expected) in expected.chunks(PAGE).enumerate() {
            let address = part.address + (number * PAGE) as u64;
            let page = server.page(program, address);
            assert_eq!(page, Some((expected, access)), "{address:#x}");
        }
        let after = part.address + expected.len() as u64;
        let is_next = parts.iter().any(|part| part.address == after);
        assert_eq!(server.page(program, after).is_some(), is_next);
    }
}

/// Returns whether nothing is left of any program.
fn is_clean(stand_in: &StandIn<RootStandIn>) -> bool {
    stand_in.server().created() == 0
}

#[test]
fn a_good_file_becomes_a_program() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(1));
    let file = elf(ENTRY, &parts(), PAGE, 0);
    let file = Aligned::new(&file);
    let log = Name::new("log").unwrap();
    let services = [(log, Permission::Connect)];
    let settings = Settings {
        services: &services,
        ..settings(200)
    };
    let program = root.start(file.get(), &settings, 77).unwrap();
    check(&stand_in, program, &parts());
    assert_eq!(stand_in.server().names(program), services);
    let begin = stand_in.server().requests().last().copied();
    let Some((
        _,
        Either::Second(programs::Request::Begin {
            start, argument, ..
        }),
    )) = begin
    else {
        panic!("{begin:?}");
    };
    assert_eq!((start.get(), argument), (ENTRY, 77));
    // `create`, 64 + 6 Pages and one with the rest, 1 Page, 4 Pages that are not full,
    // `allow` and `begin`.
    assert_eq!(stand_in.server().requests().len(), 1 + 3 + 1 + 4 + 2);
    stand_in.end(program.get());
    assert_eq!(root.wait(program), Ok(Ending::Exited { code: 0 }));
}

#[test]
fn a_file_can_lie_anywhere() {
    for (align, shift, move_by) in [(PAGE, 0, 1), (16, 0, 0), (1, 5, 0)] {
        let stand_in = StandIn::root();
        let root = Root::with_calls(stand_in.client(1));
        let mut bytes = vec![0; move_by];
        bytes.extend(elf(ENTRY, &parts(), align, shift));
        let file = Aligned::new(&bytes);
        let program = root.start(&file.get()[move_by..], &settings(200), 0);
        check(&stand_in, program.unwrap(), &parts());
    }
}

#[test]
fn a_file_that_is_cut_short_never_becomes_a_program() {
    let file = elf(ENTRY, &parts(), PAGE, 0);
    let end = file.len() - 100;
    let around = [0, 1, 4, 63, 64, 100, 64 + 3 * 56, 4096, 5000, 71 * PAGE];
    for length in around
        .into_iter()
        .chain((1..end).step_by(9973))
        .chain([end - 1])
    {
        let stand_in = StandIn::root();
        let root = Root::with_calls(stand_in.client(1));
        let result = root.start(&file[..length], &settings(200), 0);
        assert!(
            matches!(result, Err(StartError::Damaged(_))),
            "{length}: {result:?}"
        );
        // The root program has not even been asked.
        assert_eq!(stand_in.server().requests().len(), 0);
    }
}

#[test]
fn what_no_program_can_have_is_refused_before_anything_is_made() {
    let code = |address, size| Part {
        address,
        bytes: vec![1; 100],
        size,
        flags: 5,
    };
    let low = elf(0x1000, &[code(0x1000, 100)], 16, 0);
    // The kernel's own first program could lie there.
    let high = 0x7000_0000_0000;
    let above = elf(high, &[code(high, 100)], 16, 0);
    let over = elf(
        high - PAGE_SIZE,
        &[code(high - PAGE_SIZE, PAGE_SIZE + 1)],
        16,
        0,
    );
    let large = elf(ENTRY, &[code(0x40_0000, 1 << 45)], 16, 0);
    let many = vec![code(0x40_0000, 0); usize::from(MAX_ENTRIES) + 1];
    let many = elf(ENTRY, &many, 16, 0);
    let limit = StartError::Failed(Failure::Error(Error::LimitReached));
    for (file, expected) in [
        (low, StartError::OutsideMemory),
        (above, StartError::OutsideMemory),
        (over, StartError::OutsideMemory),
        (large, limit),
        (many, StartError::TooManyEntries),
    ] {
        let stand_in = StandIn::root();
        let root = Root::with_calls(stand_in.client(1));
        assert_eq!(root.start(&file, &settings(1000), 0), Err(expected));
        assert_eq!(stand_in.server().requests().len(), 0);
    }
}

#[test]
fn the_limit_has_to_be_enough_for_the_file() {
    let file = elf(ENTRY, &parts(), PAGE, 0);
    // 71 Pages of code, 1 of constants, 4 of variables.
    let enough = 80 + 71 + 1 + 4;
    for (limit, works) in [(enough, true), (enough - 1, false)] {
        let stand_in = StandIn::root();
        let root = Root::with_calls(stand_in.client(1));
        assert_eq!(root.start(&file, &settings(limit), 0).is_ok(), works);
    }
}

/// Whichever request fails, nothing is left of the program.
#[test]
fn an_unfinished_program_is_ended() {
    let file = Aligned::new(&elf(ENTRY, &parts(), PAGE, 0));
    let services = ["a", "b"].map(|name| (Name::new(name).unwrap(), Permission::Offer));
    let settings = Settings {
        services: &services,
        ..settings(200)
    };
    let mut count = 0;
    loop {
        let stand_in = StandIn::root();
        let root = Root::with_calls(stand_in.client(1));
        stand_in.server().refuse_after(count, Error::OutOfMemory);
        match root.start(file.get(), &settings, 0) {
            Err(error) => {
                let refused = StartError::Failed(Failure::Error(Error::OutOfMemory));
                assert_eq!(error, refused);
                assert!(is_clean(&stand_in), "after {count} requests");
            }
            Ok(_) => break,
        }
        count += 1;
    }
    assert_eq!(count, 1 + 3 + 1 + 4 + 2 + 1);
}

proptest! {
    /// Files with random mistakes either become a program or leave nothing.
    #[test]
    fn a_damaged_file_harms_nobody(
        changes in prop::collection::vec((0_usize..64 + 3 * 56, any::<u8>()), 1..6),
    ) {
        let stand_in = StandIn::root();
        let root = Root::with_calls(stand_in.client(1));
        let mut file = elf(ENTRY, &parts(), PAGE, 0);
        for (place, value) in changes {
            file[place] = value;
        }
        let result = root.start(&file, &settings(400), 0);
        prop_assert_eq!(is_clean(&stand_in), result.is_err());
    }
}

#[test]
fn a_start_page_lies_behind_the_file() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(1));
    let parts = parts();
    let file = Aligned::new(&elf(parts[0].address, &parts, PAGE, 0));
    let loaded = root.load(file.get(), &settings(1000)).unwrap();
    let last = parts.iter().map(|part| part.address + part.size).max();
    assert_eq!(loaded.end.get(), last.unwrap().next_multiple_of(PAGE_SIZE));

    let streams = Streams {
        stdout: Some(Stream {
            service: Name::new("files").unwrap(),
            number: 5.try_into().unwrap(),
        }),
        ..Streams::default()
    };
    // It takes three Pages, and words cross from one to the next.
    let long = "é".repeat(5_000);
    let words = ["cat", "", &*long];
    let argument = root.give_words(&loaded, &streams, words).unwrap();
    assert_eq!(argument, loaded.end.get());
    let mut bytes = Vec::new();
    for page in 0..3 {
        let server = stand_in.server();
        let (contents, access) = server
            .page(loaded.program, argument + page * PAGE_SIZE)
            .unwrap();
        assert_eq!(access, Access::Read);
        bytes.extend(contents);
    }
    assert!(
        stand_in
            .server()
            .page(loaded.program, argument + 3 * PAGE_SIZE)
            .is_none()
    );
    let size = StartPage::used_size(bytes.first_chunk().unwrap()).unwrap();
    let page = StartPage::read(&bytes[..size]).unwrap();
    assert_eq!(page.streams(), streams);
    assert!(page.words().eq(words));
    assert!(bytes[size..].iter().all(|byte| *byte == 0));

    let too_long = "a".repeat(262_144);
    let refused = root.give_words(&loaded, &streams, [&*too_long]);
    assert_eq!(refused, Err(Failure::Error(Error::LimitReached)));
}
