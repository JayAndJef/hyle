//! `log`, with a log server on paper that follows `docs/spec/log-server.md`.
//!
//! The page of the tools does not say what the result is if lines are missing. So no test here
//! looks at it then.

use std::collections::VecDeque;

use protocol::log::{Answer, Request};
use protocol::memory::Pages;
use protocol::pipes::NO_READER;
use protocol::{Argument, Error};
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};

use crate::world::{Ran, World, ran};

/// What happens at the server right after it has answered a `read`.
#[derive(Clone, Default)]
struct Change {
    /// Lines that somebody writes.
    adds: String,
    /// The place of the first byte that is still kept. It is the start of a line.
    oldest: usize,
}

/// The log server.
struct LogOnPaper<C: RootCalls> {
    clients: Clients<(), 8, C>,
    /// All text since the start.
    text: String,
    oldest: usize,
    /// The most bytes in one answer. The real server may also send fewer than 4,096.
    most: usize,
    /// One for each `read`.
    changes: VecDeque<Change>,
    /// How many there have been.
    reads: usize,
    /// With which error it refuses the buffer.
    refusal: Option<Error>,
}

impl<C: RootCalls> Server for LogOnPaper<C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        Ok(Outcome::Answer(match request {
            Request::Buffer => {
                if let Some(error) = self.refusal {
                    return Err(error);
                }
                let pages = Pages::new(1).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::Read { place } => {
                self.reads += 1;
                assert!(self.reads < 100_000, "it reads for ever");
                let place = usize::try_from(place).unwrap();
                if place > self.text.len() {
                    return Err(Error::InvalidArgument(Argument::Word1));
                }
                let buffer = self.clients.buffer(client)?;
                let (start, end) = (place.max(self.oldest), self.text.len());
                let length = (end - start).min(self.most);
                let bytes = &self.text.as_bytes()[start..start + length];
                buffer.write(0, bytes).unwrap();
                if let Some(change) = self.changes.pop_front() {
                    self.text += &change.adds;
                    self.oldest = self.oldest.max(change.oldest);
                }
                Answer::Read {
                    start: start as u64,
                    length: length as u64,
                    end: end as u64,
                }
            }
            request => panic!("no tool needs {request:?}"),
        }))
    }

    fn signal(&mut self, _: u64, _: &mut Context<'_, Request>) {
        self.clients.forget_ended(|_, ()| {});
    }
}

type Log = &'static StandIn<LogOnPaper<Client<'static, RootStandIn>>>;

/// A computer whose log server has this text.
fn world_with(text: &str) -> (World, Log) {
    let world = World::new();
    let root = Root::with_calls(world.root.client(6));
    let server = LogOnPaper {
        clients: Clients::new(root, world.root.notification()).unwrap(),
        text: text.to_owned(),
        oldest: 0,
        most: 4_096,
        changes: VecDeque::new(),
        reads: 0,
        refusal: None,
    };
    let server: Log = Box::leak(Box::new(StandIn::new(server)));
    world.add_server(6, "log", server);
    (world, server)
}

/// Runs `log` while these changes happen.
fn run_with(text: &str, most: usize, changes: &[Change], line: &str) -> Ran {
    let (world, log) = world_with(text);
    let mut server = log.server();
    server.most = most;
    server.changes = changes.iter().cloned().collect();
    drop(server);
    world.run(line)
}

/// Returns lines with these numbers. Each one has another length.
fn lines(numbers: std::ops::Range<usize>) -> String {
    numbers
        .map(|number| format!("[7] {number} {}\n", "x".repeat(number * 7 % 60)))
        .collect()
}

const MISSING: &str = "log: some lines are missing\n";

#[test]
fn it_prints_all_old_lines_from_the_oldest_on() {
    let example = "[8] hello\n[7] one, two\n[8] bye\n";
    let (world, _) = world_with(example);
    assert_eq!(world.run("log"), ran(0, example, ""));
    // A second one finds the same.
    assert_eq!(world.run("log"), ran(0, example, ""));

    let (world, _) = world_with("");
    assert_eq!(world.run("log"), ran(0, "", ""));

    // Many parts, which begin and end within a line.
    let text = lines(0..1_600);
    assert!(text.len() > 50_000);
    for most in [4_096, 4_095, 1_000, 77] {
        assert_eq!(run_with(&text, most, &[], "log"), ran(0, &text, ""));
    }
    let short = lines(0..5);
    assert_eq!(run_with(&short, 1, &[], "log"), ran(0, &short, ""));
}

/// It must not look for ever at a log to which others write all the time.
#[test]
fn it_ends_where_the_text_ended_at_first() {
    let text = lines(0..200);
    let new = Change {
        adds: lines(500..530),
        oldest: 0,
    };
    for most in [4_096, 500, 33] {
        // More lines come than it can read.
        let changes = vec![new.clone(); 2_000];
        for (line, expected) in [("log", text.as_str()), ("log -n 3", &lines(197..200))] {
            let ran = run_with(&text, most, &changes, line);
            assert_eq!(ran, self::ran(0, expected, ""), "{line} {most}");
        }
    }
}

/// Also if nothing was there at first.
#[test]
fn an_empty_log_that_grows_stays_empty() {
    let new = Change {
        adds: lines(0..3),
        oldest: 0,
    };
    let ran = run_with("", 4_096, &vec![new; 100], "log");
    assert_eq!(ran, self::ran(0, "", ""));
}

#[test]
fn it_says_that_lines_are_missing_and_goes_on() {
    let text = lines(0..100);
    let start_of = |number: usize| lines(0..number).len();
    // Where the first part ends: within a line, and at the end of one.
    let within = start_of(5) + 3;
    for (most, before) in [
        (within, format!("{}\n", &text[..within])),
        (start_of(6), lines(0..6)),
        (start_of(6) - 1, lines(0..6)),
    ] {
        // Everything up to line 40 is dropped, right after the first answer.
        let drops = Change {
            adds: lines(300..340),
            oldest: start_of(40),
        };
        let ran = run_with(&text, most, &[drops], "log");
        assert_eq!(ran.out, before + &lines(40..100), "{most}");
        assert_eq!(ran.errors, MISSING);
    }
}

/// Nothing is missing if only lines are dropped that it has printed already.
#[test]
fn what_it_has_printed_can_be_dropped() {
    let text = lines(0..100);
    let start_of = |number: usize| lines(0..number).len();
    for most in [start_of(10), start_of(10) + 2] {
        let drops = Change {
            adds: String::new(),
            oldest: start_of(10),
        };
        let ran = run_with(&text, most, &[drops], "log");
        assert_eq!(ran, self::ran(0, &text, ""), "{most}");
    }
}

/// If lines are dropped twice, the page does not say how often it says so.
#[test]
fn lines_can_be_missing_twice() {
    let text = lines(0..100);
    let start_of = |number: usize| lines(0..number).len();
    let drop_to = |number| Change {
        adds: String::new(),
        oldest: start_of(number),
    };
    let most = 100;
    let ran = run_with(&text, most, &[drop_to(30), drop_to(60)], "log");
    let second = start_of(30);
    let parts = [&text[..most], &text[second..second + most]];
    let end = |part: &str| if part.ends_with('\n') { "" } else { "\n" };
    let [first, second] = parts.map(|part| part.to_owned() + end(part));
    assert_eq!(ran.out, first + &second + &lines(60..100));
    assert!([MISSING.to_owned(), MISSING.repeat(2)].contains(&ran.errors));
}

/// All that is left is newer than what it wants to print.
#[test]
fn all_other_lines_can_be_dropped() {
    let text = lines(0..100);
    let start_of = |number: usize| lines(0..number).len();
    for new in [0, 1, 20] {
        let changes = [Change {
            adds: lines(100..150),
            oldest: start_of(100 + new),
        }];
        let ran = run_with(&text, start_of(3) + 2, &changes, "log");
        let begun = &text[..start_of(3) + 2];
        assert_eq!(ran.out, format!("{begun}\n"), "{new}");
        assert_eq!(ran.errors, MISSING, "{new}");
    }
}

/// Whether it says something about lines that were gone before is open. It prints the others.
#[test]
fn lines_that_were_dropped_before_are_no_problem() {
    let text = lines(0..100);
    let oldest = lines(0..20).len();
    for (line, expected) in [
        ("log", lines(20..100)),
        ("log -n 80", lines(20..100)),
        ("log -n 3", lines(97..100)),
    ] {
        let (world, log) = world_with(&text);
        log.server().oldest = oldest;
        assert_eq!(world.run(line).out, expected, "{line}");
    }
}

#[test]
fn n_prints_only_the_last_lines() {
    let text = lines(0..300);
    for most in [4_096, 1_000, 10] {
        for count in [0, 1, 2, 5, 150, 299, 300, 301, 5_000] {
            let expected = lines(300_usize.saturating_sub(count)..300);
            for line in [format!("log -n {count}"), format!("log -n{count}")] {
                let ran = run_with(&text, most, &[], &line);
                assert_eq!(ran, self::ran(0, &expected, ""), "{line}");
            }
        }
    }
    // Far too many for any computer.
    let line = "log -n 99999999999999999999999999";
    assert_eq!(run_with(&text, 4_096, &[], line), ran(0, &text, ""));
    // An empty line counts too.
    let text = "[7] a\n[7] \n[7] \n";
    let ran = run_with(text, 4_096, &[], "log -n 2");
    assert_eq!(ran, self::ran(0, "[7] \n[7] \n", ""));
}

/// The number is like that of `tail`, with the same messages.
#[test]
fn a_wrong_number_is_refused_as_by_tail() {
    for number in ["-1", "+3", "1K", "x", "''", "1.5", "0x10"] {
        let (world, log) = world_with(&lines(0..20));
        let expected = world.run(&format!("tail -n {number}"));
        assert!(expected.errors.starts_with("tail: "), "{number}");
        let ran = world.run(&format!("log -n {number}"));
        let errors = expected.errors.replacen("tail", "log", 1);
        assert_eq!(ran, self::ran(expected.result, "", &errors), "{number}");
        assert_eq!(log.server().reads, 0, "it has done nothing");
    }
    let (world, _) = world_with(&lines(0..20));
    world.fails("log -n", "log: -n: a value is missing");
}

#[test]
fn it_has_no_other_options_and_no_arguments() {
    let (world, log) = world_with(&lines(0..20));
    world.fails("log -f", "log: -f: there is no such option");
    world.fails("log --follow", "log: --follow: there is no such option");
    for line in ["log x", "log 5", "log -n 5 x", "log -- -n"] {
        let ran = world.run(line);
        assert_eq!((ran.result, ran.out.as_str()), (1, ""), "{line}");
        assert!(ran.errors.starts_with("log: "), "{line}");
    }
    assert_eq!(log.server().reads, 0, "it has done nothing");
}

#[test]
fn without_the_log_server_it_says_so() {
    // There is none in this world.
    let ran = World::new().run("log");
    assert_eq!((ran.result, ran.out.as_str()), (1, ""));
    assert!(ran.errors.starts_with("log: "), "{ran:?}");

    // Eight others have a buffer.
    let (world, log) = world_with(&lines(0..20));
    log.server().refusal = Some(Error::LimitReached);
    let ran = world.run("log");
    assert_eq!((ran.result, ran.out.as_str()), (1, ""));
    assert!(ran.errors.starts_with("log: "), "{ran:?}");
}

/// The same as for all other tools that print.
#[test]
fn a_pipe_without_a_reader_ends_it() {
    let text = lines(0..1_500);
    for line in ["log", "log -n 5"] {
        let (world, _) = world_with(&text);
        world.refuse_output(NO_READER);
        assert_eq!(world.run(line), ran(141, "", ""), "{line}");
    }
    // `log | head`: it does not read on.
    let (world, log) = world_with(&text);
    log.server().most = 100;
    world.refuse_output_after(100, NO_READER);
    let ran = world.run("log");
    assert_eq!((ran.result, ran.errors.as_str()), (141, ""));
    assert!(ran.out.len() < text.len());
}

#[test]
fn the_output_can_go_into_a_file() {
    let text = lines(0..1_000);
    let (world, _) = world_with(&text);
    world.quietly("log > saved");
    assert!(world.read("saved") == text.as_bytes());
}
