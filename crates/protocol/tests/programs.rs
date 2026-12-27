//! Tests of protocol 2 against `docs/spec/process-server.md`. The numbers here are those
//! of the page, and not the constants of the crate. The operations from 57 on are on
//! `docs/spec/copies.md`.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use std::num::NonZeroU64;

use abi::SlotName;
use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::memory::{Access, Address, DeviceAddress, DeviceRange, Limit, Pages, Range};
use protocol::pci::Place;
use protocol::programs::{
    self, Amount, Answer, ClockRate, Colour, Crash, Ending, FillRange, Interrupt, MessageInterrupt,
    ObjectKind, Overview, Permission, PortRange, PowerOff, Priority, ProgramNote, ProgramState,
    Recipients, Request, Screen, Signal, SignalSet, SourceAddress, StartAddress, TimeNote, VERSION,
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
const SCREEN: u64 = 0x2_0022;
const GIVE_MEMORY: u64 = 0x2_0023;
const SET_NAME: u64 = 0x2_0024;
const ALLOW_INSPECT: u64 = 0x2_0025;
const NEXT_PROGRAM: u64 = 0x2_0026;
const NAME_OF: u64 = 0x2_0027;
const MEMORY: u64 = 0x2_0028;
const CLOCK_RATE: u64 = 0x2_0029;
const CREATOR: u64 = 0x2_002a;
const PCI_AREA: u64 = 0x2_002b;
const DEVICE_IS_OFF: u64 = 0x2_002d;
const GIVE_SHARE: u64 = 0x2_002e;
const TIME_OF: u64 = 0x2_002f;
const GIVE_DEVICE: u64 = 0x2_0030;
const INTERRUPT_MESSAGE: u64 = 0x2_0031;
const MARK_UNTRUSTED: u64 = 0x2_0032;
const IS_UNTRUSTED: u64 = 0x2_0033;
const POWER_OFF: u64 = 0x2_0034;
const KERNEL_TEXT: u64 = 0x2_0035;
const GIVE_MORE_PORTS: u64 = 0x2_0036;
const BOOT_DISK: u64 = 0x2_0037;
const MAY_CONNECT: u64 = 0x2_0038;
const ALLOW_COPIES: u64 = 0x2_0039;
const CREATE_HERE: u64 = 0x2_003a;
const COPY: u64 = 0x2_003b;
const BECOME: u64 = 0x2_003c;
const WAIT_NOW: u64 = 0x2_003d;
const HANDLE: u64 = 0x2_003e;
const SEND_SIGNAL: u64 = 0x2_003f;
const NEXT_SIGNAL: u64 = 0x2_0040;
const SET_GROUP: u64 = 0x2_0041;
const GROUP_OF: u64 = 0x2_0042;

const LABELS: [u64; 50] = [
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
    SCREEN,
    GIVE_MEMORY,
    SET_NAME,
    ALLOW_INSPECT,
    NEXT_PROGRAM,
    NAME_OF,
    MEMORY,
    CLOCK_RATE,
    CREATOR,
    PCI_AREA,
    DEVICE_IS_OFF,
    GIVE_SHARE,
    TIME_OF,
    GIVE_DEVICE,
    INTERRUPT_MESSAGE,
    MARK_UNTRUSTED,
    IS_UNTRUSTED,
    POWER_OFF,
    KERNEL_TEXT,
    GIVE_MORE_PORTS,
    BOOT_DISK,
    MAY_CONNECT,
    ALLOW_COPIES,
    CREATE_HERE,
    COPY,
    BECOME,
    WAIT_NOW,
    HANDLE,
    SEND_SIGNAL,
    NEXT_SIGNAL,
    SET_GROUP,
    GROUP_OF,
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

/// The first physical address that is too high.
const DEVICE_END: u64 = 1 << 47;

/// Read and Write, in the upper half of a word.
const READ_WRITE: u64 = 3 << 32;

const SLOT: SlotName = SlotName::own(9);

/// Signal 9 in a set: "bit `n` − 1 stands for signal `n`".
const KILL: u64 = 1 << 8;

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
const WORDS: [u64; 43] = [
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
    // The first interrupt that is a message, the last one, and those next to them.
    127,
    128,
    175,
    // The last interrupt, and the one after it.
    176,
    177,
    // The whole time of the processor, and more than that.
    1000,
    1001,
    // The number of all buses, and the settings of the first one.
    256,
    0xb000_0000,
    // The last port, and the number of all ports.
    0xffff,
    0x1_0000,
    // Room for 65, 64 and 1 Pages.
    END - 0x4_1000,
    END - 0x4_0000,
    END - 0x1000,
    END - 1,
    END,
    // The last Page that a device can have, and the first address behind it.
    DEVICE_END - 0x1000,
    DEVICE_END,
    // The Pages of all physical addresses, and one more.
    1 << 35,
    (1 << 35) + 1,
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
        DESCRIBE | LISTEN | NEXT_GONE | SCREEN | MEMORY | CLOCK_RATE | PCI_AREA => 0,
        POWER_OFF | BOOT_DISK => 0,
        EXIT | STOP | WAIT | MAKE | WATCH | UNWATCH => 1,
        ALLOW_INSPECT | NEXT_PROGRAM | NAME_OF | CREATOR => 1,
        DEVICE_IS_OFF | TIME_OF | INTERRUPT_MESSAGE => 1,
        MARK_UNTRUSTED | IS_UNTRUSTED | KERNEL_TEXT => 1,
        GIVE_MORE_PORTS => 3,
        CREATE | BEGIN | OFFER | CONNECT | CONNECT_LATER | GIVE_PORTS | GIVE_MEMORY => 3,
        GIVE_INTERRUPT | GIVE_SHARE | GIVE_DEVICE => 2,
        FILL | ALLOW | SET_NAME | MAY_CONNECT | BECOME => 4,
        SEND_SIGNAL => 3,
        CREATE_HERE | COPY | WAIT_NOW | HANDLE | SET_GROUP => 2,
        ALLOW_COPIES | NEXT_SIGNAL | GROUP_OF => 1,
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
        KERNEL_TEXT => first_wrong(&[(1, first <= 2048)]),
        GIVE_PORTS | GIVE_MORE_PORTS => first_wrong(&[
            (2, second <= 0xffff),
            (3, third > 0 && third <= 0x1_0000 - second.min(0xffff)),
        ]),
        GIVE_INTERRUPT => first_wrong(&[(2, second <= 176)]),
        GIVE_DEVICE => first_wrong(&[(2, second <= 0xffff)]),
        INTERRUPT_MESSAGE => first_wrong(&[(1, (128..=175).contains(&first))]),
        GIVE_SHARE => first_wrong(&[(2, (1..=1000).contains(&second))]),
        GIVE_MEMORY => first_wrong(&[
            (2, second.is_multiple_of(4096) && second < DEVICE_END),
            (
                3,
                third > 0 && third <= DEVICE_END.saturating_sub(second) / 4096,
            ),
        ]),
        SET_NAME | MAY_CONNECT => first_wrong(&[(2, is_name(&words[1..]))]),
        CREATE_HERE => first_wrong(&[(1, first <= 62), (2, second <= 1)]),
        COPY => first_wrong(&[(2, first != 0 || second == 0)]),
        BECOME => first_wrong(&[(2, second < END)]),
        WAIT_NOW => first_wrong(&[(2, second <= 1)]),
        // In the order of the list of `send_signal`, which names word 1 last.
        SEND_SIGNAL => first_wrong(&[
            (2, second <= 64),
            (3, third <= 2),
            (1, third != 2 || first == 0),
        ]),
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
            // "Bit 8, for signal 9, is ignored" in `handle` and `become`, so it need not
            // come back.
            let mut ignored = again;
            match label {
                HANDLE => ignored.words[0] &= !KILL,
                BECOME => ignored.words[3] &= !KILL,
                _ => {}
            }
            let found = request.encode();
            assert!(found == again || found == ignored, "{found:x?}");
        }
    }
}

/// Whether an answer names a creator for `init`, or 0 as the creator of another program.
fn has_wrong_creator(request: &Message, words: [u64; 4]) -> bool {
    let [first, _, _, fourth] = words;
    let (program, creator) = match request.label {
        NEXT_PROGRAM => (first, fourth),
        CREATOR => (request.words[0], first),
        _ => return false,
    };
    program != 0 && (program == 1) != (creator == 0)
}

/// What the page says about a successful answer to `request`.
fn is_answer(request: &Message, answer: &Message) -> bool {
    let words = answer.words;
    let [first, second, third, fourth] = words;
    // `init` is never created, and when it ends, nobody is left to hear of that.
    let is_other = (2..=HIGHEST).contains(&first);
    let (used, right) = match request.label {
        DESCRIBE => (2, first == 2 && second != 0),
        CREATE | CREATE_HERE => (1, is_other),
        // "On success, there is no answer."
        EXIT | BECOME => (0, false),
        COPY => {
            let wanted = request.words[0];
            (2, is_other && (wanted == 0 || wanted == first))
        }
        HANDLE => (1, first & KILL == 0),
        SEND_SIGNAL => (1, true),
        NEXT_SIGNAL => {
            // "The lowest signal of this set that waits, or 0", and "all others".
            let asked = request.words[0];
            let right = match first {
                0 => second & asked == 0,
                1..=64 => {
                    let bit = 1 << (first - 1);
                    asked & bit != 0 && second & bit == 0 && second & asked & (bit - 1) == 0
                }
                _ => false,
            };
            (2, right)
        }
        GROUP_OF => (
            2,
            (1..=HIGHEST).contains(&first) && (1..=HIGHEST).contains(&second),
        ),
        WAIT | WAIT_NOW => {
            let wanted = request.words[0];
            let fault = second / 256;
            let ending = match second {
                0 => fourth == 0,
                1 => third == 0 && fourth == 0,
                // The number of a signal is where the fault of a crash is.
                _ if second % 256 == 3 => {
                    (1..=64).contains(&fault) && fault != 17 && third == 0 && fourth == 0
                }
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
        SCREEN => {
            let (width, height) = (second % (1 << 32), second / (1 << 32));
            let is_screen = width > 0 && height > 0 && fourth < 1 << 48;
            (4, words == [0; 4] || is_screen)
        }
        NEXT_PROGRAM => {
            let is_program = (1..=HIGHEST).contains(&first) && first > request.words[0];
            let is_note = is_program && (1..=4).contains(&second) && fourth <= HIGHEST;
            (4, words == [0; 4] || is_note)
        }
        NAME_OF => (3, words[..3] == [0; 3] || is_name(&words[..3])),
        MEMORY => (4, second <= first && third <= fourth),
        CLOCK_RATE => (2, first > 0 && second <= 1),
        CREATOR => (1, first <= HIGHEST),
        PCI_AREA => {
            // The last bus has at most the number 255.
            let is_count = (1..=256).contains(&third) && second <= 256 - third;
            let is_place = first != 0 && first.is_multiple_of(1 << 20);
            let ends = is_count && first <= DEVICE_END - (third << 20);
            (3, words[..3] == [0; 3] || (is_place && ends))
        }
        DEVICE_IS_OFF => (1, true),
        GIVE_DEVICE | IS_UNTRUSTED | MAY_CONNECT => (1, first <= 1),
        POWER_OFF => {
            // A port with 16 bits is never the last one, and no port has no number.
            let is_control = |word: u64| word % 65_536 != 65_535 && word / 65_536 <= 7;
            let is_there = |word: u64| !word.is_multiple_of(65_536);
            let is_known = is_there(first)
                && is_control(first)
                && (second == 0 || (is_there(second) && is_control(second)))
                && (third == 0 || (is_there(third) && third / 65_536 <= 255));
            (3, words[..3] == [0; 3] || is_known)
        }
        KERNEL_TEXT => {
            let bytes: Vec<u8> = words[1..]
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect();
            let mut unused = bytes.iter().skip(first.min(24) as usize);
            (4, first <= 24 && unused.all(|byte| *byte == 0))
        }
        INTERRUPT_MESSAGE | BOOT_DISK => (2, true),
        TIME_OF => {
            let is_share = (1..=HIGHEST).contains(&first) && (1..=1000).contains(&second);
            (3, words[..3] == [0; 3] || is_share)
        }
        _ => (0, true),
    };
    right && words[used..].iter().all(|word| *word == 0)
}

/// Checks an answer that reports success against the page, with and without a
/// capability.
fn check_answer(typed: &Request, request: &Message, words: [u64; 4]) {
    if has_wrong_creator(request, words) {
        // `only_init_has_no_creator` checks these.
        return;
    }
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

fn may_connect(program: u64, text: &str) -> Request {
    let name = name(text);
    Request::MayConnect { program, name }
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

fn give_more_ports(program: u64, first: u64, count: u64) -> Request {
    Request::GiveMorePorts {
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

fn give_share(program: u64, amount: u64) -> Request {
    Request::GiveShare {
        program,
        amount: Amount::new(amount).unwrap(),
    }
}

fn give_device(program: u64, place: u16) -> Request {
    Request::GiveDevice {
        program,
        place: Place(place),
    }
}

fn interrupt_message(number: u64) -> Request {
    let interrupt = Interrupt::new(number).unwrap();
    Request::InterruptMessage {
        interrupt: MessageInterrupt::new(interrupt).unwrap(),
    }
}

fn give_memory(program: u64, address: u64, pages: u64) -> Request {
    let address = DeviceAddress::new(address).unwrap();
    Request::GiveMemory {
        program,
        range: DeviceRange::new(address, pages).unwrap(),
    }
}

fn create_here(priority: u64, avx512: bool) -> Request {
    Request::CreateHere {
        priority: Priority::new(priority).unwrap(),
        avx512,
    }
}

/// `copy` with these two words, where 0 as the program begins a copy.
fn copy(program: u64, address: u64) -> Request {
    Request::Copy {
        begun: NonZeroU64::new(program).map(|program| (program, address)),
    }
}

fn become_it(program: u64, start: u64, argument: u64, signals: u64) -> Request {
    Request::Become {
        program,
        start: StartAddress::new(start).unwrap(),
        argument,
        signals: SignalSet(signals),
    }
}

fn wait_now(program: u64, keep: bool) -> Request {
    Request::WaitNow {
        program: NonZeroU64::new(program),
        keep,
    }
}

fn handle(signals: u64, program: u64) -> Request {
    Request::Handle {
        signals: SignalSet(signals),
        program: NonZeroU64::new(program),
    }
}

/// `send_signal`, where 0 as the signal sends none.
fn send_signal(to: Recipients, signal: u64) -> Request {
    Request::SendSignal {
        to,
        signal: Signal::new(signal),
    }
}

fn next_signal(of: u64) -> Request {
    Request::NextSignal { of: SignalSet(of) }
}

fn set_group(program: u64, group: u64) -> Request {
    Request::SetGroup {
        program: NonZeroU64::new(program),
        group: NonZeroU64::new(group),
    }
}

fn group_of(program: u64) -> Request {
    Request::GroupOf {
        program: NonZeroU64::new(program),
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
            give_interrupt(u64::MAX, 176),
            GIVE_INTERRUPT,
            [u64::MAX, 176, 0, 0],
        ),
        (Request::Screen, SCREEN, [0; 4]),
        // The example of `map_device`.
        (
            give_memory(9, 0x8000_0000, 1000),
            GIVE_MEMORY,
            [9, 0x8000_0000, 1000, 0],
        ),
        (give_memory(0, 0, 1 << 35), GIVE_MEMORY, [0, 0, 1 << 35, 0]),
        (
            give_memory(u64::MAX, DEVICE_END - 0x1000, 1),
            GIVE_MEMORY,
            [u64::MAX, 0x7fff_ffff_f000, 1, 0],
        ),
        (
            Request::SetName {
                program: 2,
                name: echo,
            },
            SET_NAME,
            [2, ECHO, 0, 0],
        ),
        (
            Request::SetName {
                program: u64::MAX,
                name: longest,
            },
            SET_NAME,
            [u64::MAX, first, second, third],
        ),
        (
            Request::AllowInspect { program: 2 },
            ALLOW_INSPECT,
            [2, 0, 0, 0],
        ),
        (
            Request::AllowInspect { program: u64::MAX },
            ALLOW_INSPECT,
            [u64::MAX, 0, 0, 0],
        ),
        (Request::NextProgram { after: 0 }, NEXT_PROGRAM, [0; 4]),
        (
            Request::NextProgram { after: 1 },
            NEXT_PROGRAM,
            [1, 0, 0, 0],
        ),
        (
            Request::NextProgram { after: u64::MAX },
            NEXT_PROGRAM,
            [u64::MAX, 0, 0, 0],
        ),
        (Request::NameOf { program: 2 }, NAME_OF, [2, 0, 0, 0]),
        (
            Request::NameOf { program: u64::MAX },
            NAME_OF,
            [u64::MAX, 0, 0, 0],
        ),
        (Request::Memory, MEMORY, [0; 4]),
        (Request::ClockRate, CLOCK_RATE, [0; 4]),
        (Request::Creator { program: 1 }, CREATOR, [1, 0, 0, 0]),
        (Request::Creator { program: 2 }, CREATOR, [2, 0, 0, 0]),
        (
            Request::Creator { program: u64::MAX },
            CREATOR,
            [u64::MAX, 0, 0, 0],
        ),
        (Request::PciArea, PCI_AREA, [0; 4]),
        (
            Request::DeviceIsOff { program: u64::MAX },
            DEVICE_IS_OFF,
            [u64::MAX, 0, 0, 0],
        ),
        (give_share(9, 1), GIVE_SHARE, [9, 1, 0, 0]),
        (
            give_share(u64::MAX, 1000),
            GIVE_SHARE,
            [u64::MAX, 1000, 0, 0],
        ),
        (Request::TimeOf { program: 14 }, TIME_OF, [14, 0, 0, 0]),
        // The disk at `00:03.0`, from the example of `pci`.
        (give_device(7, 24), GIVE_DEVICE, [7, 24, 0, 0]),
        (
            give_device(u64::MAX, u16::MAX),
            GIVE_DEVICE,
            [u64::MAX, 0xffff, 0, 0],
        ),
        (interrupt_message(128), INTERRUPT_MESSAGE, [128, 0, 0, 0]),
        (interrupt_message(175), INTERRUPT_MESSAGE, [175, 0, 0, 0]),
        (
            Request::MarkUntrusted { program: 0 },
            MARK_UNTRUSTED,
            [0; 4],
        ),
        (
            Request::MarkUntrusted { program: u64::MAX },
            MARK_UNTRUSTED,
            [u64::MAX, 0, 0, 0],
        ),
        (
            Request::IsUntrusted { program: 2 },
            IS_UNTRUSTED,
            [2, 0, 0, 0],
        ),
        (
            Request::IsUntrusted { program: u64::MAX },
            IS_UNTRUSTED,
            [u64::MAX, 0, 0, 0],
        ),
        (Request::PowerOff, POWER_OFF, [0; 4]),
        (Request::BootDisk, BOOT_DISK, [0; 4]),
        (Request::KernelText { place: 0 }, KERNEL_TEXT, [0; 4]),
        (
            Request::KernelText { place: 2048 },
            KERNEL_TEXT,
            [2048, 0, 0, 0],
        ),
        // The first port of QEMU, for `power`.
        (
            give_more_ports(11, 0x604, 2),
            GIVE_MORE_PORTS,
            [11, 0x604, 2, 0],
        ),
        (
            give_more_ports(u64::MAX, 0, 0x1_0000),
            GIVE_MORE_PORTS,
            [u64::MAX, 0, 0x1_0000, 0],
        ),
        (
            Request::MayConnect {
                program: 2,
                name: echo,
            },
            MAY_CONNECT,
            [2, ECHO, 0, 0],
        ),
        (
            Request::MayConnect {
                program: u64::MAX,
                name: longest,
            },
            MAY_CONNECT,
            [u64::MAX, first, second, third],
        ),
        (Request::BootDisk, BOOT_DISK, [0; 4]),
        (Request::AllowCopies { program: 0 }, ALLOW_COPIES, [0; 4]),
        (
            Request::AllowCopies { program: u64::MAX },
            ALLOW_COPIES,
            [u64::MAX, 0, 0, 0],
        ),
        // Step 6 of the example of `copies.md`.
        (create_here(20, false), CREATE_HERE, [20, 0, 0, 0]),
        (create_here(0, false), CREATE_HERE, [0; 4]),
        (create_here(62, true), CREATE_HERE, [62, 1, 0, 0]),
        // Steps 2 and 3.
        (copy(0, 0), COPY, [0; 4]),
        (copy(32, START), COPY, [32, START, 0, 0]),
        (copy(u64::MAX, u64::MAX), COPY, [u64::MAX, u64::MAX, 0, 0]),
        (copy(1, 0), COPY, [1, 0, 0, 0]),
        // Step 7.
        (
            become_it(33, START, 7, 1 << 16),
            BECOME,
            [33, START, 7, 1 << 16],
        ),
        (become_it(0, 0, 0, 0), BECOME, [0; 4]),
        (
            become_it(u64::MAX, END - 1, u64::MAX, !KILL),
            BECOME,
            [u64::MAX, END - 1, u64::MAX, !KILL],
        ),
        // Step 12.
        (wait_now(0, false), WAIT_NOW, [0; 4]),
        (wait_now(32, true), WAIT_NOW, [32, 1, 0, 0]),
        (wait_now(u64::MAX, false), WAIT_NOW, [u64::MAX, 0, 0, 0]),
        // Step 1.
        (handle(0x1_0002, 0), HANDLE, [0x1_0002, 0, 0, 0]),
        (handle(0, 0), HANDLE, [0; 4]),
        (handle(!KILL, u64::MAX), HANDLE, [!KILL, u64::MAX, 0, 0]),
        // Step 8.
        (
            send_signal(Recipients::Group(31), 2),
            SEND_SIGNAL,
            [31, 2, 1, 0],
        ),
        (
            send_signal(Recipients::Program(31), 2),
            SEND_SIGNAL,
            [31, 2, 0, 0],
        ),
        (send_signal(Recipients::Program(0), 0), SEND_SIGNAL, [0; 4]),
        (
            send_signal(Recipients::Program(u64::MAX), 64),
            SEND_SIGNAL,
            [u64::MAX, 64, 0, 0],
        ),
        (
            send_signal(Recipients::Group(u64::MAX), 1),
            SEND_SIGNAL,
            [u64::MAX, 1, 1, 0],
        ),
        (send_signal(Recipients::Pot, 9), SEND_SIGNAL, [0, 9, 2, 0]),
        (send_signal(Recipients::Pot, 0), SEND_SIGNAL, [0, 0, 2, 0]),
        // Step 10.
        (next_signal(0x1_0002), NEXT_SIGNAL, [0x1_0002, 0, 0, 0]),
        (next_signal(0), NEXT_SIGNAL, [0; 4]),
        (next_signal(u64::MAX), NEXT_SIGNAL, [u64::MAX, 0, 0, 0]),
        (set_group(0, 0), SET_GROUP, [0; 4]),
        (set_group(32, 31), SET_GROUP, [32, 31, 0, 0]),
        (
            set_group(u64::MAX, u64::MAX),
            SET_GROUP,
            [u64::MAX, u64::MAX, 0, 0],
        ),
        (group_of(0), GROUP_OF, [0; 4]),
        (group_of(31), GROUP_OF, [31, 0, 0, 0]),
        (group_of(u64::MAX), GROUP_OF, [u64::MAX, 0, 0, 0]),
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
    assert_eq!((programs::NUMBER.get(), VERSION.get()), (2, 10));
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
        programs::SCREEN,
        programs::GIVE_MEMORY,
        programs::SET_NAME,
        programs::ALLOW_INSPECT,
        programs::NEXT_PROGRAM,
        programs::NAME_OF,
        programs::MEMORY,
        programs::CLOCK_RATE,
        programs::CREATOR,
        programs::PCI_AREA,
        programs::DEVICE_IS_OFF,
        programs::GIVE_SHARE,
        programs::TIME_OF,
        programs::GIVE_DEVICE,
        programs::INTERRUPT_MESSAGE,
        programs::MARK_UNTRUSTED,
        programs::IS_UNTRUSTED,
        programs::POWER_OFF,
        programs::KERNEL_TEXT,
        programs::GIVE_MORE_PORTS,
        programs::BOOT_DISK,
        programs::MAY_CONNECT,
        programs::ALLOW_COPIES,
        programs::CREATE_HERE,
        programs::COPY,
        programs::BECOME,
        programs::WAIT_NOW,
        programs::HANDLE,
        programs::SEND_SIGNAL,
        programs::NEXT_SIGNAL,
        programs::SET_GROUP,
        programs::GROUP_OF,
    ];
    // There are no operations 30 and 44.
    let numbers = (16..=29).chain(31..=43).chain(45..=66);
    assert!(operations.into_iter().eq(numbers));
    assert_eq!(programs::ROOT_SLOT.raw(), 1);
    assert_eq!(programs::PORTS_SLOT.raw(), 2);
    let interrupts = programs::INTERRUPT_SLOTS.map(SlotName::raw);
    assert_eq!(interrupts, [3, 4, 5, 6]);
    assert_eq!((programs::MAX_INTERRUPTS, Interrupt::LAST), (4, 176));
    let more_ports = programs::MORE_PORTS_SLOTS.map(SlotName::raw);
    assert_eq!(more_ports, [7, 8, 9]);
    assert_eq!(programs::LAST_SLOT.raw(), 255);
    let text = (programs::MAX_KERNEL_TEXT, programs::KERNEL_TEXT_PIECE);
    assert_eq!(text, (2048, 24));
    assert_eq!(programs::ROOT_PRIORITY, 63);
    assert_eq!((Priority::MAX, Priority::INIT.get()), (62, 62));
    assert_eq!(programs::MAX_PROGRAMS, 4096);
    assert_eq!(programs::MAX_FILL_PAGES, 64);
    assert_eq!(programs::MAX_NAMES, 16);
    assert_eq!(programs::MAX_SERVICES, 4);
    assert_eq!(programs::MAX_OBJECTS, 32);
    assert_eq!(programs::MAX_CONNECTIONS, 32);
    assert_eq!(programs::MAX_WATCHED, 256);
    assert_eq!(programs::MAX_DEVICE_GRANTS, 8);
    assert_eq!(programs::MAX_DEVICE_PROGRAMS, 32);
    assert_eq!(programs::DEVICE_COST, 12);
    let messages = (MessageInterrupt::FIRST, MessageInterrupt::LAST);
    assert_eq!(messages, (128, 175));
    assert_eq!(programs::INIT_NAME, "init");
    let own = [programs::ROOT_TIME, programs::INIT_TIME].map(Amount::get);
    assert_eq!((own, programs::MAX_GIVEN_TIME), ([50, 20], 920));
    assert_eq!((programs::MAX_GIVEN_SHARES, Amount::MAX), (62, 1000));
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
    check_word(GIVE_MORE_PORTS, valid_ports, 1, &[0x1_0000, u64::MAX], 2);
    check_word(GIVE_MORE_PORTS, valid_ports, 2, &too_many, 3);
    let after_the_text = [2049, 4096, 1 << 32, u64::MAX];
    check_word(KERNEL_TEXT, [2048, 0, 0, 0], 0, &after_the_text, 1);
    let valid_interrupt = [4, 12, 0, 0];
    // The third one would be fine with 8 bits, and the fourth one with 32.
    let too_high = [177, 255, 256 + 12, (1 << 32) + 12, u64::MAX];
    check_word(GIVE_INTERRUPT, valid_interrupt, 1, &too_high, 2);
    let valid_share = [9, 125, 0, 0];
    let amounts = [0, 1001, 1024 + 125, (1 << 32) + 125, u64::MAX];
    check_word(GIVE_SHARE, valid_share, 1, &amounts, 2);
    let valid_device = [7, 24, 0, 0];
    let places = [0x1_0000, 0x1_0018, (1 << 32) + 24, u64::MAX];
    check_word(GIVE_DEVICE, valid_device, 1, &places, 2);
    let valid_message = [128, 0, 0, 0];
    let others = [0, 1, 127, 176, 177, 256 + 128, (1 << 32) + 128, u64::MAX];
    check_word(INTERRUPT_MESSAGE, valid_message, 0, &others, 1);
    let valid_memory = [9, 0x8000_0000, 1000, 0];
    let addresses = [
        1,
        0x800,
        0x8000_0001,
        DEVICE_END - 1,
        DEVICE_END,
        DEVICE_END + 0x1000,
        u64::MAX - 0xfff,
        u64::MAX,
    ];
    let most = (DEVICE_END - 0x8000_0000) / 4096;
    // With the last ones, the size in bytes would be 0 or 4,096 in 64 bits.
    let too_many = [0, most + 1, 1 << 35, 1 << 52, (1 << 52) + 1, u64::MAX];
    check_word(GIVE_MEMORY, valid_memory, 1, &addresses, 2);
    check_word(GIVE_MEMORY, valid_memory, 2, &too_many, 3);
    let valid_set_name = [2, ECHO, 0, 0];
    for label in [SET_NAME, MAY_CONNECT] {
        check_word(label, valid_set_name, 1, &names, 2);
        check_word(label, valid_set_name, 2, &[0x61, u64::MAX], 2);
        check_word(label, valid_set_name, 3, &[0x61, u64::MAX], 2);
    }

    let valid_here = [20, 0, 0, 0];
    check_word(CREATE_HERE, valid_here, 0, &[63, 64, 1 << 32, u64::MAX], 1);
    check_word(CREATE_HERE, valid_here, 1, &[2, 3, 1 << 32, u64::MAX], 2);
    check_word(COPY, [0; 4], 1, &[1, START, u64::MAX], 2);
    let valid_become = [33, START, 7, 1 << 16];
    check_word(BECOME, valid_become, 1, &[END, END + 1, u64::MAX], 2);
    check_word(WAIT_NOW, [32, 0, 0, 0], 1, &[2, 3, 1 << 32, u64::MAX], 2);
    let valid_send = [31, 2, 1, 0];
    let no_signals = [65, 66, 256 + 2, (1 << 32) + 2, u64::MAX];
    check_word(SEND_SIGNAL, valid_send, 1, &no_signals, 2);
    let no_kinds = [3, 4, 256, (1 << 32) + 1, u64::MAX];
    check_word(SEND_SIGNAL, valid_send, 2, &no_kinds, 3);
    // For the whole pot, no program is named.
    check_word(SEND_SIGNAL, [0, 2, 2, 0], 0, &[1, 31, u64::MAX], 1);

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
        (GIVE_SHARE, valid_share, 2..4),
        (TIME_OF, [2, 0, 0, 0], 1..4),
        (GIVE_DEVICE, valid_device, 2..4),
        (INTERRUPT_MESSAGE, valid_message, 1..4),
        (MARK_UNTRUSTED, [2, 0, 0, 0], 1..4),
        (IS_UNTRUSTED, [2, 0, 0, 0], 1..4),
        (POWER_OFF, [0; 4], 0..4),
        (BOOT_DISK, [0; 4], 0..4),
        (KERNEL_TEXT, [0; 4], 1..4),
        (GIVE_MORE_PORTS, valid_ports, 3..4),
        (BOOT_DISK, [0; 4], 0..4),
        (NEXT_GONE, [0; 4], 0..4),
        (SCREEN, [0; 4], 0..4),
        (GIVE_MEMORY, valid_memory, 3..4),
        (ALLOW_INSPECT, [2, 0, 0, 0], 1..4),
        (NEXT_PROGRAM, [0; 4], 1..4),
        (NAME_OF, [2, 0, 0, 0], 1..4),
        (MEMORY, [0; 4], 0..4),
        (CLOCK_RATE, [0; 4], 0..4),
        (CREATOR, [2, 0, 0, 0], 1..4),
        (ALLOW_COPIES, [2, 0, 0, 0], 1..4),
        (CREATE_HERE, valid_here, 2..4),
        (COPY, [0; 4], 2..4),
        (WAIT_NOW, [0; 4], 2..4),
        (HANDLE, [0; 4], 2..4),
        (SEND_SIGNAL, valid_send, 3..4),
        (NEXT_SIGNAL, [0; 4], 1..4),
        (SET_GROUP, [0; 4], 2..4),
        (GROUP_OF, [0; 4], 1..4),
    ] {
        for position in unused {
            check_word(label, valid, position, &[1, 1 << 63, u64::MAX], 0);
        }
    }

    let without = message(LISTEN, [0; 4]);
    assert_eq!(Request::decode(&without), Err(wrong(5)));
}

#[test]
fn every_permission_priority_interrupt_and_amount() {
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
            Amount::new(what).map(Amount::get),
            (1..=1000).contains(&what).then_some(what)
        );
        assert_eq!(
            Interrupt::new(what).map(Interrupt::get),
            (what <= 176).then_some(what)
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
        (GIVE_MORE_PORTS, [2, 0x1_0000, 0, 0], 2),
        (GIVE_MORE_PORTS, [2, 0x1_0000, 0, 1], 0),
        (KERNEL_TEXT, [2049, 1, 0, 0], 0),
        (GIVE_INTERRUPT, [2, 177, 1, 0], 0),
        (GIVE_INTERRUPT, [2, 177, 0, 1], 0),
        (GIVE_SHARE, [2, 0, 1, 0], 0),
        (GIVE_SHARE, [2, 1001, 0, 1], 0),
        (GIVE_DEVICE, [2, 0x1_0000, 0, 1], 0),
        (INTERRUPT_MESSAGE, [127, 1, 0, 0], 0),
        (GIVE_MEMORY, [2, 1, 0, 0], 2),
        (GIVE_MEMORY, [2, 1, 0, 1], 0),
        (GIVE_MEMORY, [2, DEVICE_END, 1, 0], 2),
        (GIVE_MEMORY, [2, DEVICE_END - 0x1000, 2, 0], 3),
        (CREATE_HERE, [63, 2, 0, 0], 1),
        (CREATE_HERE, [63, 2, 1, 0], 0),
        (COPY, [0, 1, 1, 0], 0),
        (BECOME, [0, END, 0, u64::MAX], 2),
        (WAIT_NOW, [0, 2, 0, 1], 0),
        (SEND_SIGNAL, [0, 65, 3, 0], 2),
        (SEND_SIGNAL, [5, 65, 2, 0], 2),
        (SEND_SIGNAL, [5, 65, 2, 1], 0),
        // Without the capability as well.
        (LISTEN, [0, 0, 0, 1], 0),
    ] {
        assert_eq!(Request::decode(&message(label, words)), Err(wrong(number)));
    }
    // An unknown operation counts before all others.
    for label in [0x2_001e, 0x2_002c] {
        let unknown = message(label, [1, 0, 0, 1]);
        assert_eq!(Request::decode(&unknown), Err(Error::UnknownOperation));
    }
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

/// The screen of the example of `screen`.
const EXAMPLE_SCREEN: Screen = Screen {
    address: 0x8000_0000,
    width: 1280,
    height: 800,
    row_size: 5120,
    bits_per_pixel: 32,
    red: Colour { shift: 16, size: 8 },
    green: Colour { shift: 8, size: 8 },
    blue: Colour { shift: 0, size: 8 },
};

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
    let next = |after| Request::NextProgram { after };
    let note = |program, state, pages, creator| Answer::NextProgram {
        program: Some(ProgramNote {
            program: number(program),
            state,
            pages,
            creator: ProgramNumber::new(creator),
        }),
    };
    let without = |words| message(0, words);
    let with = |words| message(0, words).with_capability(SLOT);
    for (request, answer, sent) in [
        (
            Request::Describe,
            Answer::Describe { version: VERSION },
            without([2, 10, 0, 0]),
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
        (
            Request::Screen,
            Answer::Screen { screen: None },
            without([0; 4]),
        ),
        (
            Request::Screen,
            Answer::Screen {
                screen: Some(EXAMPLE_SCREEN),
            },
            // The numbers of the page.
            without([
                0x8000_0000,
                0x0000_0320_0000_0500,
                0x0000_0020_0000_1400,
                0x0000_0800_0808_0810,
            ]),
        ),
        (
            give_memory(9, 0x8000_0000, 1000),
            Answer::GiveMemory,
            without([0; 4]),
        ),
        (
            Request::SetName {
                program: 2,
                name: name("echo"),
            },
            Answer::SetName,
            without([0; 4]),
        ),
        (
            Request::AllowInspect { program: 2 },
            Answer::AllowInspect,
            without([0; 4]),
        ),
        (
            next(0),
            Answer::NextProgram { program: None },
            without([0; 4]),
        ),
        (
            next(0),
            note(1, ProgramState::Running, 89, 0),
            without([1, 2, 89, 0]),
        ),
        (
            next(1),
            note(2, ProgramState::New, 80, 1),
            without([2, 1, 80, 1]),
        ),
        (
            next(2),
            note(7, ProgramState::Ending, 100, 3),
            without([7, 3, 100, 3]),
        ),
        (
            next(HIGHEST - 1),
            note(HIGHEST, ProgramState::Ended, 0, HIGHEST - 1),
            without([HIGHEST, 4, 0, HIGHEST - 1]),
        ),
        (
            Request::NameOf { program: 2 },
            Answer::NameOf { name: None },
            without([0; 4]),
        ),
        (
            Request::NameOf { program: 2 },
            Answer::NameOf {
                name: Some(name("echo")),
            },
            without([ECHO, 0, 0, 0]),
        ),
        (
            Request::Memory,
            Answer::Memory(Overview {
                pages: 32_768,
                free: 30_000,
                programs: 5,
                places: 409,
            }),
            without([32_768, 30_000, 5, 409]),
        ),
        (
            Request::ClockRate,
            Answer::ClockRate(ClockRate {
                per_second: 3_000_000_000,
                is_steady: true,
            }),
            without([3_000_000_000, 1, 0, 0]),
        ),
        (
            Request::ClockRate,
            Answer::ClockRate(ClockRate {
                per_second: u64::MAX,
                is_steady: false,
            }),
            without([u64::MAX, 0, 0, 0]),
        ),
        (
            Request::Creator { program: 1 },
            Answer::Creator { creator: None },
            without([0; 4]),
        ),
        (
            Request::Creator { program: 5 },
            Answer::Creator {
                creator: Some(number(HIGHEST)),
            },
            without([HIGHEST, 0, 0, 0]),
        ),
        (give_share(9, 125), Answer::GiveShare, without([0; 4])),
        (
            Request::TimeOf { program: 21 },
            Answer::TimeOf {
                time: Some(TimeNote {
                    owner: number(14),
                    amount: Amount::new(125).unwrap(),
                    nanoseconds: 3_041_000_000,
                }),
            },
            without([14, 125, 3_041_000_000, 0]),
        ),
        (
            Request::TimeOf { program: 1 },
            Answer::TimeOf {
                time: Some(TimeNote {
                    owner: number(1),
                    amount: Amount::new(1).unwrap(),
                    nanoseconds: 0,
                }),
            },
            without([1, 1, 0, 0]),
        ),
        (
            Request::TimeOf { program: 2 },
            Answer::TimeOf { time: None },
            without([0; 4]),
        ),
        (
            give_device(7, 24),
            Answer::GiveDevice { is_limited: true },
            without([1, 0, 0, 0]),
        ),
        (
            give_device(7, 24),
            Answer::GiveDevice { is_limited: false },
            without([0; 4]),
        ),
        (
            interrupt_message(128),
            Answer::InterruptMessage {
                address: 0xfee0_0000,
                value: u64::MAX,
            },
            without([0xfee0_0000, u64::MAX, 0, 0]),
        ),
        (
            Request::MarkUntrusted { program: 2 },
            Answer::MarkUntrusted,
            without([0; 4]),
        ),
        (
            Request::IsUntrusted { program: 2 },
            Answer::IsUntrusted { is_untrusted: true },
            without([1, 0, 0, 0]),
        ),
        (
            Request::IsUntrusted { program: 2 },
            Answer::IsUntrusted {
                is_untrusted: false,
            },
            without([0; 4]),
        ),
        (Request::PowerOff, Answer::PowerOff(None), without([0; 4])),
        (
            Request::BootDisk,
            Answer::BootDisk { id: [0; 2] },
            without([0; 4]),
        ),
        // The first bytes of the page's example are 2e 0a 1c 5d.
        (
            Request::BootDisk,
            Answer::BootDisk {
                id: [0x1122_3344_5d1c_0a2e, u64::MAX],
            },
            without([0x1122_3344_5d1c_0a2e, u64::MAX, 0, 0]),
        ),
        // The example of the page, which is QEMU.
        (
            Request::PowerOff,
            Answer::PowerOff(Some(QEMU)),
            without([0x604, 0, 0x2_00b2, 0]),
        ),
        (
            Request::KernelText { place: 0 },
            Answer::KernelText {
                length: 24,
                bytes: *b"abcdefghijklmnopqrstuvwx",
            },
            without([24, LONGEST[0], LONGEST[1], LONGEST[2]]),
        ),
        (
            Request::KernelText { place: 2048 },
            Answer::KernelText {
                length: 0,
                bytes: [0; 24],
            },
            without([0; 4]),
        ),
        (
            give_more_ports(4, 0x604, 2),
            Answer::GiveMorePorts,
            without([0; 4]),
        ),
        (
            may_connect(30, "network"),
            Answer::MayConnect { is_allowed: true },
            without([1, 0, 0, 0]),
        ),
        (
            may_connect(30, "network-listen"),
            Answer::MayConnect { is_allowed: false },
            without([0; 4]),
        ),
        // The number `5d1c0a2e-…` begins with the bytes `2e 0a 1c 5d`.
        (
            Request::BootDisk,
            Answer::BootDisk {
                id: [0x4b6d_93f4_5d1c_0a2e, u64::MAX],
            },
            without([0x4b6d_93f4_5d1c_0a2e, u64::MAX, 0, 0]),
        ),
        (
            Request::BootDisk,
            Answer::BootDisk { id: [0; 2] },
            without([0; 4]),
        ),
        // The example of `copies.md`, step by step.
        (
            handle(0x1_0002, 0),
            Answer::Handle {
                before: SignalSet::EMPTY,
            },
            without([0; 4]),
        ),
        (
            copy(0, 0),
            Answer::Copy {
                program: number(32),
                next: NonZeroU64::new(START),
            },
            without([32, START, 0, 0]),
        ),
        (
            copy(32, START),
            Answer::Copy {
                program: number(32),
                next: None,
            },
            without([32, 0, 0, 0]),
        ),
        (
            create_here(20, false),
            Answer::CreateHere {
                program: number(33),
            },
            without([33, 0, 0, 0]),
        ),
        (
            send_signal(Recipients::Group(31), 2),
            Answer::SendSignal { programs: 2 },
            without([2, 0, 0, 0]),
        ),
        (
            next_signal(0x1_0002),
            Answer::NextSignal {
                signal: Signal::new(2),
                others: SignalSet(1 << 16),
            },
            without([2, 1 << 16, 0, 0]),
        ),
        (
            next_signal(0x1_0002),
            Answer::NextSignal {
                signal: Signal::new(17),
                others: SignalSet::EMPTY,
            },
            without([17, 0, 0, 0]),
        ),
        (
            wait_now(0, false),
            Answer::WaitNow {
                program: number(32),
                ending: Ending::Signalled(Signal::new(2).unwrap()),
            },
            without([32, 515, 0, 0]),
        ),
        // The other operations of the page.
        (
            Request::AllowCopies { program: 2 },
            Answer::AllowCopies,
            without([0; 4]),
        ),
        (
            wait_now(2, true),
            Answer::WaitNow {
                program: number(2),
                ending: crash(14, 8),
            },
            without([2, 0xe02, 8, 0x1_2345]),
        ),
        (
            wait(2),
            ended(2, Ending::Signalled(Signal::new(64).unwrap())),
            without([2, 0x4003, 0, 0]),
        ),
        (
            handle(0, 33),
            Answer::Handle {
                before: SignalSet(!KILL),
            },
            without([!KILL, 0, 0, 0]),
        ),
        // "If it is alone there, the answer is 0 programs."
        (
            send_signal(Recipients::Pot, 2),
            Answer::SendSignal { programs: 0 },
            without([0; 4]),
        ),
        // Nothing of the set waits, and all others stay.
        (
            next_signal(0),
            Answer::NextSignal {
                signal: None,
                others: SignalSet(0x1_0002),
            },
            without([0, 0x1_0002, 0, 0]),
        ),
        (set_group(32, 31), Answer::SetGroup, without([0; 4])),
        (
            group_of(32),
            Answer::GroupOf {
                group: number(31),
                first: number(31),
            },
            without([31, 31, 0, 0]),
        ),
        (
            group_of(0),
            Answer::GroupOf {
                group: number(1),
                first: number(HIGHEST),
            },
            without([1, HIGHEST, 0, 0]),
        ),
    ] {
        assert_eq!(answer.encode(), sent);
        assert_eq!(Answer::decode(&request, &sent), Ok(answer));
    }
}

#[test]
fn every_request_can_get_an_error() {
    for (request, _) in requests() {
        for error in [
            Error::Gone,
            Error::NotFound,
            Error::NotYet,
            wrong(0),
            wrong(5),
        ] {
            let refused = Answer::decode(&request, &error.encode());
            assert_eq!(refused, Err(Failure::Error(error)));
        }
    }
}

/// `next_program` and `creator` answer with 0 instead of a creator only for `init`.
#[test]
fn only_init_has_no_creator() {
    let next = Request::NextProgram { after: 0 };
    let creator = |program| Request::Creator { program };
    let mut wrong = vec![];
    for (request, words, is_right) in [
        (next, [1, 2, 89, 0], true),
        (next, [2, 2, 80, 1], true),
        (next, [2, 2, 80, 0], false),
        (next, [1, 2, 89, 2], false),
        (creator(1), [0; 4], true),
        (creator(2), [1, 0, 0, 0], true),
        (creator(2), [0; 4], false),
        (creator(1), [2, 0, 0, 0], false),
    ] {
        let answer = Answer::decode(&request, &message(0, words));
        assert_eq!(has_wrong_creator(&request.encode(), words), !is_right);
        if answer.is_ok() != is_right {
            wrong.push(answer);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What the kernel says about the screen, with numbers of 64 bits.
fn boot_screen() -> abi::Screen {
    abi::Screen {
        address: 0x8000_0000,
        width: 1280,
        height: 800,
        row_size: 5120,
        bits_per_pixel: 32,
        red_shift: 16,
        red_size: 8,
        green_shift: 8,
        green_size: 8,
        blue_shift: 0,
        blue_size: 8,
    }
}

#[test]
fn a_number_of_the_screen_that_does_not_fit_means_no_screen() {
    assert_eq!(Screen::from_boot(&boot_screen()), Some(EXAMPLE_SCREEN));
    assert_eq!(Screen::from_boot(&abi::Screen::default()), None);
    type Field = fn(&mut abi::Screen) -> &mut u64;
    let halves: [Field; 4] = [
        |screen| &mut screen.width,
        |screen| &mut screen.height,
        |screen| &mut screen.row_size,
        |screen| &mut screen.bits_per_pixel,
    ];
    let bytes: [Field; 6] = [
        |screen| &mut screen.red_shift,
        |screen| &mut screen.red_size,
        |screen| &mut screen.green_shift,
        |screen| &mut screen.green_size,
        |screen| &mut screen.blue_shift,
        |screen| &mut screen.blue_size,
    ];
    let halves = halves.map(|field| (field, u64::from(u32::MAX)));
    let bytes = bytes.map(|field| (field, u64::from(u8::MAX)));
    for (field, most) in halves.into_iter().chain(bytes) {
        for (value, fits) in [(most, true), (most + 1, false), (u64::MAX, false)] {
            let mut screen = boot_screen();
            *field(&mut screen) = value;
            let found = Screen::from_boot(&screen);
            assert_eq!(found.is_some(), fits, "{screen:?}");
            // Nothing is lost on the way through a message.
            if let Some(found) = found {
                assert_eq!(Screen::from_words(found.words()), Some(found));
            }
        }
    }
    // The address has a word of its own.
    let mut screen = boot_screen();
    screen.address = u64::MAX;
    assert_eq!(Screen::from_boot(&screen).unwrap().address, u64::MAX);
}

/// What QEMU needs to switch off.
const QEMU: PowerOff = PowerOff {
    control_a: 0x604,
    kind_a: 0,
    control_b: 0,
    kind_b: 0,
    command: 0xb2,
    enable: 2,
};

#[test]
fn a_number_that_does_not_fit_means_that_nobody_knows_how_to_switch_off() {
    let qemu = abi::PowerOff {
        control_a: 0x604,
        command: 0xb2,
        enable: 2,
        ..abi::PowerOff::default()
    };
    assert_eq!(PowerOff::from_boot(&qemu), Some(QEMU));
    assert_eq!(PowerOff::from_boot(&abi::PowerOff::default()), None);
    let two = abi::PowerOff {
        control_b: 0x704,
        ..qemu
    };
    type Field = fn(&mut abi::PowerOff) -> &mut u64;
    let fields: [(Field, u64); 6] = [
        (|power_off| &mut power_off.control_a, 65_534),
        (|power_off| &mut power_off.kind_a, 7),
        (|power_off| &mut power_off.control_b, 65_534),
        (|power_off| &mut power_off.kind_b, 7),
        (|power_off| &mut power_off.command, 65_535),
        (|power_off| &mut power_off.enable, 255),
    ];
    for (field, most) in fields {
        for (value, fits) in [(most, true), (most + 1, false), (u64::MAX, false)] {
            let mut power_off = two;
            *field(&mut power_off) = value;
            let found = PowerOff::from_boot(&power_off);
            assert_eq!(found.is_some(), fits, "{power_off:?}");
            if let Some(found) = found {
                assert_eq!(PowerOff::from_words(found.words()), Some(found));
            }
        }
    }
    // The firmware can name a port and the number 0 for it.
    let zero = abi::PowerOff { enable: 0, ..qemu };
    assert_eq!(PowerOff::from_boot(&zero).unwrap().words()[2], 0xb2);
}

/// "The lowest signal of this set that waits, or 0", and "the set of all others".
#[test]
fn next_signal_answers_with_the_lowest_and_all_others() {
    let request = next_signal(0x1_0002);
    for words in [
        // The signal that is returned is among the others.
        [2, 2, 0, 0],
        // A lower one of the set waits.
        [17, 2, 0, 0],
        // None is returned, but one of the set waits.
        [0, 2, 0, 0],
    ] {
        let decoded = Answer::decode(&request, &message(0, words));
        assert_eq!(decoded, Err(Failure::Malformed), "{words:?}");
    }
}

#[test]
fn nothing_reports_that_become_has_succeeded() {
    let request = become_it(33, START, 0, 0);
    let decode = |words| Answer::decode(&request, &message(0, words));
    assert_eq!(decode([0; 4]), Err(Failure::Malformed));
    assert_eq!(decode([33, 0, 0, 0]), Err(Failure::Malformed));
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
    let hows = [
        0,
        1,
        2,
        3,
        0x102,
        0xe02,
        0xff02,
        0x1_0002,
        0x103,
        0x903,
        0x1103,
        0x4003,
        0x4103,
        u64::MAX,
    ];
    let requests = requests();
    // These use the words 3 and 4 too. Their answers depend little on the request.
    let long = [
        SCREEN,
        NEXT_PROGRAM,
        NAME_OF,
        MEMORY,
        POWER_OFF,
        KERNEL_TEXT,
    ];
    let of_long = requests
        .iter()
        .filter(|(_, request)| long.contains(&request.label));
    for words in all_words() {
        for (typed, request) in of_long.clone() {
            check_answer(typed, request, words);
        }
        // Of the others, only `wait` does, and compares them with 0.
        if words[2] > 1 || words[3] > 1 {
            continue;
        }
        for (typed, request) in &requests {
            check_answer(typed, request, words);
            if request.label == WAIT || request.label == WAIT_NOW {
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
        label in prop_oneof![9 => 0x2_0000..0x2_0044_u64, 1 => any::<u64>()],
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
        check(SET_NAME, [first, second, third, fourth]);
        check(MAY_CONNECT, [first, second, third, fourth]);
        check(GIVE_MEMORY, [first, second, third, 0]);
        check(BECOME, [first, second, third, fourth]);
        check(SEND_SIGNAL, [first, second % 70, third % 4, 0]);
    }

    #[test]
    fn random_answers_are_checked_like_the_page(
        which in any::<proptest::sample::Index>(),
        first in prop_oneof![0..5_u64, any::<u64>()],
        second in prop_oneof![
            0..3_u64,
            (0..300_u64).prop_map(|fault| 2 + 256 * fault),
            (0..70_u64).prop_map(|signal| 3 + 256 * signal),
            any::<u64>(),
        ],
        third in prop_oneof![Just(0_u64), 0..100_u64, any::<u64>()],
        fourth in prop_oneof![Just(0_u64), 1..100_u64, any::<u64>()],
        label in prop_oneof![1..12_u64, any::<u64>()],
    ) {
        let (typed, request) = which.get(&requests()).to_owned();
        check_answer(&typed, &request, [first, second, third, fourth]);
        check_answer(&typed, &request, [first, 0, 0, 0]);
        check_answer(&typed, &request, [first, second, 0, 0]);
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
        (0..80_u64).prop_map(|pages| DEVICE_END + 0x4000 - pages * 4096),
        (0..8_u64, 0..80_u64).prop_map(|(access, pages)| (access << 32) + pages),
        (0..5_u64, 0..9_u64).prop_map(|(what, program)| (what << 48) + program),
        any::<[u8; 8]>()
            .prop_map(|bytes| { u64::from_le_bytes(bytes.map(|byte| b'!' + byte % 94)) }),
        any::<u64>(),
    ]
}
