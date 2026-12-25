//! Tests of protocol 2 against `docs/spec/process-server.md`. The numbers here are those
//! of the page, and not the constants of the crate.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use std::num::NonZeroU64;

use abi::SlotName;
use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::memory::{Access, Address, Limit, Pages, Range};
use protocol::programs::{
    self, Answer, Crash, Ending, FillRange, Interrupt, ObjectKind, Permission, PortRange, Priority,
    Request, SourceAddress, StartAddress, VERSION,
};
use protocol::{Argument, Error, Failure, Message, Name, ProgramNumber, TypedAnswer, TypedRequest};

const DESCRIBE: u64 = 0x2_0000;
const CREATE: u64 = 0x2_0010;
const FILL: u64 = 0x2_0011;
const ALLOW: u64 = 0x2_0012;
const BEGIN: u64 = 0x2_0013;
const EXIT: u64 = 0x2_0014;
const STOP: u64 = 0x2_0015;
const WAIT: u64 = 0x2_0016;
const MAKE: u64 = 0x2_0017;
const OFFER: u64 = 0x2_0018;
const CONNECT: u64 = 0x2_0019;
const CONNECT_LATER: u64 = 0x2_001a;
const LISTEN: u64 = 0x2_001b;
const WATCH: u64 = 0x2_001c;
const NEXT_GONE: u64 = 0x2_001d;
const GIVE_PORTS: u64 = 0x2_001f;
const UNWATCH: u64 = 0x2_0020;
const GIVE_INTERRUPT: u64 = 0x2_0021;

const LABELS: [u64; 18] = [
    DESCRIBE,
    CREATE,
    FILL,
    ALLOW,
    BEGIN,
    EXIT,
    STOP,
    WAIT,
    MAKE,
    OFFER,
    CONNECT,
    CONNECT_LATER,
    LISTEN,
    WATCH,
    NEXT_GONE,
    GIVE_PORTS,
    UNWATCH,
    GIVE_INTERRUPT,
];

/// The part that is free for `map`.
const START: u64 = 0x1_0000;
const END: u64 = 0x7000_0000_0000;

/// The words of some names, and of the longest one.
const ECHO: u64 = 0x6f68_6365;
const LONGEST: [u64; 3] = [
    0x6867_6665_6463_6261,
    0x706f_6e6d_6c6b_6a69,
    0x7877_7675_7473_7271,
];

/// The highest number of a program, and the one after it.
const HIGHEST: u64 = 0xffff_ffff_ffff;
const TOO_HIGH: u64 = 1 << 48;

/// Read and Write, in the upper half of a word.
const READ_WRITE: u64 = 3 << 32;

const SLOT: SlotName = SlotName::own(9);

fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

/// `InvalidArgument` with this number.
fn wrong(number: u64) -> Error {
    Error::InvalidArgument(Argument::from_number(number).unwrap())
}

/// Values for a word: both sides of every limit, parts of names and text, and Pages
/// together with access.
const WORDS: [u64; 32] = [
    0,
    1,
    2,
    3,
    4,
    10,
    62,
    63,
    79,
    80,
    START,
    0x2000_0000_0800,
    // The last interrupt, and the one after it.
    175,
    176,
    // The last port, and the number of all ports.
    0xffff,
    0x1_0000,
    // Room for 65, 64 and 1 Pages.
    END - 0x4_1000,
    END - 0x4_0000,
    END - 0x1000,
    END - 1,
    END,
    ECHO,
    LONGEST[0],
    0x0a61_2061,
    HIGHEST,
    (1 << 48) + 2,
    (4 << 48) + 2,
    READ_WRITE + 1,
    READ_WRITE + 64,
    READ_WRITE + 65,
    (2 << 32) + 1,
    u64::MAX,
];

/// Every combination of four of them.
fn all_words() -> impl Iterator<Item = [u64; 4]> {
    let count = WORDS.len();
    (0..count.pow(4))
        .map(move |number| [0, 1, 2, 3].map(|position| WORDS[number / count.pow(position) % count]))
}

/// Whether words hold characters, all of them allowed, and then only zeros.
fn are_characters(words: &[u64], is_allowed: impl Fn(u8) -> bool) -> bool {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let length = bytes
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |last| last + 1);
    length > 0 && bytes[..length].iter().all(|byte| is_allowed(*byte))
}

fn is_name(words: &[u64]) -> bool {
    are_characters(words, |byte| (0x21..=0x7e).contains(&byte))
}

/// Returns the number of the first condition that does not hold.
fn first_wrong(conditions: &[(u64, bool)]) -> Option<u64> {
    conditions
        .iter()
        .find(|(_, holds)| !holds)
        .map(|(number, _)| *number)
}

/// What the page says about a message: `None` if it is a valid request.
fn expected_error(message: &Message) -> Option<Error> {
    let words = message.words;
    let used = match message.label {
        DESCRIBE | LISTEN | NEXT_GONE => 0,
        EXIT | STOP | WAIT | MAKE | WATCH | UNWATCH => 1,
        CREATE | BEGIN | OFFER | CONNECT | CONNECT_LATER | GIVE_PORTS => 3,
        GIVE_INTERRUPT => 2,
        FILL | ALLOW => 4,
        _ => return Some(Error::UnknownOperation),
    };
    if words[used..].iter().any(|word| *word != 0) {
        return Some(wrong(0));
    }
    let [first, second, third, fourth] = words;
    let argument = match message.label {
        CREATE => first_wrong(&[(1, first >= 80), (2, second <= 62), (3, third <= 1)]),
        FILL => {
            let (pages, access) = (fourth % (1 << 32), fourth / (1 << 32));
            let right_pages = (1..=64).contains(&pages);
            let right_address = second.is_multiple_of(4096) && (START..END).contains(&second);
            first_wrong(&[
                (2, right_address),
                (2, !right_pages || second <= END - pages * 4096),
                (3, third.is_multiple_of(4096)),
                (4, right_pages && [1, 3, 5].contains(&access)),
            ])
        }
        ALLOW => first_wrong(&[
            (1, (1..=3).contains(&(first / TOO_HIGH))),
            (2, is_name(&words[1..])),
        ]),
        BEGIN => first_wrong(&[(2, second < END)]),
        MAKE => first_wrong(&[(1, first == 2 || first == 3)]),
        OFFER | CONNECT | CONNECT_LATER => first_wrong(&[(1, is_name(&words[..3]))]),
        LISTEN => first_wrong(&[(5, message.capability.is_some())]),
        GIVE_PORTS => first_wrong(&[
            (2, second <= 0xffff),
            (3, third > 0 && third <= 0x1_0000 - second.min(0xffff)),
        ]),
        GIVE_INTERRUPT => first_wrong(&[(2, second <= 175)]),
        _ => None,
    };
    argument.map(wrong)
}

/// Checks a message against the page, with and without a capability, and that a valid
/// one encodes to the same again.
fn check(label: u64, words: [u64; 4]) {
    let without = message(label, words);
    for sent in [without, without.with_capability(SLOT)] {
        let request = Request::decode(&sent);
        assert_eq!(request.err(), expected_error(&sent), "{sent:x?}");
        if let Ok(request) = request {
            // Only `listen` asks for a capability. For all others, it is ignored.
            let again = if label == LISTEN { sent } else { without };
            assert_eq!(request.encode(), again);
        }
    }
}

/// What the page says about a successful answer to `request`.
fn is_answer(request: &Message, answer: &Message) -> bool {
    let words = answer.words;
    let [first, second, third, fourth] = words;
    // `init` is never created, and when it ends, nobody is left to hear of that.
    let is_other = (2..=HIGHEST).contains(&first);
    let (used, right) = match request.label {
        DESCRIBE => (2, first == 2 && second != 0),
        CREATE => (1, is_other),
        EXIT => (0, false),
        WAIT => {
            let wanted = request.words[0];
            let fault = second / 256;
            let ending = match second {
                0 => fourth == 0,
                1 => third == 0 && fourth == 0,
                _ => second % 256 == 2 && fault < 256 && (fault == 14 || third == 0),
            };
            (4, is_other && (wanted == 0 || wanted == first) && ending)
        }
        MAKE | OFFER => (0, answer.capability.is_some()),
        CONNECT | CONNECT_LATER => (
            1,
            (1..=HIGHEST).contains(&first) && answer.capability.is_some(),
        ),
        NEXT_GONE => (1, first == 0 || is_other),
        _ => (0, true),
    };
    right && words[used..].iter().all(|word| *word == 0)
}

/// Checks an answer that reports success against the page, with and without a
/// capability.
fn check_answer(typed: &Request, request: &Message, words: [u64; 4]) {
    let without = message(0, words);
    for sent in [without, without.with_capability(SLOT)] {
        match Answer::decode(typed, &sent) {
            Ok(answer) => {
                assert!(is_answer(request, &sent), "{request:x?} {sent:x?}");
                let takes = [MAKE, OFFER, CONNECT, CONNECT_LATER].contains(&request.label);
                assert_eq!(answer.encode(), if takes { sent } else { without });
            }
            Err(failure) => {
                assert!(!is_answer(request, &sent), "{request:x?} {sent:x?}");
                assert_eq!(failure, Failure::Malformed);
            }
        }
    }
}

fn create(limit: u64, priority: u64, avx512: bool) -> Request {
    Request::Create {
        limit: Limit::new(limit).unwrap(),
        priority: Priority::new(priority).unwrap(),
        avx512,
    }
}

fn fill(program: u64, there: u64, here: u64, pages: u64, access: Access) -> Request {
    let pages = Pages::new(pages).unwrap();
    let range = Range::new(Address::new(there).unwrap(), pages).unwrap();
    Request::Fill {
        program,
        target: FillRange::new(range).unwrap(),
        source: SourceAddress::new(here).unwrap(),
        access,
    }
}

fn allow(program: u64, permission: Permission, name: Name) -> Request {
    Request::Allow {
        program: ProgramNumber::new(program),
        permission,
        name,
    }
}

fn begin(program: u64, start: u64, argument: u64) -> Request {
    Request::Begin {
        program,
        start: StartAddress::new(start).unwrap(),
        argument,
    }
}

fn wait(program: u64) -> Request {
    Request::Wait {
        program: NonZeroU64::new(program),
    }
}

fn give_ports(program: u64, first: u64, count: u64) -> Request {
    Request::GivePorts {
        program,
        ports: PortRange::new(first, count).unwrap(),
    }
}

fn give_interrupt(program: u64, interrupt: u64) -> Request {
    Request::GiveInterrupt {
        program,
        interrupt: Interrupt::new(interrupt).unwrap(),
    }
}

/// Requests with their numbers, among them the smallest and the largest.
fn requests() -> Vec<(Request, Message)> {
    let [first, second, third] = LONGEST;
    let longest = name("abcdefghijklmnopqrstuvwx");
    let echo = name("echo");
    let last_64 = END - 0x4_0000;
    let highest_page = u64::MAX - 0xfff;
    let mut requests: Vec<(Request, Message)> = [
        (Request::Describe, DESCRIBE, [0; 4]),
        // Steps 1 and 4 of the example.
        (create(1000, 10, false), CREATE, [1000, 10, 0, 0]),
        (create(1000, 20, false), CREATE, [1000, 20, 0, 0]),
        (create(80, 0, false), CREATE, [80, 0, 0, 0]),
        (create(u64::MAX, 62, true), CREATE, [u64::MAX, 62, 1, 0]),
        (
            fill(0, START, 0, 1, Access::Read),
            FILL,
            [0, 0x1_0000, 0, 0x1_0000_0001],
        ),
        (
            fill(2, START, 0x7800_0000_0000, 3, Access::ReadExecute),
            FILL,
            [2, 0x1_0000, 0x7800_0000_0000, 0x5_0000_0003],
        ),
        (
            fill(u64::MAX, last_64, highest_page, 64, Access::ReadWrite),
            FILL,
            [u64::MAX, last_64, highest_page, 0x3_0000_0040],
        ),
        // Steps 2 and 4.
        (
            allow(2, Permission::Connect, echo),
            ALLOW,
            [0x0001_0000_0000_0002, ECHO, 0, 0],
        ),
        (
            allow(3, Permission::Offer, echo),
            ALLOW,
            [0x0002_0000_0000_0003, ECHO, 0, 0],
        ),
        (
            allow(0, Permission::Connect, name("!")),
            ALLOW,
            [0x0001_0000_0000_0000, 0x21, 0, 0],
        ),
        (
            allow(HIGHEST, Permission::ConnectAndOffer, longest),
            ALLOW,
            [0x0003_ffff_ffff_ffff, first, second, third],
        ),
        (begin(0, 0, 0), BEGIN, [0; 4]),
        (begin(2, 0x1_2345, 7), BEGIN, [2, 0x1_2345, 7, 0]),
        (
            begin(u64::MAX, END - 1, u64::MAX),
            BEGIN,
            [u64::MAX, 0x6fff_ffff_ffff, u64::MAX, 0],
        ),
        // Step 10.
        (Request::Exit { code: 0 }, EXIT, [0; 4]),
        (Request::Exit { code: u64::MAX }, EXIT, [u64::MAX, 0, 0, 0]),
        (Request::Stop { program: 0 }, STOP, [0; 4]),
        (Request::Stop { program: 2 }, STOP, [2, 0, 0, 0]),
        (
            Request::Stop { program: u64::MAX },
            STOP,
            [u64::MAX, 0, 0, 0],
        ),
        // Step 12.
        (wait(0), WAIT, [0; 4]),
        (wait(1), WAIT, [1, 0, 0, 0]),
        (wait(2), WAIT, [2, 0, 0, 0]),
        (wait(HIGHEST), WAIT, [HIGHEST, 0, 0, 0]),
        (wait(TOO_HIGH), WAIT, [TOO_HIGH, 0, 0, 0]),
        (wait(u64::MAX), WAIT, [u64::MAX, 0, 0, 0]),
        // Step 8.
        (
            Request::Make {
                kind: ObjectKind::Notification,
            },
            MAKE,
            [2, 0, 0, 0],
        ),
        (
            Request::Make {
                kind: ObjectKind::Reply,
            },
            MAKE,
            [3, 0, 0, 0],
        ),
        // Step 9.
        (Request::Watch { program: 2 }, WATCH, [2, 0, 0, 0]),
        (Request::Watch { program: 0 }, WATCH, [0; 4]),
        (
            Request::Watch { program: u64::MAX },
            WATCH,
            [u64::MAX, 0, 0, 0],
        ),
        // Step 11.
        (Request::NextGone, NEXT_GONE, [0; 4]),
        (give_ports(4, 0x3f8, 8), GIVE_PORTS, [4, 0x3f8, 8, 0]),
        (give_ports(0, 0, 0x1_0000), GIVE_PORTS, [0, 0, 0x1_0000, 0]),
        (give_ports(2, 0xffff, 1), GIVE_PORTS, [2, 0xffff, 1, 0]),
        (Request::Unwatch { program: 2 }, UNWATCH, [2, 0, 0, 0]),
        (
            Request::Unwatch { program: u64::MAX },
            UNWATCH,
            [u64::MAX, 0, 0, 0],
        ),
        (give_interrupt(4, 12), GIVE_INTERRUPT, [4, 12, 0, 0]),
        (give_interrupt(0, 0), GIVE_INTERRUPT, [0; 4]),
        (
            give_interrupt(u64::MAX, 175),
            GIVE_INTERRUPT,
            [u64::MAX, 175, 0, 0],
        ),
    ]
    .into_iter()
    .map(|(request, label, words)| (request, message(label, words)))
    .collect();
    for (name, words) in [
        // Steps 3 and 5.
        (echo, [ECHO, 0, 0, 0]),
        (name("~"), [0x7e, 0, 0, 0]),
        (longest, [first, second, third, 0]),
    ] {
        requests.push((Request::Offer { name }, message(OFFER, words)));
        requests.push((Request::Connect { name }, message(CONNECT, words)));
        let later = message(CONNECT_LATER, words);
        requests.push((Request::ConnectLater { name }, later));
    }
    for notification in [SLOT, SlotName::from_raw(0), SlotName::from_raw(u64::MAX)] {
        let sent = message(LISTEN, [0; 4]).with_capability(notification);
        requests.push((Request::Listen { notification }, sent));
    }
    requests
}

#[test]
fn every_request_of_the_page_has_its_numbers() {
    for (request, sent) in requests() {
        assert_eq!(request.encode(), sent);
        assert_eq!(Request::decode(&sent), Ok(request));
    }
}

#[test]
fn the_constants_are_those_of_the_page() {
    assert_eq!((programs::NUMBER.get(), VERSION.get()), (2, 1));
    let operations = [
        programs::CREATE,
        programs::FILL,
        programs::ALLOW,
        programs::BEGIN,
        programs::EXIT,
        programs::STOP,
        programs::WAIT,
        programs::MAKE,
        programs::OFFER,
        programs::CONNECT,
        programs::CONNECT_LATER,
        programs::LISTEN,
        programs::WATCH,
        programs::NEXT_GONE,
        programs::GIVE_PORTS,
        programs::UNWATCH,
        programs::GIVE_INTERRUPT,
    ];
    // There is no operation 30.
    assert!(operations.into_iter().eq((16..=29).chain(31..=33)));
    assert_eq!(programs::ROOT_SLOT.raw(), 1);
    assert_eq!(programs::PORTS_SLOT.raw(), 2);
    let interrupts = programs::INTERRUPT_SLOTS.map(SlotName::raw);
    assert_eq!(interrupts, [3, 4, 5, 6]);
    assert_eq!((programs::MAX_INTERRUPTS, Interrupt::LAST), (4, 175));
    assert_eq!(programs::LAST_SLOT.raw(), 255);
    assert_eq!(programs::ROOT_PRIORITY, 63);
    assert_eq!((Priority::MAX, Priority::INIT.get()), (62, 62));
    assert_eq!(programs::MAX_PROGRAMS, 4096);
    assert_eq!(programs::MAX_FILL_PAGES, 64);
    assert_eq!(programs::MAX_NAMES, 16);
    assert_eq!(programs::MAX_SERVICES, 4);
    assert_eq!(programs::MAX_OBJECTS, 32);
    assert_eq!(programs::MAX_CONNECTIONS, 32);
    assert_eq!(programs::MAX_WATCHED, 128);
    assert_eq!(programs::INIT_NAME, "init");
}

/// For each word of each request, every kind of wrong value and its number.
#[test]
fn every_wrong_value_gives_its_number() {
    let there = [
        0,
        1,
        0x1000,
        START - 0x1000,
        START - 1,
        START + 1,
        END - 1,
        END,
        END + 0x1000,
        u64::MAX - 0xfff,
        u64::MAX,
    ];
    let here = [1, 0x800, 0xfff, 0x1001, END - 1, u64::MAX];
    // Pages and access in one word. Each is wrong for another reason.
    let sizes = [
        0,
        1,
        64,
        READ_WRITE,
        READ_WRITE + 65,
        READ_WRITE + 256,
        READ_WRITE + 257,
        READ_WRITE + 0xffff_ffff,
        (2 << 32) + 1,
        (4 << 32) + 1,
        (6 << 32) + 1,
        (7 << 32) + 1,
        (8 << 32) + 1,
        (1 << 63) + READ_WRITE + 1,
        u64::MAX,
    ];
    let permissions = [0, 2, HIGHEST, (4 << 48) + 2, (0x8001 << 48) + 2, u64::MAX];
    // No characters, a space, a character after a zero, and one that is not ASCII.
    let names = [0, 0x2061, 0x6100_6161, 0x6100, 0x7f61, 0x8061, u64::MAX];
    let valid_fill = [2, START, 0, READ_WRITE + 1];
    let valid_allow = [(1 << 48) + 2, ECHO, 0, 0];
    let valid_begin = [2, START, 7, 0];
    let valid_create = [1000, 10, 0, 0];
    let valid_name = [ECHO, 0, 0, 0];

    let check_word = |label, valid: [u64; 4], position: usize, values: &[u64], number| {
        // `listen` needs a capability, and all others ignore it.
        let decode = |words| Request::decode(&message(label, words).with_capability(SLOT));
        assert!(decode(valid).is_ok());
        for value in values {
            let mut words = valid;
            words[position] = *value;
            assert_eq!(decode(words), Err(wrong(number)), "{label:#x} {words:x?}");
        }
    };
    check_word(CREATE, valid_create, 0, &[0, 1, 79], 1);
    check_word(CREATE, valid_create, 1, &[63, 64, 1 << 32, u64::MAX], 2);
    check_word(CREATE, valid_create, 2, &[2, 3, 1 << 32, u64::MAX], 3);
    check_word(FILL, valid_fill, 1, &there, 2);
    check_word(FILL, valid_fill, 2, &here, 3);
    check_word(FILL, valid_fill, 3, &sizes, 4);
    check_word(ALLOW, valid_allow, 0, &permissions, 1);
    check_word(ALLOW, valid_allow, 1, &names, 2);
    check_word(BEGIN, valid_begin, 1, &[END, END + 1, u64::MAX], 2);
    let kinds = [0, 1, 4, 5, (1 << 32) + 2, u64::MAX];
    check_word(MAKE, [2, 0, 0, 0], 0, &kinds, 1);
    for label in [OFFER, CONNECT, CONNECT_LATER] {
        check_word(label, valid_name, 0, &names, 1);
        // The name is one argument, which starts in word 1. Here it has a hole.
        check_word(label, valid_name, 1, &[0x61, u64::MAX], 1);
        check_word(label, valid_name, 2, &[0x61, u64::MAX], 1);
    }
    check_word(ALLOW, valid_allow, 2, &[0x61, u64::MAX], 2);
    check_word(ALLOW, valid_allow, 3, &[0x61, u64::MAX], 2);
    let valid_ports = [4, 0x3f8, 8, 0];
    let too_many = [0, 0x1_0000 - 0x3f8 + 1, 0x1_0000, u64::MAX];
    check_word(GIVE_PORTS, valid_ports, 1, &[0x1_0000, u64::MAX], 2);
    check_word(GIVE_PORTS, valid_ports, 2, &too_many, 3);
    let valid_interrupt = [4, 12, 0, 0];
    // The third one would be fine with 8 bits, and the fourth one with 32.
    let too_high = [176, 255, 256 + 12, (1 << 32) + 12, u64::MAX];
    check_word(GIVE_INTERRUPT, valid_interrupt, 1, &too_high, 2);

    for (label, valid, unused) in [
        (DESCRIBE, [0; 4], 0..4),
        (CREATE, valid_create, 3..4),
        (BEGIN, valid_begin, 3..4),
        (EXIT, [0; 4], 1..4),
        (STOP, [2, 0, 0, 0], 1..4),
        (WAIT, [0; 4], 1..4),
        (MAKE, [2, 0, 0, 0], 1..4),
        (OFFER, valid_name, 3..4),
        (CONNECT, valid_name, 3..4),
        (CONNECT_LATER, valid_name, 3..4),
        (LISTEN, [0; 4], 0..4),
        (WATCH, [2, 0, 0, 0], 1..4),
        (UNWATCH, [2, 0, 0, 0], 1..4),
        (GIVE_PORTS, valid_ports, 3..4),
        (GIVE_INTERRUPT, valid_interrupt, 2..4),
        (NEXT_GONE, [0; 4], 0..4),
    ] {
        for position in unused {
            check_word(label, valid, position, &[1, 1 << 63, u64::MAX], 0);
        }
    }

    let without = message(LISTEN, [0; 4]);
    assert_eq!(Request::decode(&without), Err(wrong(5)));
}

#[test]
fn every_permission_every_priority_and_every_interrupt() {
    for what in 0..=0xffff_u64 {
        let result = Request::decode(&message(ALLOW, [(what << 48) + 2, ECHO, 0, 0]));
        assert_eq!(result.is_ok(), (1..=3).contains(&what));
        assert_eq!(
            Permission::from_number(what).map(Permission::number),
            (1..=3).contains(&what).then_some(what)
        );
        assert_eq!(
            ObjectKind::from_number(what).map(ObjectKind::number),
            (2..=3).contains(&what).then_some(what)
        );
        assert_eq!(
            Priority::new(what).map(Priority::get),
            (what <= 62).then_some(what)
        );
        assert_eq!(
            Interrupt::new(what).map(Interrupt::get),
            (what <= 175).then_some(what)
        );
    }
}

#[test]
fn a_target_that_ends_too_high_is_an_error_of_its_address() {
    for pages in 1..=64 {
        let highest = END - pages * 4096;
        let decode = |there, here, access: u64| {
            let words = [2, there, here, (access << 32) + pages];
            Request::decode(&message(FILL, words))
        };
        assert!(decode(highest, 0, 3).is_ok());
        assert_eq!(decode(highest + 4096, 0, 3), Err(wrong(2)));
        // It counts before errors in the words 3 and 4.
        assert_eq!(decode(highest + 4096, 1, 7), Err(wrong(2)));
    }
    // The number of Pages is not right alone, so word 4 is wrong, or word 3 before it.
    for pages in [65, 256, 257] {
        let size = READ_WRITE + pages;
        let decode = |here| Request::decode(&message(FILL, [2, END - 0x1000, here, size]));
        assert_eq!(decode(0), Err(wrong(4)));
        assert_eq!(decode(1), Err(wrong(3)));
    }
}

#[test]
fn the_first_of_two_errors_counts() {
    for (label, words, number) in [
        (CREATE, [79, 63, 2, 0], 1),
        (CREATE, [80, 63, 2, 0], 2),
        (CREATE, [79, 10, 2, 0], 1),
        (CREATE, [79, 63, 2, 1], 0),
        (FILL, [2, 0, 1, 0], 2),
        (FILL, [2, 0, 0, 0], 2),
        (FILL, [2, START, 1, 0], 3),
        (ALLOW, [2, 0, 0, 0], 1),
        (BEGIN, [2, END, 7, 1], 0),
        (MAKE, [0, 1, 0, 0], 0),
        (OFFER, [0, 0, 0, 1], 0),
        (CONNECT, [0, 0, 0, 1], 0),
        (CONNECT_LATER, [0, 0, 0, 1], 0),
        (GIVE_PORTS, [2, 0x1_0000, 0, 0], 2),
        (GIVE_PORTS, [2, 0x1_0000, 0, 1], 0),
        (GIVE_INTERRUPT, [2, 176, 1, 0], 0),
        (GIVE_INTERRUPT, [2, 176, 0, 1], 0),
        // Without the capability as well.
        (LISTEN, [0, 0, 0, 1], 0),
    ] {
        assert_eq!(Request::decode(&message(label, words)), Err(wrong(number)));
    }
    // An unknown operation counts before all others.
    let unknown = message(0x2_001e, [1, 0, 0, 1]);
    assert_eq!(Request::decode(&unknown), Err(Error::UnknownOperation));
}

#[test]
fn every_combination_of_words_is_checked_like_the_page() {
    for words in all_words() {
        for label in LABELS {
            check(label, words);
        }
    }
}

#[test]
fn every_other_label_is_unknown() {
    for operation in 0..=0xffff {
        for words in [[0; 4], [u64::MAX; 4]] {
            check(0x2_0000 + operation, words);
        }
    }
    for protocol in (0..=0xffff).filter(|protocol| *protocol != 2) {
        check(protocol * 65_536 + 20, [0; 4]);
    }
    for label in [abi::FAULT, (1 << 32) + EXIT, u64::MAX] {
        check(label, [0; 4]);
    }
}

#[test]
fn every_answer_of_the_page_has_its_numbers() {
    let connect = Request::Connect { name: name("echo") };
    let later = Request::ConnectLater { name: name("echo") };
    let make = Request::Make {
        kind: ObjectKind::Notification,
    };
    let offer = Request::Offer { name: name("echo") };
    let listen = Request::Listen { notification: SLOT };
    let watch = Request::Watch { program: 2 };
    let capability = SLOT;
    let created = |program| Answer::Create {
        program: number(program),
    };
    let gone = |program| Answer::NextGone {
        program: ProgramNumber::new(program),
    };
    let ended = |program, ending| Answer::Wait {
        program: number(program),
        ending,
    };
    let crash = |fault, address| Ending::Crashed(Crash::new(fault, address, 0x1_2345).unwrap());
    let connected = |server| Answer::Connect {
        server: number(server),
        capability,
    };
    let connected_later = |server| Answer::ConnectLater {
        server: number(server),
        capability,
    };
    let without = |words| message(0, words);
    let with = |words| message(0, words).with_capability(SLOT);
    for (request, answer, sent) in [
        (
            Request::Describe,
            Answer::Describe { version: VERSION },
            without([2, 1, 0, 0]),
        ),
        // Steps 1 and 4 of the example.
        (create(1000, 10, false), created(2), without([2, 0, 0, 0])),
        (create(1000, 20, false), created(3), without([3, 0, 0, 0])),
        (
            create(80, 0, false),
            created(HIGHEST),
            without([HIGHEST, 0, 0, 0]),
        ),
        (
            fill(2, START, 0, 1, Access::Read),
            Answer::Fill,
            without([0; 4]),
        ),
        (
            allow(2, Permission::Connect, name("echo")),
            Answer::Allow,
            without([0; 4]),
        ),
        (begin(2, START, 0), Answer::Begin, without([0; 4])),
        (Request::Stop { program: 2 }, Answer::Stop, without([0; 4])),
        // Step 12.
        (
            wait(0),
            ended(2, Ending::Exited { code: 0 }),
            without([2, 0, 0, 0]),
        ),
        (
            wait(HIGHEST),
            ended(HIGHEST, Ending::Exited { code: u64::MAX }),
            without([HIGHEST, 0, u64::MAX, 0]),
        ),
        (wait(2), ended(2, Ending::Stopped), without([2, 1, 0, 0])),
        (
            wait(2),
            ended(2, crash(14, 8)),
            without([2, 0xe02, 8, 0x1_2345]),
        ),
        (
            wait(2),
            ended(2, crash(6, 0)),
            without([2, 0x602, 0, 0x1_2345]),
        ),
        // Step 8.
        (make, Answer::Make { capability }, with([0; 4])),
        (listen, Answer::Listen, without([0; 4])),
        // Steps 5 and 6.
        (offer, Answer::Offer { capability }, with([0; 4])),
        (later, connected_later(3), with([3, 0, 0, 0])),
        (later, connected_later(HIGHEST), with([HIGHEST, 0, 0, 0])),
        // `init` can offer a service too.
        (connect, connected(1), with([1, 0, 0, 0])),
        (connect, connected(HIGHEST), with([HIGHEST, 0, 0, 0])),
        // Step 9.
        (watch, Answer::Watch, without([0; 4])),
        // Step 11.
        (Request::NextGone, gone(2), without([2, 0, 0, 0])),
        (Request::NextGone, gone(0), without([0; 4])),
        (
            Request::NextGone,
            gone(HIGHEST),
            without([HIGHEST, 0, 0, 0]),
        ),
        (give_ports(4, 0x3f8, 8), Answer::GivePorts, without([0; 4])),
        (
            Request::Unwatch { program: 2 },
            Answer::Unwatch,
            without([0; 4]),
        ),
        (
            give_interrupt(4, 12),
            Answer::GiveInterrupt,
            without([0; 4]),
        ),
    ] {
        assert_eq!(answer.encode(), sent);
        assert_eq!(Answer::decode(&request, &sent), Ok(answer));
    }
}

#[test]
fn every_request_can_get_an_error() {
    for (request, _) in requests() {
        for error in [Error::Gone, Error::NotFound, wrong(0), wrong(5)] {
            let refused = Answer::decode(&request, &error.encode());
            assert_eq!(refused, Err(Failure::Error(error)));
        }
    }
}

#[test]
fn nothing_reports_that_exit_has_succeeded() {
    let exit = Request::Exit { code: 0 };
    let decode = |words| Answer::decode(&exit, &message(0, words));
    assert_eq!(decode([0; 4]), Err(Failure::Malformed));
    assert_eq!(decode([1, 2, 3, 4]), Err(Failure::Malformed));
}

#[test]
fn an_answer_that_breaks_the_protocol_is_malformed() {
    // More values for `how` than the other words need.
    let hows = [0, 1, 2, 3, 0x102, 0xe02, 0xff02, 0x1_0002, u64::MAX];
    let requests = requests();
    for words in all_words() {
        // Only `wait` uses the words 3 and 4, and compares them with 0.
        if words[2] > 1 || words[3] > 1 {
            continue;
        }
        for (typed, request) in &requests {
            check_answer(typed, request, words);
            if request.label == WAIT {
                for how in hows {
                    check_answer(typed, request, [words[0], how, words[2], words[3]]);
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(Config {
        cases: 4000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn random_messages_are_checked_like_the_page(
        label in prop_oneof![9 => 0x2_0000..0x2_0022_u64, 1 => any::<u64>()],
        first in any_word(),
        second in any_word(),
        third in any_word(),
        fourth in any_word(),
    ) {
        check(label, [first, second, third, fourth]);
        check(label, [first, second, third, 0]);
        check(label, [first, second, 0, 0]);
        check(label, [first, 0, 0, 0]);
        check(FILL, [first, second, third, fourth]);
    }

    #[test]
    fn random_answers_are_checked_like_the_page(
        which in any::<proptest::sample::Index>(),
        first in prop_oneof![0..5_u64, any::<u64>()],
        second in prop_oneof![0..3_u64, (0..300_u64).prop_map(|fault| 2 + 256 * fault)],
        third in prop_oneof![Just(0_u64), any::<u64>()],
        fourth in prop_oneof![Just(0_u64), any::<u64>()],
        label in prop_oneof![1..12_u64, any::<u64>()],
    ) {
        let (typed, request) = which.get(&requests()).to_owned();
        check_answer(&typed, &request, [first, second, third, fourth]);
        check_answer(&typed, &request, [first, 0, 0, 0]);
        let sent = message(label, [first, 0, 0, 0]);
        match Answer::decode(&typed, &sent) {
            Ok(_) => prop_assert_eq!(label, 0),
            Err(Failure::Error(error)) => prop_assert_eq!(error.encode(), sent),
            Err(Failure::Malformed) => {}
        }
    }
}

/// Numbers, addresses, Pages with access, and text: often valid, and sometimes not.
fn any_word() -> impl Strategy<Value = u64> {
    prop_oneof![
        0..100_u64,
        (0..END / 4096 + 2).prop_map(|page| page * 4096),
        (0..80_u64).prop_map(|pages| END - pages * 4096),
        (0..8_u64, 0..80_u64).prop_map(|(access, pages)| (access << 32) + pages),
        (0..5_u64, 0..9_u64).prop_map(|(what, program)| (what << 48) + program),
        any::<[u8; 8]>()
            .prop_map(|bytes| { u64::from_le_bytes(bytes.map(|byte| b'!' + byte % 94)) }),
        any::<u64>(),
    ]
}
