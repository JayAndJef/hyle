//! Tests of protocol 1 against `docs/spec/memory-server.md`. The numbers here are those
//! of the page, and not the constants of the crate.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use abi::SlotName;
use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::memory::{self, Access, Address, Answer, Limit, Pages, Place, Range, SharedAccess};
use protocol::memory::{DeviceAccess, DeviceAddress, DeviceRange, Request, VERSION};
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest};

const DESCRIBE: u64 = 0x1_0000;
const MAP: u64 = 0x1_0010;
const UNMAP: u64 = 0x1_0011;
const SHARE: u64 = 0x1_0012;
const MAP_SHARED: u64 = 0x1_0013;
const USAGE: u64 = 0x1_0014;
const MAP_DEVICE: u64 = 0x1_0015;
const DEVICE_PAGES: u64 = 0x1_0016;

const LABELS: [u64; 8] = [
    DESCRIBE,
    MAP,
    UNMAP,
    SHARE,
    MAP_SHARED,
    USAGE,
    MAP_DEVICE,
    DEVICE_PAGES,
];

/// The part that is free for `map`, and where the server starts to choose.
const START: u64 = 0x1_0000;
const END: u64 = 0x7000_0000_0000;
const CHOICE: u64 = 0x2000_0000_0000;

/// The first physical address that is too high.
const DEVICE_END: u64 = 1 << 47;

/// Read and Write, in the upper half of a word.
const READ_WRITE: u64 = 3 << 32;

/// The kind of the memory of a screen, in the upper half of a word.
const COMBINE: u64 = 1 << 32;

fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

fn address(address: u64) -> Address {
    Address::new(address).unwrap()
}

fn pages(count: u64) -> Pages {
    Pages::new(count).unwrap()
}

fn range(start: u64, count: u64) -> Range {
    Range::new(address(start), pages(count)).unwrap()
}

/// `InvalidArgument` with this number.
fn wrong(number: u64) -> Error {
    Error::InvalidArgument(Argument::from_number(number).unwrap())
}

/// Values for a word: both sides of every limit, for addresses, numbers of Pages, access,
/// and Pages together with access or with the kind of device memory.
const WORDS: [u64; 35] = [
    0,
    1,
    3,
    4,
    5,
    79,
    80,
    256,
    257,
    0x1000,
    START - 0x1000,
    START - 1,
    START,
    START + 1,
    CHOICE - 0x1000,
    CHOICE,
    CHOICE + 0x800,
    // Room for 257, 256, 255 and 1 Pages.
    END - 0x10_1000,
    END - 0x10_0000,
    END - 0xf_f000,
    END - 0x1000,
    END,
    0x7000_0000_1000,
    // The last Page that a device can have, and the first address behind it.
    DEVICE_END - 0x1000,
    DEVICE_END,
    1 << 32,
    COMBINE + 1,
    COMBINE + 256,
    (2 << 32) + 1,
    READ_WRITE + 256,
    READ_WRITE + 257,
    (5 << 32) + 1,
    (1 << 63) + READ_WRITE + 1,
    u64::MAX - 0xfff,
    u64::MAX,
];

/// Every combination of four of them.
fn all_words() -> impl Iterator<Item = [u64; 4]> {
    let count = WORDS.len();
    (0..count.pow(4))
        .map(move |number| [0, 1, 2, 3].map(|position| WORDS[number / count.pow(position) % count]))
}

/// Whether a range can start here.
fn is_address(address: u64) -> bool {
    address.is_multiple_of(4096) && (START..END).contains(&address)
}

/// What the page says about an address in word 1 and a number of Pages in word 2.
fn range_error(address: u64, pages: u64) -> Option<u64> {
    if !is_address(address) {
        Some(1)
    } else if !(1..=256).contains(&pages) {
        Some(2)
    } else if address + pages * 4096 > END {
        Some(1)
    } else {
        None
    }
}

/// What the page says about a message: `None` if it is a valid request.
fn expected_error(label: u64, words: [u64; 4]) -> Option<Error> {
    let used = match label {
        DESCRIBE | USAGE => 0,
        UNMAP | MAP_SHARED | DEVICE_PAGES => 2,
        MAP | SHARE | MAP_DEVICE => 3,
        _ => return Some(Error::UnknownOperation),
    };
    if words[used..].iter().any(|word| *word != 0) {
        return Some(wrong(0));
    }
    let [first, second, third, _] = words;
    let argument = match label {
        MAP => {
            let place = if first == 0 {
                (!(1..=256).contains(&second)).then_some(2)
            } else {
                range_error(first, second)
            };
            place.or((![1, 3, 5].contains(&third)).then_some(3))
        }
        UNMAP => range_error(first, second),
        SHARE => {
            let (pages, access) = (second % (1 << 32), second / (1 << 32));
            range_error(first, pages).or((![1, 3].contains(&access)).then_some(2))
        }
        MAP_SHARED => (second != 0 && !is_address(second)).then_some(2),
        MAP_DEVICE => {
            let (pages, kind) = (second % (1 << 32), second / (1 << 32));
            if !first.is_multiple_of(4096) || first >= DEVICE_END {
                Some(1)
            } else if !(1..=256).contains(&pages) || kind > 1 {
                Some(2)
            } else {
                // Here, a range that ends too high is an error of the address too.
                (third != 0 && range_error(third, pages).is_some()).then_some(3)
            }
        }
        DEVICE_PAGES => {
            if !(1..=4).contains(&first) {
                Some(1)
            } else {
                (second != 0 && range_error(second, first).is_some()).then_some(2)
            }
        }
        _ => None,
    };
    argument.map(wrong)
}

/// Checks a message against the page, and that a valid one encodes to the same again.
fn check(message: &Message) {
    let request = Request::decode(message);
    let expected = expected_error(message.label, message.words);
    assert_eq!(request.err(), expected, "{message:x?}");
    if let Ok(request) = request {
        assert_eq!(request.encode(), *message);
    }
}

/// What the page says about the words of a successful answer to `request`.
fn is_answer(request: &Message, words: [u64; 4]) -> bool {
    let [first, second, third, _] = words;
    // The address that the client has asked for, or 0.
    let is_place = |wanted: u64, pages: u64| {
        range_error(first, pages).is_none()
            && if wanted == 0 {
                first >= CHOICE
            } else {
                first == wanted
            }
    };
    let (used, right) = match request.label {
        DESCRIBE => (2, first == 1 && second != 0),
        MAP => (1, is_place(request.words[0], request.words[1])),
        MAP_DEVICE => {
            let pages = request.words[1] % (1 << 32);
            (1, is_place(request.words[2], pages))
        }
        DEVICE_PAGES => {
            let is_device = second.is_multiple_of(4096) && second < DEVICE_END;
            (2, is_place(request.words[1], request.words[0]) && is_device)
        }
        UNMAP => (0, true),
        SHARE => (1, true),
        MAP_SHARED => (
            3,
            is_place(request.words[1], second) && [1, 3].contains(&third),
        ),
        // What is given away, and the program itself.
        _ => (3, third <= first && first - third >= 80 && first <= second),
    };
    right && words[used..].iter().all(|word| *word == 0)
}

/// Checks an answer that reports success against the page.
fn check_answer(request: &Message, words: [u64; 4]) {
    let typed = Request::decode(request).unwrap();
    let sent = message(0, words);
    match Answer::decode(&typed, &sent) {
        Ok(answer) => {
            assert!(is_answer(request, words), "{request:x?} {words:x?}");
            assert_eq!(answer.encode(), sent);
        }
        Err(failure) => {
            assert!(!is_answer(request, words), "{request:x?} {words:x?}");
            assert_eq!(failure, Failure::Malformed);
        }
    }
}

/// Requests with their numbers, among them the smallest and the largest.
fn requests() -> Vec<(Request, Message)> {
    let any = |count| Place::Any(pages(count));
    let at = |start, count| Place::At(range(start, count));
    let map = |place, access| Request::Map { place, access };
    let share = |range, access, program| Request::Share {
        range,
        access,
        program,
    };
    let map_shared = |share, address| Request::MapShared { share, address };
    let map_device = |device, access, place| Request::MapDevice {
        device: DeviceAddress::new(device).unwrap(),
        access,
        place,
    };
    let (registers, combine) = (DeviceAccess::Registers, DeviceAccess::Combine);
    let last = END - 0x1000;
    let last_256 = END - 0x10_0000;
    [
        (Request::Describe, DESCRIBE, [0; 4]),
        // The example of the page, and of `docs/spec/protocol.md`.
        (map(any(16), Access::ReadWrite), MAP, [0, 16, 3, 0]),
        (map(any(1), Access::Read), MAP, [0, 1, 1, 0]),
        (map(any(256), Access::ReadExecute), MAP, [0, 256, 5, 0]),
        (map(at(START, 1), Access::Read), MAP, [START, 1, 1, 0]),
        (
            map(at(last_256, 256), Access::ReadExecute),
            MAP,
            [last_256, 256, 5, 0],
        ),
        (map(at(last, 1), Access::ReadWrite), MAP, [last, 1, 3, 0]),
        (
            Request::Unmap {
                range: range(START, 1),
            },
            UNMAP,
            [START, 1, 0, 0],
        ),
        (
            Request::Unmap {
                range: range(last_256, 256),
            },
            UNMAP,
            [last_256, 256, 0, 0],
        ),
        // Step 2 of the example.
        (
            share(range(CHOICE, 1), SharedAccess::ReadWrite, 12),
            SHARE,
            [0x2000_0000_0000, 0x3_0000_0001, 12, 0],
        ),
        (
            share(range(START, 1), SharedAccess::Read, 0),
            SHARE,
            [START, 0x1_0000_0001, 0, 0],
        ),
        (
            share(range(last_256, 256), SharedAccess::ReadWrite, u64::MAX),
            SHARE,
            [last_256, 0x3_0000_0100, u64::MAX, 0],
        ),
        // Steps 3 and 4.
        (map_shared(31, None), MAP_SHARED, [31, 0, 0, 0]),
        (
            map_shared(0, Some(address(START))),
            MAP_SHARED,
            [0, START, 0, 0],
        ),
        (
            map_shared(u64::MAX, Some(address(last))),
            MAP_SHARED,
            [u64::MAX, last, 0, 0],
        ),
        (Request::Usage, USAGE, [0; 4]),
        // The example of `map_device`.
        (
            map_device(0x8000_0000, combine, any(256)),
            MAP_DEVICE,
            [0x8000_0000, 0x1_0000_0100, 0, 0],
        ),
        (
            map_device(0x8010_0000, combine, at(CHOICE + 0x10_0000, 256)),
            MAP_DEVICE,
            [0x8010_0000, 0x1_0000_0100, 0x2000_0010_0000, 0],
        ),
        (
            map_device(0x803e_8000, registers, any(1)),
            MAP_DEVICE,
            [0x803e_8000, 1, 0, 0],
        ),
        // Whether these Pages exist is for the server to find out.
        (
            map_device(DEVICE_END - 0x1000, registers, at(last_256, 256)),
            MAP_DEVICE,
            [0x7fff_ffff_f000, 256, last_256, 0],
        ),
        (
            map_device(0, combine, at(START, 1)),
            MAP_DEVICE,
            [0, 0x1_0000_0001, START, 0],
        ),
        // The example of `device_pages`.
        (
            Request::DevicePages { place: any(1) },
            DEVICE_PAGES,
            [1, 0, 0, 0],
        ),
        (
            Request::DevicePages {
                place: at(END - 0x4000, 4),
            },
            DEVICE_PAGES,
            [4, END - 0x4000, 0, 0],
        ),
    ]
    .into_iter()
    .map(|(request, label, words)| (request, message(label, words)))
    .collect()
}

#[test]
fn every_request_of_the_page_has_its_numbers() {
    for (request, sent) in requests() {
        assert_eq!(request.encode(), sent);
        assert_eq!(Request::decode(&sent), Ok(request));
        // Nobody has asked for a capability, so it changes nothing.
        let with_capability = sent.with_capability(SlotName::own(9));
        assert_eq!(Request::decode(&with_capability), Ok(request));
    }
}

#[test]
fn the_constants_are_those_of_the_page() {
    assert_eq!((memory::NUMBER.get(), VERSION.get()), (1, 3));
    let operations = [
        memory::MAP,
        memory::UNMAP,
        memory::SHARE,
        memory::MAP_SHARED,
        memory::USAGE,
        memory::MAP_DEVICE,
        memory::DEVICE_PAGES,
    ];
    assert_eq!(operations, [16, 17, 18, 19, 20, 21, 22]);
    assert_eq!(memory::MAX_DEVICE_PAGES, 4);
    assert_eq!(memory::MAX_DEVICE_PAGES_RANGES, 63);
    assert_eq!(memory::PAGE_SIZE, 4096);
    assert_eq!((memory::MAP_START, memory::MAP_END), (START, END));
    assert_eq!(memory::CHOICE_START, CHOICE);
    assert_eq!(memory::STACK_START, 0x7000_0000_1000);
    assert_eq!(memory::STACK_END, 0x7000_0004_1000);
    assert_eq!(memory::STACK_PAGES, 64);
    assert_eq!(memory::STACK_END - memory::STACK_START, 64 * 4096);
    assert_eq!(memory::ARCHIVE_START, 0x7800_0000_0000);
    // The parts that the page lists.
    assert_eq!(memory::PROGRAM_PAGES, 64 + 6 + 4 + 2 + 1 + 1 + 2);
    assert_eq!(memory::SHARED_PAGES_PER_TABLE, 127);
    assert_eq!(memory::MAX_PAGES, 256);
    assert_eq!((memory::MAX_RANGES, memory::MAX_SHARES), (128, 128));
    assert_eq!((memory::MAX_BORROWED, memory::MAX_DEVICE_RANGES), (32, 64));
    // Pieces of 1 MiB.
    assert_eq!(memory::PIECE_PAGES * memory::PAGE_SIZE, 0x10_0000);
    assert_eq!(memory::MAX_PIECES, 63);
    assert_eq!(memory::DEVICE_END, DEVICE_END);
    // After `map(0, 16, 3)`, `usage` is higher by 22: 16 Pages, and three PageTables.
    assert_eq!(16 + 3 * memory::TABLE_PAGES, 22);
}

/// For each word of each request, every kind of wrong value and its number.
#[test]
fn every_wrong_value_gives_its_number() {
    let addresses = [
        1,
        0x1000,
        START - 0x1000,
        START - 1,
        START + 1,
        START + 0x800,
        END - 1,
        END,
        END + 0x1000,
        1 << 63,
        u64::MAX - 0xfff,
        u64::MAX,
    ];
    let counts = [0, 257, 512, 1 << 16, (1 << 32) + 1, u64::MAX];
    let accesses = [0, 2, 4, 6, 7, 8, 9, 11, 13, (1 << 32) + 1, u64::MAX];
    // Pages and access in one word. Each is wrong for another reason.
    let sizes = [
        0,
        1,
        256,
        READ_WRITE,
        READ_WRITE + 257,
        READ_WRITE + 0xffff_ffff,
        (2 << 32) + 1,
        (5 << 32) + 1,
        (7 << 32) + 1,
        (1 << 63) + READ_WRITE + 1,
        u64::MAX,
    ];
    let valid_map = [START, 1, 1, 0];
    let valid_share = [START, READ_WRITE + 1, 12, 0];
    let valid_device = [0x8000_0000, COMBINE + 1, START, 0];
    // Physical addresses.
    let devices = [
        1,
        0x800,
        0x8000_0001,
        DEVICE_END - 1,
        DEVICE_END,
        DEVICE_END + 0x1000,
        1 << 63,
        u64::MAX - 0xfff,
        u64::MAX,
    ];
    // Pages and the kind in one word. Each is wrong for another reason.
    let kinds = [
        0,
        257,
        0xffff_ffff,
        COMBINE,
        COMBINE + 257,
        (2 << 32) + 1,
        READ_WRITE + 1,
        (1 << 63) + 1,
        u64::MAX,
    ];
    let check_word = |label, valid: [u64; 4], position: usize, values: &[u64], number| {
        assert!(Request::decode(&message(label, valid)).is_ok());
        for value in values {
            let mut words = valid;
            words[position] = *value;
            let result = Request::decode(&message(label, words));
            assert_eq!(result, Err(wrong(number)), "{label:#x} {words:x?}");
        }
    };
    check_word(MAP, valid_map, 0, &addresses, 1);
    check_word(MAP, valid_map, 1, &counts, 2);
    check_word(MAP, [0, 1, 1, 0], 1, &counts, 2);
    check_word(MAP, valid_map, 2, &accesses, 3);
    check_word(UNMAP, [START, 1, 0, 0], 0, &addresses, 1);
    check_word(UNMAP, [START, 1, 0, 0], 1, &counts, 2);
    check_word(SHARE, valid_share, 0, &addresses, 1);
    check_word(SHARE, valid_share, 1, &sizes, 2);
    check_word(MAP_SHARED, [31, 0, 0, 0], 1, &addresses, 2);
    // 0 means any address only where the page says so.
    check_word(UNMAP, [START, 1, 0, 0], 0, &[0], 1);
    check_word(SHARE, valid_share, 0, &[0], 1);
    check_word(MAP_DEVICE, valid_device, 0, &devices, 1);
    check_word(MAP_DEVICE, valid_device, 1, &kinds, 2);
    check_word(MAP_DEVICE, [0x8000_0000, 1, 0, 0], 1, &kinds, 2);
    check_word(MAP_DEVICE, valid_device, 2, &addresses, 3);
    let too_many = [0, 5, 256, (1 << 32) + 1, u64::MAX];
    check_word(DEVICE_PAGES, [4, START, 0, 0], 0, &too_many, 1);
    check_word(DEVICE_PAGES, [4, START, 0, 0], 1, &addresses, 2);
    check_word(DEVICE_PAGES, [4, START, 0, 0], 1, &[END - 0x3000], 2);

    for (label, valid, unused) in [
        (DESCRIBE, [0; 4], 0..4),
        (MAP, valid_map, 3..4),
        (UNMAP, [START, 1, 0, 0], 2..4),
        (SHARE, valid_share, 3..4),
        (MAP_SHARED, [31, 0, 0, 0], 2..4),
        (USAGE, [0; 4], 0..4),
        (MAP_DEVICE, valid_device, 3..4),
    ] {
        for position in unused {
            check_word(label, valid, position, &[1, 1 << 63, u64::MAX], 0);
        }
    }
}

#[test]
fn a_range_that_ends_too_high_is_an_error_of_the_address() {
    for count in 1..=256 {
        let highest = END - count * 4096;
        // With a wrong access, the address still counts first.
        for access in [3, 7] {
            for (label, words) in [
                (MAP, [highest + 4096, count, access, 0]),
                (UNMAP, [highest + 4096, count, 0, 0]),
                (SHARE, [highest + 4096, (access << 32) + count, 12, 0]),
            ] {
                assert_eq!(Request::decode(&message(label, words)), Err(wrong(1)));
                let mut words = words;
                words[0] = highest;
                assert_eq!(
                    Request::decode(&message(label, words)).is_ok(),
                    access == 3 || label == UNMAP
                );
            }
        }
    }
    // The number of Pages is not right alone.
    for (label, words) in [
        (MAP, [END - 0x1000, 257, 3, 0]),
        (UNMAP, [END - 0x1000, 257, 0, 0]),
        (SHARE, [END - 0x1000, READ_WRITE + 257, 12, 0]),
    ] {
        assert_eq!(Request::decode(&message(label, words)), Err(wrong(2)));
    }
    // For `map_device`, this is word 3.
    for count in 1..=256 {
        let highest = END - count * 4096;
        let decode =
            |address, size| Request::decode(&message(MAP_DEVICE, [0x8000_0000, size, address, 0]));
        assert!(decode(highest, count).is_ok());
        assert_eq!(decode(highest + 4096, COMBINE + count), Err(wrong(3)));
        // The number of Pages or the kind is not right alone.
        assert_eq!(decode(highest + 4096, (2 << 32) + count), Err(wrong(2)));
        assert_eq!(decode(END - 0x1000, 256 + count), Err(wrong(2)));
    }
    // Only the server knows the size of a share.
    let last = message(MAP_SHARED, [31, END - 0x1000, 0, 0]);
    assert!(Request::decode(&last).is_ok());
}

#[test]
fn the_first_of_two_errors_counts() {
    for (label, words, number) in [
        (MAP, [1, 0, 0, 0], 1),
        (MAP, [START, 0, 0, 0], 2),
        (MAP, [0, 0, 0, 0], 2),
        (MAP, [1, 0, 0, 1], 0),
        (UNMAP, [1, 0, 0, 0], 1),
        (UNMAP, [1, 0, 1, 0], 0),
        (SHARE, [1, 0, 0, 0], 1),
        (SHARE, [1, 0, 0, 1], 0),
        (MAP_SHARED, [31, 1, 1, 0], 0),
        (MAP_DEVICE, [1, 0, 1, 1], 0),
        (MAP_DEVICE, [1, 0, 1, 0], 1),
        (MAP_DEVICE, [1, 1, 1, 0], 1),
        (MAP_DEVICE, [DEVICE_END, 1, 0, 0], 1),
        (MAP_DEVICE, [0, 0, 1, 0], 2),
        (MAP_DEVICE, [0, 2 << 32 | 1, 1, 0], 2),
        (MAP_DEVICE, [0, 1, 1, 0], 3),
    ] {
        assert_eq!(Request::decode(&message(label, words)), Err(wrong(number)));
    }
    // An unknown operation counts before all others.
    let unknown = message(0x1_0017, [1, 0, 0, 1]);
    assert_eq!(Request::decode(&unknown), Err(Error::UnknownOperation));
}

#[test]
fn every_combination_of_words_is_checked_like_the_page() {
    for words in all_words() {
        for label in LABELS {
            check(&message(label, words));
        }
    }
}

#[test]
fn every_other_label_is_unknown() {
    for operation in 0..=0xffff {
        for words in [[0; 4], [u64::MAX; 4]] {
            check(&message(0x1_0000 + operation, words));
        }
    }
    for protocol in (0..=0xffff).filter(|protocol| *protocol != 1) {
        check(&message(protocol * 65_536 + 16, [0, 1, 1, 0]));
    }
    for label in [abi::FAULT, (1 << 32) + MAP, u64::MAX] {
        check(&message(label, [0, 1, 1, 0]));
    }
}

#[test]
fn numbers_become_types_only_in_their_limits() {
    for number in 0..=0x1_ffff {
        assert_eq!(Address::new(number).is_some(), is_address(number));
        assert_eq!(Pages::new(number).is_some(), (1..=256).contains(&number));
        assert_eq!(Limit::new(number).is_some(), number >= 80);
        let access = Access::from_bits(number);
        assert_eq!(access.is_some(), [1, 3, 5].contains(&number));
        assert!(access.is_none_or(|access| access.bits() == number));
        let shared = SharedAccess::from_bits(number);
        assert_eq!(shared.is_some(), [1, 3].contains(&number));
        // Both types mean the same by a number.
        assert!(shared.is_none_or(|shared| Some(Access::from(shared)) == access));
    }
    for number in [0, 1, 2, 3, 1 << 32, u64::MAX] {
        let access = DeviceAccess::from_number(number);
        assert_eq!(
            access.map(DeviceAccess::number),
            (number <= 1).then_some(number)
        );
    }
    for address in [
        0,
        1,
        0x1000,
        0x1800,
        DEVICE_END - 0x1000,
        DEVICE_END - 1,
        DEVICE_END,
        DEVICE_END + 0x1000,
        u64::MAX - 0xfff,
    ] {
        let is_right = address % 4096 == 0 && address < DEVICE_END;
        let found = DeviceAddress::new(address);
        assert_eq!(found.map(DeviceAddress::get), is_right.then_some(address));
        let Some(first) = found else { continue };
        let most = (DEVICE_END - address) / 4096;
        for pages in [0, 1, most - 1, most, most + 1, 1 << 52, u64::MAX] {
            let range = DeviceRange::new(first, pages);
            assert_eq!(
                range.is_some(),
                (1..=most).contains(&pages),
                "{address:#x} {pages}"
            );
            if let Some(range) = range {
                assert_eq!((range.address(), range.pages()), (first, pages));
                assert_eq!(range.end(), address + pages * 4096);
            }
        }
    }
    let range = range(CHOICE, 16);
    assert_eq!((range.address().get(), range.pages().get()), (CHOICE, 16));
    assert_eq!(range.end(), CHOICE + 0x1_0000);
}

#[test]
fn every_answer_of_the_page_has_its_numbers() {
    let map = |place| Request::Map {
        place,
        access: Access::ReadWrite,
    };
    let map_shared = |address| Request::MapShared { share: 31, address };
    let shared = |range, access| Answer::MapShared { range, access };
    let last_256 = END - 0x10_0000;
    let share = Request::Share {
        range: range(CHOICE, 1),
        access: SharedAccess::ReadWrite,
        program: 12,
    };
    let map_device = |place| Request::MapDevice {
        device: DeviceAddress::new(0x8000_0000).unwrap(),
        access: DeviceAccess::Combine,
        place,
    };
    let usage = |used, limit, given| Answer::Usage {
        used,
        limit: Limit::new(limit).unwrap(),
        given,
    };
    for (request, answer, words) in [
        (
            Request::Describe,
            Answer::Describe { version: VERSION },
            [1, 3, 0, 0],
        ),
        // The example of `map`, and step 1 of the example at the end.
        (
            map(Place::Any(pages(16))),
            Answer::Map {
                address: address(CHOICE),
            },
            [0x2000_0000_0000, 0, 0, 0],
        ),
        (
            map(Place::At(range(START, 1))),
            Answer::Map {
                address: address(START),
            },
            [START, 0, 0, 0],
        ),
        (
            map(Place::Any(pages(256))),
            Answer::Map {
                address: address(last_256),
            },
            [last_256, 0, 0, 0],
        ),
        (
            Request::Unmap {
                range: range(START, 1),
            },
            Answer::Unmap,
            [0; 4],
        ),
        (share, Answer::Share { share: 31 }, [31, 0, 0, 0]),
        (share, Answer::Share { share: 0 }, [0; 4]),
        (
            share,
            Answer::Share { share: u64::MAX },
            [u64::MAX, 0, 0, 0],
        ),
        // Step 4.
        (
            map_shared(None),
            shared(range(CHOICE, 1), SharedAccess::ReadWrite),
            [0x2000_0000_0000, 1, 3, 0],
        ),
        (
            map_shared(Some(address(START))),
            shared(range(START, 1), SharedAccess::Read),
            [START, 1, 1, 0],
        ),
        (
            map_shared(Some(address(last_256))),
            shared(range(last_256, 256), SharedAccess::ReadWrite),
            [last_256, 256, 3, 0],
        ),
        // The example of `map_device`.
        (
            map_device(Place::Any(pages(256))),
            Answer::MapDevice {
                address: address(CHOICE),
            },
            [0x2000_0000_0000, 0, 0, 0],
        ),
        (
            map_device(Place::At(range(last_256, 256))),
            Answer::MapDevice {
                address: address(last_256),
            },
            [last_256, 0, 0, 0],
        ),
        (Request::Usage, usage(80, 80, 0), [80, 80, 0, 0]),
        (Request::Usage, usage(1000, 1000, 920), [1000, 1000, 920, 0]),
        (
            Request::Usage,
            usage(u64::MAX, u64::MAX, 0),
            [u64::MAX, u64::MAX, 0, 0],
        ),
    ] {
        assert_eq!(answer.encode(), message(0, words));
        assert_eq!(Answer::decode(&request, &message(0, words)), Ok(answer));
        for error in [Error::Gone, Error::NotFound, wrong(0), wrong(2)] {
            let refused = Answer::decode(&request, &error.encode());
            assert_eq!(refused, Err(Failure::Error(error)));
        }
    }
}

#[test]
fn an_answer_that_breaks_the_protocol_is_malformed() {
    let requests = requests();
    for words in all_words() {
        // The last word of an answer is never used, so few values are enough.
        if words[3] <= 1 {
            for (_, request) in &requests {
                check_answer(request, words);
            }
        }
    }
}

proptest! {
    #![proptest_config(Config {
        cases: 2000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn random_messages_are_checked_like_the_page(
        label in prop_oneof![9 => 0x1_0000..0x1_0018_u64, 1 => any::<u64>()],
        device in prop_oneof![3 => (0..1_u64 << 35).prop_map(|page| page * 4096), 1 => any::<u64>()],
        address in any_address(),
        size in prop_oneof![
            0..300_u64,
            (0..8_u64, 0..300_u64).prop_map(|(access, pages)| (access << 32) + pages),
            any_address(),
        ],
        third in prop_oneof![0..8_u64, any::<u64>()],
        fourth in prop_oneof![9 => Just(0_u64), 1 => any::<u64>()],
    ) {
        check(&message(label, [address, size, third, fourth]));
        check(&message(label, [address, size, 0, 0]));
        check(&message(MAP_DEVICE, [device, size, address, fourth]));
        check(&message(MAP_DEVICE, [device, size % (2 << 32), address, 0]));
    }

    #[test]
    fn random_answers_are_checked_like_the_page(
        which in any::<proptest::sample::Index>(),
        address in any_address(),
        second in prop_oneof![Just(0_u64), 1..300_u64, any::<u64>()],
        third in 0..8_u64,
        label in prop_oneof![0..12_u64, any::<u64>()],
    ) {
        let (typed, request) = *which.get(&requests());
        check_answer(&request, [address, second, third, 0]);
        check_answer(&request, [address, 0, 0, 0]);
        let sent = message(label, [second, 0, 0, 0]);
        match Answer::decode(&typed, &sent) {
            Ok(answer) => prop_assert_eq!(answer.encode(), sent),
            Err(Failure::Error(error)) => prop_assert_eq!(error.encode(), sent),
            Err(Failure::Malformed) => {}
        }
    }
}

/// Addresses that are often valid, or near the end of the free part, and any others.
fn any_address() -> impl Strategy<Value = u64> {
    prop_oneof![
        1 => Just(0),
        4 => (0..END / 4096 + 2).prop_map(|page| page * 4096),
        4 => (0..300_u64).prop_map(|pages| END - pages * 4096),
        1 => any::<u64>(),
    ]
}
