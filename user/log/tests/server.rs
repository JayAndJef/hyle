//! Tests of the log server on any system. The stand-ins take the place of the kernel, of the
//! root program and of the serial port, which shows each byte.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use log::{LogServer, Port, TRIES};
use proptest::prelude::*;
use protocol::log::{Answer, MAX_LINE, MAX_UNFINISHED, Request, Text, VERSION};
use protocol::{Argument, Error, Failure, Message, ProgramNumber};
use runtime::log::{Log, Printer};
use runtime::root::{Root, RootCalls};
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

/// The number of the server as a program.
const SERVER: u64 = 2;

/// A serial port on paper.
#[derive(Default)]
struct Wire {
    /// Every byte that has been sent.
    sent: Vec<u8>,
    /// How many bytes it still takes. `None` if there is no limit.
    room: Option<usize>,
    /// How often it says that it is not ready before each byte.
    delay: u32,
    /// How often it has said so since the last byte.
    refused: u32,
    /// How often it has been asked.
    asked: u64,
    /// Whether it has said that it can take a byte, and none has come since.
    is_ready: bool,
}

/// The test looks at the same port that the server uses.
#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Wire>>);

impl Port for Shared {
    fn can_take(&mut self) -> bool {
        let mut wire = self.0.borrow_mut();
        wire.asked += 1;
        if wire.room == Some(0) {
            return false;
        }
        if wire.refused < wire.delay {
            wire.refused += 1;
            return false;
        }
        wire.is_ready = true;
        true
    }

    fn send(&mut self, byte: u8) {
        let mut wire = self.0.borrow_mut();
        assert!(wire.is_ready, "nobody has asked whether the port is ready");
        wire.is_ready = false;
        wire.refused = 0;
        wire.room = wire.room.map(|room| room - 1);
        wire.sent.push(byte);
    }
}

impl Shared {
    /// Returns what has been sent since the last time.
    fn take(&self) -> String {
        String::from_utf8(std::mem::take(&mut self.0.borrow_mut().sent)).unwrap()
    }

    /// Changes how many bytes it still takes.
    fn set_room(&self, room: Option<usize>) {
        self.0.borrow_mut().room = room;
    }
}

/// Starts the server as a client of the root program, with a port that is ready.
fn start<'a>(
    root: &'a StandIn<RootStandIn>,
    wire: &Shared,
) -> StandIn<LogServer<Shared, impl RootCalls + 'a>> {
    let server = start_with(root, wire);
    // An earlier server may have ended within a line.
    assert_eq!(wire.take(), "\n");
    server
}

/// Does the same with a port in any state.
fn start_with<'a>(
    root: &'a StandIn<RootStandIn>,
    wire: &Shared,
) -> StandIn<LogServer<Shared, impl RootCalls + 'a>> {
    let calls = Root::with_calls(root.client(SERVER));
    let server = LogServer::new(calls, root.notification(), wire.clone());
    StandIn::new(server.unwrap())
}

/// Writes text that fits into one request.
fn write<C: RootCalls>(
    server: &StandIn<LogServer<Shared, C>>,
    client: u64,
    text: &str,
) -> Result<Answer, Failure> {
    let text = Text::new(text).unwrap();
    server.client(client).ask(Request::Write { text })
}

/// Writes text of any length, as programs do.
fn print<C: RootCalls>(server: &StandIn<LogServer<Shared, C>>, client: u64, text: &str) {
    let log = Log::with_calls(server.client(client));
    assert_eq!(log.print(text), Ok(()));
}

/// Returns the programs that the server watches.
fn watched(root: &StandIn<RootStandIn>) -> Vec<u64> {
    let server = ProgramNumber::new(SERVER).unwrap();
    let watched = root.server().watched(server);
    let mut watched: Vec<_> = watched.into_iter().map(ProgramNumber::get).collect();
    watched.sort_unstable();
    watched
}

/// The example on the page.
#[test]
fn lines_never_mix() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    assert_eq!(write(&server, 7, "one, "), Ok(Answer::Write));
    assert_eq!(wire.take(), "");
    assert_eq!(write(&server, 8, "hello\n"), Ok(Answer::Write));
    assert_eq!(wire.take(), "[8] hello\n");
    assert_eq!(write(&server, 7, "two\n"), Ok(Answer::Write));
    assert_eq!(wire.take(), "[7] one, two\n");
    assert_eq!(write(&server, 8, "bye"), Ok(Answer::Write));
    assert_eq!(wire.take(), "");
    root.end(8);
    server.signal(1);
    assert_eq!(wire.take(), "[8] bye\n");
    assert_eq!(watched(&root), []);
}

#[test]
fn it_says_which_version_it_speaks_and_has_no_buffer() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let version = VERSION;
    let answer = server.client(7).ask(Request::Describe);
    assert_eq!(answer, Ok(Answer::Describe { version }));
    let buffer = Message {
        label: 0x4_0001,
        words: [0; 4],
        capability: None,
    };
    let unknown = Error::UnknownOperation.encode();
    assert_eq!(server.message(7, buffer), Some(unknown));
}

#[test]
fn an_empty_line_has_a_number_too() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    write(&server, 7, "\n").unwrap();
    assert_eq!(wire.take(), "[7] \n");
    let last = ProgramNumber::MAX;
    write(&server, last, "x\n").unwrap();
    assert_eq!(wire.take(), "[281474976710655] x\n");
}

#[test]
fn wrong_text_changes_nothing() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    write(&server, 7, "a").unwrap();
    let wrong = Error::InvalidArgument(Argument::Word1).encode();
    // Nothing, a tab, the end of a line in the middle, and a character after a zero.
    for words in [[0; 4], [9, 0, 0, 0], [0x610a, 0, 0, 0], [0x61, 0x61, 0, 0]] {
        let message = Message {
            label: 0x4_0010,
            words,
            capability: None,
        };
        assert_eq!(server.message(7, message), Some(wrong), "{words:x?}");
        assert_eq!(server.message(8, message), Some(wrong), "{words:x?}");
    }
    assert_eq!(watched(&root), [7]);
    write(&server, 7, "b\n").unwrap();
    assert_eq!(wire.take(), "[7] ab\n");
}

#[test]
fn a_line_has_at_most_120_characters() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let full = "x".repeat(MAX_LINE);
    // Exactly 120, and then its end: one line, and no empty one.
    print(&server, 7, &full);
    assert_eq!(wire.take(), "");
    write(&server, 7, "\n").unwrap();
    assert_eq!(wire.take(), format!("[7] {full}\n"));
    assert_eq!(watched(&root), []);

    // The next character ends it, and is the first one of a new line.
    print(&server, 7, &full);
    write(&server, 7, "y").unwrap();
    assert_eq!(wire.take(), format!("[7] {full}\n"));
    assert_eq!(watched(&root), [7]);
    write(&server, 7, "z\n").unwrap();
    assert_eq!(wire.take(), "[7] yz\n");
    assert_eq!(watched(&root), []);

    // Two lines from one request.
    print(&server, 7, &full[1..]);
    write(&server, 7, "abc\n").unwrap();
    assert_eq!(wire.take(), format!("[7] {}a\n[7] bc\n", &full[1..]));
    assert_eq!(watched(&root), []);
}

#[test]
fn it_watches_only_programs_with_an_unfinished_line() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let before = root.server().requests().len();
    for _ in 0..200 {
        write(&server, 7, "line\n").unwrap();
    }
    // A whole line in one request asks the root program for nothing.
    assert_eq!(root.server().requests().len(), before);
    write(&server, 7, "a").unwrap();
    write(&server, 8, "b").unwrap();
    write(&server, 7, "c").unwrap();
    assert_eq!(watched(&root), [7, 8]);
    // It asks once for each line, and not for each part of it.
    assert_eq!(root.server().requests().len(), before + 2);
    write(&server, 7, "\n").unwrap();
    assert_eq!(watched(&root), [8]);
    // Nobody tells the server that 7 has ended, and it does not matter.
    root.end(7);
    server.signal(1);
    assert_eq!(wire.take(), "[7] line\n".repeat(200) + "[7] ac\n");
}

#[test]
fn a_program_that_has_ended_leaves_no_line() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    write(&server, 7, "last words").unwrap();
    root.end(7);
    server.signal(1);
    assert_eq!(wire.take(), "[7] last words\n");
    // A late message. Only a line that ends with it can be written.
    let gone = Err(Failure::Error(Error::Gone));
    assert_eq!(write(&server, 7, "late"), gone);
    assert_eq!(wire.take(), "");
    assert_eq!(write(&server, 7, "late\n"), Ok(Answer::Write));
    assert_eq!(wire.take(), "[7] late\n");
    assert_eq!(watched(&root), []);
}

#[test]
fn it_asks_to_be_signalled() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let notification = root.notification();
    let calls = Root::with_calls(root.client(SERVER));
    let server = LogServer::new(calls, notification, wire.clone()).unwrap();
    let server = StandIn::new(server);
    // The signal at the start. The server then looks, and finds nobody.
    assert_eq!(root.signals(notification), 1);
    server.signal(1);
    write(&server, 7, "a").unwrap();
    root.end(7);
    assert_eq!(root.signals(notification), 2);
}

#[test]
fn several_programs_can_end_at_once() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    for (client, text) in [(7, "seven"), (8, "eight"), (9, "nine")] {
        write(&server, client, text).unwrap();
    }
    root.end(9);
    root.end(7);
    // The signal at the start and one for each: the Notification joins them.
    server.signal(1);
    assert_eq!(wire.take(), "[9] nine\n[7] seven\n");
    server.signal(1);
    assert_eq!(wire.take(), "");
    write(&server, 8, "\n").unwrap();
    assert_eq!(wire.take(), "[8] eight\n");
}

#[test]
fn the_line_that_was_started_first_makes_room() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let first = 100;
    let last = first + MAX_UNFINISHED as u64;
    for client in first..last {
        write(&server, client, "a").unwrap();
    }
    // More text does not make a line younger, but a new line is.
    write(&server, first + 1, "b").unwrap();
    write(&server, first, "\n").unwrap();
    write(&server, first, "again").unwrap();
    assert_eq!(wire.take(), "[100] a\n");
    // A line that ends at once needs no place, and neither does a program that has ended.
    write(&server, last, "whole\n").unwrap();
    root.end(last + 1);
    let late = write(&server, last + 1, "late");
    assert_eq!(late, Err(Failure::Error(Error::Gone)));
    assert_eq!(wire.take(), format!("[{last}] whole\n"));

    write(&server, last, "x").unwrap();
    assert_eq!(wire.take(), "[101] ab\n");
    write(&server, last + 2, "x").unwrap();
    assert_eq!(wire.take(), "[102] a\n");
    let watched = watched(&root);
    assert_eq!(watched.len(), MAX_UNFINISHED);
    assert!(watched.contains(&first) && !watched.contains(&(first + 1)));
    // Whoever has lost its place starts a new line.
    write(&server, first + 1, "c\n").unwrap();
    assert_eq!(wire.take(), "[101] c\n");
}

/// If a line is full, the rest is a new line, which is younger than all others.
#[test]
fn the_rest_of_a_full_line_is_a_new_line() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    print(&server, 100, &"x".repeat(MAX_LINE));
    for client in 101..100 + MAX_UNFINISHED as u64 {
        write(&server, client, "a").unwrap();
    }
    write(&server, 100, "y").unwrap();
    wire.take();
    write(&server, 500, "b").unwrap();
    assert_eq!(wire.take(), "[101] a\n");
}

#[test]
fn a_slow_port_loses_nothing() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    // More than a real one needs: 87 millionths of a second for each byte.
    wire.0.borrow_mut().delay = 1000;
    let text = "x".repeat(MAX_LINE) + "\n";
    print(&server, 7, &text);
    assert_eq!(wire.take(), format!("[7] {text}"));
}

#[test]
fn a_port_that_is_stuck_does_not_stop_the_server() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    wire.set_room(Some(6));
    wire.0.borrow_mut().asked = 0;
    assert_eq!(write(&server, 7, "hello\n"), Ok(Answer::Write));
    let asked = wire.0.borrow().asked;
    assert_eq!(asked, u64::from(TRIES));
    assert_eq!(write(&server, 8, "lost\n"), Ok(Answer::Write));
    // As long as it is stuck, the server only looks once for each line.
    assert_eq!(wire.0.borrow().asked, asked + 1);
    assert_eq!(write(&server, 8, "lost too\n"), Ok(Answer::Write));
    assert_eq!(wire.0.borrow().asked, asked + 2);
    assert_eq!(wire.take(), "[7] he");

    wire.set_room(None);
    write(&server, 9, "works\n").unwrap();
    write(&server, 9, "again\n").unwrap();
    assert_eq!(wire.take(), "\n[9] works\n[9] again\n");
}

/// Also if only the end of the line is missing, or nothing of it was sent.
#[test]
fn every_cut_is_followed_by_the_end_of_a_line() {
    let whole = "[7] hello\n";
    for room in 0..whole.len() {
        let (root, wire) = (StandIn::root(), Shared::default());
        let server = start(&root, &wire);
        wire.set_room(Some(room));
        write(&server, 7, "hello\n").unwrap();
        wire.set_room(None);
        write(&server, 8, "next\n").unwrap();
        assert_eq!(wire.take(), format!("{}\n[8] next\n", &whole[..room]));
    }
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    wire.set_room(Some(whole.len()));
    write(&server, 7, "hello\n").unwrap();
    wire.set_room(None);
    write(&server, 8, "next\n").unwrap();
    assert_eq!(wire.take(), format!("{whole}[8] next\n"));
}

/// The next server knows nothing of the line in which the last one ended.
#[test]
fn a_new_server_ends_the_line_of_the_last_one() {
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    wire.set_room(Some(6));
    write(&server, 7, "hello\n").unwrap();
    drop(server);
    assert_eq!(wire.take(), "[7] he");
    wire.set_room(None);
    let server = start_with(&root, &wire);
    // At once, and not only when somebody prints.
    assert_eq!(wire.take(), "\n");
    write(&server, 9, "from nine\n").unwrap();
    assert_eq!(wire.take(), "[9] from nine\n");
}

/// That the port may be within a line does not mean that it is stuck.
#[test]
fn a_new_server_waits_for_a_slow_port() {
    let (root, wire) = (StandIn::root(), Shared::default());
    wire.0.borrow_mut().delay = 1000;
    let server = start(&root, &wire);
    write(&server, 7, "hello\n").unwrap();
    assert_eq!(wire.take(), "[7] hello\n");
}

#[test]
fn a_port_that_is_stuck_from_the_start_does_not_stop_the_server() {
    let (root, wire) = (StandIn::root(), Shared::default());
    wire.set_room(Some(0));
    let server = start_with(&root, &wire);
    assert_eq!(wire.0.borrow().asked, u64::from(TRIES));
    write(&server, 7, "lost\n").unwrap();
    assert_eq!(wire.0.borrow().asked, u64::from(TRIES) + 1);
    assert_eq!(wire.take(), "");
    wire.set_room(None);
    write(&server, 8, "works\n").unwrap();
    write(&server, 8, "again\n").unwrap();
    assert_eq!(wire.take(), "\n[8] works\n[8] again\n");
}

#[test]
fn a_printer_of_the_runtime_makes_whole_lines() {
    use std::fmt::Write;
    let (root, wire) = (StandIn::root(), Shared::default());
    let server = start(&root, &wire);
    let mut printer = Printer::new(Log::with_calls(server.client(7)));
    let digits = "0123456789".repeat(5);
    write!(printer, "{digits} and {}", 42).unwrap();
    writeln!(printer, "\nnext").unwrap();
    assert_eq!(wire.take(), format!("[7] {digits} and 42\n[7] next\n"));
}

/// What a program does in the random test.
#[derive(Clone, Debug)]
enum Step {
    Write(u64, String),
    End(u64),
}

fn step() -> impl Strategy<Value = Step> {
    // More programs than there are places for lines, and few lines that end by themselves.
    let client = 100_u64..180;
    let text = ("[ -~]{1,31}", prop::bool::weighted(0.1));
    let text = text.prop_map(|(text, ends)| if ends { text + "\n" } else { text });
    prop_oneof![
        30 => (client.clone(), text).prop_map(|(client, text)| Step::Write(client, text)),
        1 => client.prop_map(Step::End),
    ]
}

proptest! {
    /// Compares the server with a model that keeps a list of lines in the order in which
    /// they were started.
    #[test]
    fn it_behaves_like_a_list_of_lines(steps in prop::collection::vec(step(), 0..600)) {
        let (root, wire) = (StandIn::root(), Shared::default());
        let server = start(&root, &wire);
        let mut lines: Vec<(u64, String)> = Vec::new();
        let mut ended = BTreeSet::new();
        for step in steps {
            let mut expected = String::new();
            match step {
                Step::End(client) => {
                    root.end(client);
                    server.signal(1);
                    ended.insert(client);
                    if let Some(index) = lines.iter().position(|(owner, _)| *owner == client) {
                        expected = format!("[{client}] {}\n", lines.remove(index).1);
                    }
                }
                Step::Write(client, text) => {
                    let result = write(&server, client, &text);
                    if ended.contains(&client) && !text.ends_with('\n') {
                        prop_assert_eq!(result, Err(Failure::Error(Error::Gone)));
                    } else {
                        prop_assert_eq!(result, Ok(Answer::Write));
                        for character in text.chars() {
                            let index = lines.iter().position(|(owner, _)| *owner == client);
                            let is_full = index.is_some_and(|index| lines[index].1.len() == 120);
                            if character == '\n' || is_full {
                                let text = index.map_or(String::new(), |index| lines.remove(index).1);
                                expected += &format!("[{client}] {text}\n");
                            }
                            if character == '\n' {
                                break;
                            }
                            match lines.iter_mut().find(|(owner, _)| *owner == client) {
                                Some((_, line)) => line.push(character),
                                None => lines.push((client, character.into())),
                            }
                        }
                        // Only a line that is left over needs a place.
                        if lines.len() > MAX_UNFINISHED {
                            let (client, text) = lines.remove(0);
                            expected += &format!("[{client}] {text}\n");
                        }
                    }
                }
            }
            prop_assert_eq!(wire.take(), expected);
            let mut owners: Vec<_> = lines.iter().map(|(owner, _)| *owner).collect();
            owners.sort_unstable();
            prop_assert_eq!(watched(&root), owners);
        }
    }
}
