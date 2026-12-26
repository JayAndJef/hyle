//! Tests of the buffer and of `read` in the log server, against `docs/spec/log-server.md`.
//!
//! [`check_answer`] knows all text since the server has started. It accepts what the page
//! allows, and that is more than one answer in two cases:
//!
//! - The page does not say that a part is as long as possible. So a shorter one is right, too.
//! - It does not say what comes for a place in the rest of a line whose start is dropped: this
//!   rest, or the next whole line.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::rc::Rc;

use log::{LogServer, Port};
use proptest::prelude::*;
use protocol::log::{Answer, NUMBER, Request, Text};
use protocol::programs::LAST_SLOT;
use protocol::{Argument, Error, Failure, Message, ProgramNumber, memory};
use runtime::client::Connection;
use runtime::either::Either;
use runtime::log::Log;
use runtime::root::{Mapping, Root, RootCalls};
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

/// The number of the server as a program.
const SERVER: u64 = 2;

/// How much old text there is, as the page says.
const KEPT: usize = 65_536;

/// How many bytes the buffer has.
const PART: usize = 4_096;

/// A serial port on paper.
#[derive(Default)]
struct Wire {
    /// Every byte that has been sent.
    sent: Vec<u8>,
    /// Whether it takes nothing.
    is_stuck: bool,
}

#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Wire>>);

impl Port for Shared {
    fn can_take(&mut self) -> bool {
        !self.0.borrow().is_stuck
    }

    fn send(&mut self, byte: u8) {
        self.0.borrow_mut().sent.push(byte);
    }
}

impl Shared {
    fn stick(&self, is_stuck: bool) {
        self.0.borrow_mut().is_stuck = is_stuck;
    }

    /// Returns what has been sent since the last time.
    fn take(&self) -> String {
        String::from_utf8(std::mem::take(&mut self.0.borrow_mut().sent)).unwrap()
    }
}

type Server<C> = StandIn<LogServer<Shared, C>>;

fn start<'a>(root: &'a StandIn<RootStandIn>, wire: &Shared) -> Server<impl RootCalls + 'a> {
    let calls = Root::with_calls(root.client(SERVER));
    let server = LogServer::new(calls, root.notification(), wire.clone());
    StandIn::new(server.unwrap())
}

/// Writes text of any length, as programs do.
#[track_caller]
fn print<C: RootCalls>(server: &Server<C>, program: u64, text: &str) {
    assert_eq!(Log::with_calls(server.client(program)).print(text), Ok(()));
}

/// Gets the buffer, and maps it.
fn open<C: RootCalls>(
    root: &StandIn<RootStandIn>,
    server: &Server<C>,
    program: u64,
) -> Result<Mapping, Failure> {
    let connection = Connection::with_calls(server.client(program), LAST_SLOT, None);
    connection.open_buffer(&Root::with_calls(root.client(program)), NUMBER)
}

fn end<C: RootCalls>(root: &StandIn<RootStandIn>, server: &Server<C>, program: u64) {
    root.end(program);
    server.signal(1);
}

/// What an answer to `read` says, with the bytes from the buffer.
#[derive(Debug, PartialEq, Eq)]
struct Part {
    start: usize,
    bytes: Vec<u8>,
    end: usize,
}

fn read<C: RootCalls>(
    server: &Server<C>,
    program: u64,
    buffer: &Mapping,
    place: usize,
) -> Result<Part, Failure> {
    let place = place.try_into().unwrap();
    match server.client(program).ask(Request::Read { place })? {
        Answer::Read { start, length, end } => {
            let mut bytes = vec![0; length.try_into().unwrap()];
            buffer.read(0, &mut bytes).unwrap();
            Ok(Part {
                start: start.try_into().unwrap(),
                bytes,
                end: end.try_into().unwrap(),
            })
        }
        other => panic!("{other:?}"),
    }
}

/// Returns where the first whole line begins that is still there.
fn first_line(all: &[u8]) -> usize {
    let oldest = all.len().saturating_sub(KEPT);
    let is_start = |place: &usize| *place == 0 || all[place - 1] == b'\n';
    (oldest..=all.len()).find(is_start).unwrap()
}

/// Checks an answer against all text since the start.
#[track_caller]
fn check_answer(all: &[u8], place: usize, part: &Part) {
    let Part { start, bytes, end } = part;
    assert_eq!(*end, all.len(), "the end of the text, from {place}");
    let first = first_line(all);
    if place >= first {
        assert_eq!(*start, place, "this place is still there");
    } else if place < all.len().saturating_sub(KEPT) {
        assert_eq!(*start, first, "the first whole line, from {place}");
    } else {
        assert!([place, first].contains(start), "{start} from {place}");
    }
    assert!(bytes.len() <= PART, "more than the buffer has");
    assert_eq!(bytes.is_empty(), *start == *end, "{place}: a part is empty");
    let expected = &all[*start..start + bytes.len()];
    assert!(expected == bytes, "other bytes from {place}, at {start}");
}

/// Reads from a place to the end, and checks each part. Returns the start and the text.
#[track_caller]
fn read_all<C: RootCalls>(
    server: &Server<C>,
    program: u64,
    buffer: &Mapping,
    all: &[u8],
    place: usize,
) -> (usize, String) {
    let part = read(server, program, buffer, place).unwrap();
    check_answer(all, place, &part);
    let (first, mut text) = (part.start, part.bytes);
    while first + text.len() < all.len() {
        let next = first + text.len();
        let part = read(server, program, buffer, next).unwrap();
        check_answer(all, next, &part);
        assert_eq!(part.start, next, "a gap while nobody writes");
        text.extend(part.bytes);
    }
    (first, String::from_utf8(text).unwrap())
}

/// Returns a line of program 7 with so many bytes in all.
fn line_of(length: usize) -> String {
    format!("[7] {}\n", "x".repeat(length - "[7] \n".len()))
}

/// Lets program 7 write lines with so many bytes in all, and adds them to `all`.
fn fill<C: RootCalls>(server: &Server<C>, all: &mut String, mut bytes: usize) {
    const LONGEST: usize = "[7] \n".len() + 120;
    while bytes > 0 {
        // What is left must be enough for a line, or nothing.
        let length = match bytes {
            0..=LONGEST => bytes,
            _ => LONGEST.min(bytes - 5),
        };
        let line = line_of(length);
        print(server, 7, line.strip_prefix("[7] ").unwrap());
        *all += &line;
        bytes -= length;
    }
}

#[test]
fn the_example_of_the_page() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    print(&server, 7, "one, ");
    print(&server, 8, "hello\n");
    print(&server, 7, "two\n");
    print(&server, 8, "bye");
    end(&root, &server, 8);
    let buffer = open(&root, &server, 9).unwrap();
    wire.take();
    let part = read(&server, 9, &buffer, 0).unwrap();
    let text = "[8] hello\n[7] one, two\n[8] bye\n";
    assert_eq!(text.len(), 31);
    let expected = Part {
        start: 0,
        bytes: text.into(),
        end: 31,
    };
    assert_eq!(part, expected);
    assert_eq!(wire.take(), "", "reading writes nothing");
}

#[test]
fn the_buffer_has_one_page_and_stays_the_same() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let ask = || match server.client(9).ask(Request::Buffer) {
        Ok(Answer::Buffer(buffer)) => (buffer.number, buffer.pages),
        other => panic!("{other:?}"),
    };
    let first = ask();
    assert_eq!(first.1, 1);
    print(&server, 9, "text\n");
    assert_eq!(ask(), first);
    let mapping = open(&root, &server, 9).unwrap();
    assert_eq!(mapping.pages(), 1);
}

#[test]
fn a_text_without_lines_is_empty() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let buffer = open(&root, &server, 9).unwrap();
    let empty = |end| Part {
        start: end,
        bytes: Vec::new(),
        end,
    };
    // The character 10 at the start of the server does not count, and neither does a line that
    // has not ended.
    assert_eq!(wire.take(), "\n");
    assert_eq!(read(&server, 9, &buffer, 0), Ok(empty(0)));
    print(&server, 7, "not yet");
    assert_eq!(read(&server, 9, &buffer, 0), Ok(empty(0)));
    print(&server, 7, "\n");
    let part = read(&server, 9, &buffer, 0).unwrap();
    check_answer(b"[7] not yet\n", 0, &part);
    assert_eq!(read(&server, 9, &buffer, 12), Ok(empty(12)));
}

#[test]
fn read_has_its_errors_in_order() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    print(&server, 7, "hello\n");
    let end = "[7] hello\n".len().try_into().unwrap();
    let too_far = Failure::Error(Error::InvalidArgument(Argument::Word1));
    let ask = |place| server.client(9).ask(Request::Read { place });
    // The place counts before the buffer.
    for place in [end + 1, 1 << 32, u64::MAX] {
        assert_eq!(ask(place), Err(too_far), "{place}");
    }
    for place in [0, 1, end] {
        assert_eq!(ask(place), Err(Failure::Error(Error::NotAllowed)));
    }
    // A word that is not used counts before both.
    let message = Message {
        label: 0x4_0011,
        words: [end + 1, 0, 1, 0],
        capability: None,
    };
    let unused = Error::InvalidArgument(Argument::Unused);
    assert_eq!(server.message(9, message), Some(unused.encode()));

    let _buffer = open(&root, &server, 9).unwrap();
    assert!(matches!(ask(end), Ok(Answer::Read { length: 0, .. })));
    for place in [end + 1, u64::MAX] {
        assert_eq!(ask(place), Err(too_far), "{place}");
    }
    // Each program needs a buffer of its own.
    let other = server.client(10).ask(Request::Read { place: 0 });
    assert_eq!(other, Err(Failure::Error(Error::NotAllowed)));
}

#[test]
fn every_place_can_be_read() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let buffer = open(&root, &server, 9).unwrap();
    let mut all = String::new();
    // A part ends before, at and after the end of the buffer.
    fill(&server, &mut all, 3 * PART + 1);
    for place in 0..=all.len() {
        let part = read(&server, 9, &buffer, place).unwrap();
        check_answer(all.as_bytes(), place, &part);
    }
    let (first, text) = read_all(&server, 9, &buffer, all.as_bytes(), 0);
    assert!(first == 0 && text == all);
}

#[test]
fn a_client_that_changes_its_buffer_harms_only_itself() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let (first, second) = (
        open(&root, &server, 9).unwrap(),
        open(&root, &server, 10).unwrap(),
    );
    print(&server, 7, "hello\n");
    let expected = read(&server, 9, &first, 0).unwrap();
    first.write(0, &[b'!'; PART]).unwrap();
    assert_eq!(read(&server, 10, &second, 0).as_ref(), Ok(&expected));
    assert_eq!(read(&server, 9, &first, 0).as_ref(), Ok(&expected));
}

/// The first line has 9 bytes. It stays as long as there are at most 65,536 bytes.
#[test]
fn the_last_65536_bytes_are_kept() {
    for length in [
        KEPT - 1,
        KEPT,
        KEPT + 1,
        KEPT + 8,
        KEPT + 9,
        KEPT + 10,
        2 * KEPT,
        3 * KEPT + 77,
    ] {
        let (root, wire) = (StandIn::root(), Shared::default());
        let server = start(&root, &wire);
        let buffer = open(&root, &server, 9).unwrap();
        let mut all = String::new();
        fill(&server, &mut all, 9);
        fill(&server, &mut all, length - 9);
        assert_eq!(all.len(), length);
        let (first, text) = read_all(&server, 9, &buffer, all.as_bytes(), 0);
        match length {
            ..=KEPT => assert_eq!(first, 0),
            65_537..=65_545 => assert_eq!(first, 9),
            _ => assert!(first > 9),
        }
        // Only whole lines.
        assert!(text.starts_with("[7] ") && all.ends_with(&text));
        assert!(text.len() <= KEPT && text.len() > KEPT - 125 - 1);
        // All places around both ends of what is kept.
        let oldest = length.saturating_sub(KEPT);
        for place in oldest.saturating_sub(200)..=oldest + 200 {
            let part = read(&server, 9, &buffer, place).unwrap();
            check_answer(all.as_bytes(), place, &part);
        }
        for place in length - PART - 5..=length {
            let part = read(&server, 9, &buffer, place).unwrap();
            check_answer(all.as_bytes(), place, &part);
        }
        let too_far = Failure::Error(Error::InvalidArgument(Argument::Word1));
        assert_eq!(read(&server, 9, &buffer, length + 1), Err(too_far));
    }
}

/// A reader that is fast enough sees every line once, in the order of the serial port.
#[test]
fn a_reader_can_follow_the_text_while_others_write() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let buffer = open(&root, &server, 9).unwrap();
    assert_eq!(wire.take(), "\n");
    let (mut all, mut seen) = (String::new(), Vec::new());
    for round in 0..4_000 {
        let program = 10 + round % 7;
        // The lines begin and end in different rounds.
        print(&server, program, &format!("{round} and "));
        print(&server, 10 + round % 5, "the end\n");
        if round % 3 == 0 {
            print(&server, 9, "the reader writes too\n");
        }
        all += &wire.take();
        // One part each time, which is more than what is new.
        let part = read(&server, 9, &buffer, seen.len()).unwrap();
        check_answer(all.as_bytes(), seen.len(), &part);
        assert_eq!(part.start, seen.len(), "nothing was dropped");
        seen.extend(part.bytes);
    }
    assert!(all.len() > KEPT);
    while seen.len() < all.len() {
        let part = read(&server, 9, &buffer, seen.len()).unwrap();
        check_answer(all.as_bytes(), seen.len(), &part);
        seen.extend(part.bytes);
    }
    assert!(seen == all.as_bytes());
}

/// A reader that is too slow sees from word 1 that lines are missing, and goes on with a whole
/// one.
#[test]
fn a_slow_reader_misses_only_what_was_dropped() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let buffer = open(&root, &server, 9).unwrap();
    let mut all = String::new();
    fill(&server, &mut all, KEPT);
    let part = read(&server, 9, &buffer, 0).unwrap();
    check_answer(all.as_bytes(), 0, &part);
    let next = part.bytes.len();
    fill(&server, &mut all, 2 * PART);
    let part = read(&server, 9, &buffer, next).unwrap();
    check_answer(all.as_bytes(), next, &part);
    assert!(part.start >= 2 * PART, "these bytes are dropped");
    assert!(part.bytes.starts_with(b"[7] "));
    let (_, text) = read_all(&server, 9, &buffer, all.as_bytes(), part.start);
    assert!(all.ends_with(&text));
}

#[test]
fn eight_programs_can_have_a_buffer() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    print(&server, 7, "hello\n");
    let full = Failure::Error(Error::LimitReached);
    let mut buffers: Vec<_> = (10..18)
        .map(|program| (program, open(&root, &server, program).unwrap()))
        .collect();
    for program in [18, 19, 18] {
        let answer = server.client(program).ask(Request::Buffer);
        assert_eq!(answer, Err(full), "{program}");
    }
    // Those that have one can ask again. The others can still write.
    for program in 10..18 {
        let answer = server.client(program).ask(Request::Buffer);
        assert!(matches!(answer, Ok(Answer::Buffer(_))), "{program}");
    }
    print(&server, 18, "still\n");
    let all = b"[7] hello\n[18] still\n";
    for (program, buffer) in &buffers {
        let part = read(&server, *program, buffer, 0).unwrap();
        check_answer(all, 0, &part);
    }
    let read_without = server.client(18).ask(Request::Read { place: 0 });
    assert_eq!(read_without, Err(Failure::Error(Error::NotAllowed)));

    // Each end makes room for one other.
    for old in 10..18 {
        end(&root, &server, old);
        drop(buffers.remove(0));
        let new = old + 10;
        let buffer = open(&root, &server, new).unwrap();
        let part = read(&server, new, &buffer, 0).unwrap();
        check_answer(all, 0, &part);
        buffers.push((new, buffer));
        let answer = server.client(18).ask(Request::Buffer);
        assert_eq!(answer, Err(full), "{old}");
    }
}

/// The server hears of ends for two reasons: a buffer, and a line that has not ended. That one
/// of them is over must not hide the end from the other.
#[test]
fn a_program_with_a_buffer_and_a_line_ends() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let mut all = String::new();
    wire.take();
    // More rounds than places. So each buffer has to come back.
    for round in 0..40 {
        let program = 100 + round;
        let has_line_first = round % 2 == 0;
        if has_line_first {
            print(&server, program, "a");
        }
        let _buffer = open(&root, &server, program).unwrap();
        if !has_line_first {
            print(&server, program, "a");
        }
        match round % 6 {
            // The line ends before the program does.
            0 | 1 => print(&server, program, "b\n"),
            // Another line begins after it.
            2 | 3 => print(&server, program, "b\nc"),
            _ => {}
        }
        end(&root, &server, program);
        all += &match round % 6 {
            0 | 1 => format!("[{program}] ab\n"),
            2 | 3 => format!("[{program}] ab\n[{program}] c\n"),
            _ => format!("[{program}] a\n"),
        };
    }
    let buffer = open(&root, &server, 9).unwrap();
    let (first, text) = read_all(&server, 9, &buffer, all.as_bytes(), 0);
    assert_eq!((first, text.as_str()), (0, all.as_str()));
    assert_eq!(wire.take(), all);
}

#[test]
fn a_program_that_asks_twice_for_a_buffer_has_one() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    for program in 10..30 {
        for _ in 0..3 {
            let answer = server.client(program).ask(Request::Buffer);
            assert!(matches!(answer, Ok(Answer::Buffer(_))), "{program}");
        }
        end(&root, &server, program);
    }
    // Nothing of the memory of the server is left for them.
    let root = root.server();
    let count = |is_right: fn(&memory::Request) -> bool| {
        let requests = root.requests().iter();
        let own = requests.filter(|(program, _)| program.get() == SERVER);
        own.filter(|(_, request)| matches!(request, Either::First(own) if is_right(own)))
            .count()
    };
    let shares = count(|request| matches!(request, memory::Request::Share { .. }));
    let ends = count(|request| matches!(request, memory::Request::Unmap { .. }));
    assert_eq!((shares, ends), (20, 20));
}

/// Only the server knows whether the port has taken a line. Whoever reads the old lines sees
/// all of them.
#[test]
fn lines_are_kept_if_the_port_is_stuck() {
    let (root, wire) = (StandIn::root(), Shared::default());
    wire.stick(true);
    let server = start(&root, &wire);
    let buffer = open(&root, &server, 9).unwrap();
    print(&server, 7, "lost\n");
    print(&server, 8, "lost too\n");
    assert_eq!(wire.take(), "");
    wire.stick(false);
    print(&server, 7, "here\n");
    let sent = wire.take();
    assert!(sent.starts_with('\n') && sent.ends_with("[7] here\n"));
    wire.stick(true);
    print(&server, 7, "lost again\n");
    wire.stick(false);
    print(&server, 7, "the last\n");
    let all = "[7] lost\n[8] lost too\n[7] here\n[7] lost again\n[7] the last\n";
    let (first, text) = read_all(&server, 9, &buffer, all.as_bytes(), 0);
    assert_eq!((first, text.as_str()), (0, all));
}

/// The three cases in which the server ends a line by itself.
#[test]
fn lines_that_the_server_ends_are_kept_too() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let buffer = open(&root, &server, 9).unwrap();
    let full = "y".repeat(120);
    print(&server, 7, &format!("{full}z\n"));
    print(&server, 8, "end");
    end(&root, &server, 8);
    // 64 programs with an unfinished line, and one more.
    for program in 100..165 {
        print(&server, program, "u");
    }
    let all = format!("[7] {full}\n[7] z\n[8] end\n[100] u\n");
    let (first, text) = read_all(&server, 9, &buffer, all.as_bytes(), 0);
    assert_eq!((first, text), (0, all));
}

/// Keeps all text for ever.
#[derive(Default)]
struct Ever {
    all: String,
    /// The lines that have not ended, by program.
    lines: BTreeMap<u64, String>,
}

impl Ever {
    fn write(&mut self, program: u64, text: &str) {
        for character in text.chars() {
            let line = self.lines.entry(program).or_default();
            if character == '\n' {
                self.finish(program);
            } else if line.len() == 120 {
                self.finish(program);
                self.lines.insert(program, character.into());
            } else {
                line.push(character);
            }
        }
    }

    /// Ends the line of a program, if there is one.
    fn finish(&mut self, program: u64) {
        if let Some(line) = self.lines.remove(&program) {
            writeln!(self.all, "[{program}] {line}").unwrap();
        }
    }
}

/// Something that happens at the log server. The first number of each chooses a program.
#[derive(Clone, Debug)]
enum Step {
    /// Text without the end of a line, or with it.
    Write(u8, usize, bool),
    /// So many lines of this length.
    Lines(u8, usize, usize),
    /// Asks for a buffer.
    Open(u8),
    /// Goes on where the last answer has ended.
    Follow(u8),
    /// Reads from so many bytes before the end, or after it.
    ReadBefore(u8, usize),
    /// Reads near the oldest byte that is kept.
    ReadOldest(u8, usize),
    End(u8),
}

fn any_step() -> impl Strategy<Value = Step> {
    prop_oneof![
        6 => (any::<u8>(), 0_usize..150, any::<bool>()).prop_map(|(a, b, c)| Step::Write(a, b, c)),
        3 => (any::<u8>(), 1_usize..200, 0_usize..=130).prop_map(|(a, b, c)| Step::Lines(a, b, c)),
        4 => any::<u8>().prop_map(Step::Open),
        8 => any::<u8>().prop_map(Step::Follow),
        3 => (any::<u8>(), 0_usize..70_000).prop_map(|(a, b)| Step::ReadBefore(a, b)),
        3 => (any::<u8>(), 0_usize..300).prop_map(|(a, b)| Step::ReadOldest(a, b)),
        2 => any::<u8>().prop_map(Step::End),
    ]
}

/// A program on paper: its buffer, and the place from which it goes on.
struct Reader {
    buffer: Mapping,
    next: usize,
}

fn follow_the_model(steps: Vec<Step>) {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let mut ever = Ever::default();
    // Ten programs. Whoever ends makes room for one with a higher number.
    let mut programs: Vec<u64> = (5..15).collect();
    let mut readers: BTreeMap<u64, Reader> = BTreeMap::new();
    let too_far = Failure::Error(Error::InvalidArgument(Argument::Word1));
    for step in steps {
        let index = |who: u8| usize::from(who) % 10;
        let (program, place) = match step {
            Step::Write(who, length, ends) => {
                let ends = if ends { "\n" } else { "" };
                let text = "abcdefgh ".repeat(20)[..length].to_owned() + ends;
                print(&server, programs[index(who)], &text);
                ever.write(programs[index(who)], &text);
                continue;
            }
            Step::Lines(who, count, length) => {
                let text = "l".repeat(length) + "\n";
                for _ in 0..count {
                    print(&server, programs[index(who)], &text);
                    ever.write(programs[index(who)], &text);
                }
                continue;
            }
            Step::Open(who) => {
                let program = programs[index(who)];
                if readers.contains_key(&program) {
                    continue;
                }
                match open(&root, &server, program) {
                    Ok(buffer) => {
                        assert!(readers.len() < 8, "a ninth buffer");
                        readers.insert(program, Reader { buffer, next: 0 });
                    }
                    Err(failure) => {
                        assert_eq!(failure, Failure::Error(Error::LimitReached));
                        assert_eq!(readers.len(), 8, "there is room");
                    }
                }
                continue;
            }
            Step::End(who) => {
                let program = programs[index(who)];
                end(&root, &server, program);
                ever.finish(program);
                readers.remove(&program);
                programs[index(who)] = programs.iter().max().unwrap() + 1;
                continue;
            }
            Step::Follow(who) => {
                let program = programs[index(who)];
                (program, readers.get(&program).map_or(0, |own| own.next))
            }
            Step::ReadBefore(who, back) => {
                // Sometimes a little after the end.
                let place = (ever.all.len() + 100).saturating_sub(back);
                (programs[index(who)], place)
            }
            Step::ReadOldest(who, far) => {
                let place = (ever.all.len() + far).saturating_sub(KEPT + 150);
                (programs[index(who)], place)
            }
        };
        let all = ever.all.as_bytes();
        let Some(reader) = readers.get_mut(&program) else {
            let place = place.try_into().unwrap();
            let expected = if place > all.len() as u64 {
                too_far
            } else {
                Failure::Error(Error::NotAllowed)
            };
            let answer = server.client(program).ask(Request::Read { place });
            assert_eq!(answer, Err(expected));
            continue;
        };
        let answer = read(&server, program, &reader.buffer, place);
        if place > all.len() {
            assert_eq!(answer, Err(too_far));
            continue;
        }
        let part = answer.unwrap();
        check_answer(all, place, &part);
        reader.next = part.start + part.bytes.len();
    }
    assert_eq!(wire.take(), format!("\n{}", ever.all));
    // Nobody has lost anything that is still kept.
    for (program, reader) in &readers {
        read_all(&server, *program, &reader.buffer, ever.all.as_bytes(), 0);
    }
    let server_number = ProgramNumber::new(SERVER).unwrap();
    let watched = root.server().watched(server_number);
    let watched: Vec<u64> = watched.into_iter().map(ProgramNumber::get).collect();
    // Otherwise it would not hear of their ends.
    for program in readers.keys().chain(ever.lines.keys()) {
        assert!(watched.contains(program), "{program} is not watched");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    #[test]
    fn it_behaves_as_if_it_kept_all_text(
        steps in proptest::collection::vec(any_step(), 1..80),
    ) {
        follow_the_model(steps);
    }
}

/// A line that comes in as little text as possible: `Text` has 32 characters at most.
#[test]
fn a_line_from_many_requests_is_one_line() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let buffer = open(&root, &server, 9).unwrap();
    for _ in 0..120 {
        let text = Text::new("q").unwrap();
        server.client(7).ask(Request::Write { text }).unwrap();
        assert_eq!(read(&server, 9, &buffer, 0).unwrap().end, 0);
    }
    let text = Text::new("\n").unwrap();
    server.client(7).ask(Request::Write { text }).unwrap();
    let all = format!("[7] {}\n", "q".repeat(120));
    let (_, text) = read_all(&server, 9, &buffer, all.as_bytes(), 0);
    assert_eq!(text, all);
}
