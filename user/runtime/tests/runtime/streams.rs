//! What a client does with streams, against a small server for them.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::fmt::Write as _;
use std::num::NonZeroU64;

use protocol::log;
use protocol::memory::Pages;
use protocol::pipes::NO_READER;
use protocol::start_page::{self, Nowhere, Streams};
use protocol::streams::{Answer, BUFFER_PAGES, Direction, Kind, Request, VERSION};
use protocol::{Error, Failure};
use runtime::clients::Clients;
use runtime::command::Command;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::{Network, StandIn};

use crate::common::{name, number};

/// A server with one stream, number 5, for reading and writing. It takes and returns at most
/// 1,000 bytes for each request.
struct OneStream<C: RootCalls> {
    clients: Clients<(), 4, C>,
    written: Vec<u8>,
    /// What is still to be read.
    unread: Vec<u8>,
    /// How many requests to write there were.
    writes: usize,
    /// How many bytes fit in all.
    room: usize,
    /// What is behind the stream.
    kind: Kind,
    /// The error if nothing fits.
    full: Error,
}

impl<C: RootCalls> Server for OneStream<C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        Ok(Outcome::Answer(match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Buffer => {
                let pages = Pages::new(BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::Read { stream: 5, most } => {
                let buffer = self.clients.buffer(client)?;
                let most = usize::try_from(most).unwrap();
                let count = most.min(1_000).min(self.unread.len());
                let bytes: Vec<_> = self.unread.drain(..count).collect();
                buffer.write(0, &bytes).unwrap();
                Answer::Read {
                    count: count as u64,
                }
            }
            Request::Write { stream: 5, count } => {
                self.writes += 1;
                let buffer = self.clients.buffer(client)?;
                let room = self.room - self.written.len();
                let count = usize::try_from(count).unwrap().min(1_000).min(room);
                if count == 0 {
                    return Err(self.full);
                }
                let mut bytes = vec![0; count];
                buffer.read(0, &mut bytes).unwrap();
                self.written.extend(bytes);
                Answer::Write {
                    count: count as u64,
                }
            }
            Request::Kind { stream: 5 } => Answer::Kind {
                kind: self.kind,
                direction: Direction::Both,
            },
            Request::Close { stream: 5 } => Answer::Close,
            Request::Admit { stream: 5, .. } => Answer::Admit,
            Request::TakeBack { .. } => Answer::TakeBack,
            _ => return Err(Error::NotFound),
        }))
    }
}

/// Runs a test with a program whose `stdin`, `stdout` and `stderr` are a file.
fn with_program(
    unread: &[u8],
    room: usize,
    test: impl FnOnce(&Command<runtime::stand_in::Node<'_, '_>>),
) -> (Vec<u8>, usize) {
    let kind = Kind::File(NonZeroU64::MIN);
    with_stream(unread, room, (kind, Error::OutOfMemory), test)
}

/// The same with any kind of stream, and the error that it returns when it is full.
fn with_stream(
    unread: &[u8],
    room: usize,
    (kind, full): (Kind, Error),
    test: impl FnOnce(&Command<runtime::stand_in::Node<'_, '_>>),
) -> (Vec<u8>, usize) {
    let root = StandIn::root();
    let notification = root.notification();
    let server = StandIn::new(OneStream {
        clients: Clients::new(Root::with_calls(root.client(7)), notification).unwrap(),
        written: Vec::new(),
        unread: unread.to_vec(),
        writes: 0,
        room,
        kind,
        full,
    });
    {
        let network = Network::new(&root);
        network.add(7, name("one"), &server).unwrap();
        let stream = Some(start_page::Stream {
            service: name("one"),
            number: NonZeroU64::new(5).unwrap(),
        });
        let streams = Streams {
            stdin: stream,
            stdout: stream,
            stderr: stream,
        };
        test(&Command::new(network.root(12), streams));
    }
    let server = server.server();
    (server.written.clone(), server.writes)
}

#[test]
fn long_texts_take_several_requests_and_arrive_whole() {
    let text: Vec<u8> = (0..100_000_u32)
        .map(|number| (number % 251) as u8)
        .collect();
    let (written, _) = with_program(&text, usize::MAX, |command| {
        let stream = command.stdin().unwrap();
        let mut read: Vec<u8> = Vec::new();
        let mut part = vec![0; 70_000];
        loop {
            match stream.read(&mut part).unwrap() {
                0 => break,
                count => read.extend(&part[..count]),
            }
        }
        assert_eq!(read, text);
        // Nothing is asked for no bytes.
        assert_eq!(stream.read(&mut []), Ok(0));
        assert_eq!(stream.write(&text), Ok(()));
        assert_eq!(stream.write(&[]), Ok(()));
    });
    assert_eq!(written, text);
}

#[test]
fn a_writer_collects_and_loses_nothing() {
    let (written, writes) = with_program(b"", usize::MAX, |command| {
        let mut out = command.stdout();
        for number in 0..100 {
            writeln!(out, "{number}").unwrap();
        }
        // Not text, and longer than what is collected.
        out.add(&[0xff; 600]);
        out.add(b"end");
        assert_eq!(out.finish(), Ok(()));
        // It also sends the rest when it is dropped.
        write!(command.stderr(), "!").unwrap();
    });
    let mut expected: Vec<u8> = (0..100)
        .flat_map(|n| format!("{n}\n").into_bytes())
        .collect();
    expected.extend([0xff; 600]);
    expected.extend(b"end!");
    assert_eq!(written, expected);
    // 290 bytes, 600 bytes, and the two rests.
    assert_eq!(writes, 4);
}

#[test]
fn a_writer_returns_the_first_error() {
    let (written, writes) = with_program(b"", 700, |command| {
        let mut out = command.stdout();
        out.add(&[b'a'; 600]);
        out.add(&[b'b'; 600]);
        out.add(&[b'c'; 600]);
        assert_eq!(out.finish(), Err(Failure::Error(Error::OutOfMemory)));
    });
    // The second one fits partly, and the third one is not even tried.
    assert_eq!((written.len(), writes), (700, 3));
    assert!(!written.contains(&b'c'));
}

#[test]
fn the_other_requests_reach_the_server() {
    with_program(b"", 0, |command| {
        let stream = command.stdin().unwrap();
        assert_eq!(stream.let_in(number(31)), Ok(()));
        let file = Kind::File(NonZeroU64::MIN);
        assert_eq!(stream.kind(), Ok((file, Direction::Both)));
        assert_eq!(
            command.link(name("one")).unwrap().take_back(number(31)),
            Ok(())
        );
        assert_eq!(stream.close(), Ok(()));
    });
}

#[test]
fn a_link_with_a_buffer_finds_the_next_server_only_after_a_reset() {
    let root = StandIn::root();
    let server = |number| {
        let notification = root.notification();
        StandIn::new(OneStream {
            clients: Clients::new(Root::with_calls(root.client(number)), notification).unwrap(),
            written: Vec::new(),
            unread: Vec::new(),
            writes: 0,
            room: 10,
            kind: Kind::Terminal,
            full: Error::OutOfMemory,
        })
    };
    let (first, second) = (server(7), server(8));
    let network = Network::new(&root);
    network.add(7, name("one"), &first).unwrap();
    let mut links = runtime::links::Links::new(network.root(12));
    let write = |links: &runtime::links::Links<_>, text: &[u8]| {
        let link = links.get(name("one")).unwrap();
        runtime::streams::Stream::new(link, 5).write(text)
    };
    assert_eq!(write(&links, b"a"), Ok(()));
    network.end(7);
    network.add(8, name("one"), &second).unwrap();
    let gone = Err(Failure::Error(Error::Gone));
    assert_eq!((write(&links, b"b"), write(&links, b"b")), (gone, gone));
    links.reset(name("one"));
    assert_eq!(write(&links, b"c"), Ok(()));
    // The same server gives the same buffer again.
    links.reset(name("one"));
    assert_eq!(write(&links, b"d"), Ok(()));
    assert_eq!(second.server().written, b"cd");
}

#[test]
fn without_a_stream_there_is_nothing_to_read() {
    let root = StandIn::root();
    let network = Network::new(&root);
    let command = Command::new(network.root(12), Streams::default());
    assert!(command.stdin().is_none());
    // There is no log server either, so the text is lost, and the program hears of it.
    let mut out = command.stdout();
    out.add(b"lost");
    assert_eq!(out.finish(), Err(Failure::Error(Error::NotFound)));
}

#[test]
fn only_a_pipe_can_be_without_a_reader() {
    let other = Kind::Other { kind: 5, detail: 0 };
    for (kind, error, expected) in [
        (Kind::Pipe, NO_READER, true),
        (Kind::Pipe, Error::Gone, false),
        // The same number means something else there.
        (Kind::File(NonZeroU64::MIN), NO_READER, false),
        (Kind::Connection, NO_READER, false),
        (other, NO_READER, false),
    ] {
        with_stream(b"", 3, (kind, error), |command| {
            let mut out = command.stdout();
            out.write_str("abc").unwrap();
            assert!(!out.has_no_reader(), "it still fits");
            out.write_str("d").unwrap();
            assert_eq!(out.has_no_reader(), expected, "{kind:?}, {error:?}");
            assert_eq!(out.finish(), Err(Failure::Error(error)));
        });
    }
}

/// A log server that only collects.
#[derive(Default)]
struct Collector(Vec<String>);

impl Server for Collector {
    type Request = log::Request;

    fn request(
        &mut self,
        request: log::Request,
        _call: &mut Call<'_, log::Request>,
    ) -> Result<Outcome<log::Answer>, Error> {
        Ok(Outcome::Answer(match request {
            log::Request::Write { text } => {
                self.0.push(text.as_str().to_owned());
                log::Answer::Write
            }
            _ => return Err(Error::UnknownOperation),
        }))
    }
}

#[test]
fn a_stream_that_leads_nowhere_loses_the_text_without_an_error() {
    let root = StandIn::root();
    let server = StandIn::new(Collector::default());
    let network = Network::new(&root);
    network.add(7, name("log"), &server).unwrap();
    let command = |stdout, stderr| {
        let nowhere = Nowhere {
            stdin: true,
            stdout,
            stderr,
        };
        Command::new(network.root(12), Streams::default()).with_nowhere(nowhere)
    };
    // Far more than a writer collects, so that it has to send more than once.
    let text = [b'a'; 2_000];

    let lost = command(true, true);
    assert!(lost.stdin().is_none());
    for mut out in [lost.stdout(), lost.stderr()] {
        out.add(&text);
        out.write_str("more\n").unwrap();
        assert!(!out.has_no_reader());
        assert_eq!(out.finish(), Ok(()));
    }
    // Dropping one sends the rest, which is lost too.
    write!(lost.stdout(), "dropped").unwrap();
    assert!(server.server().0.is_empty());

    // Only the one that leads nowhere is lost. The other one goes to the log as before.
    for (stdout, stderr) in [(true, false), (false, true)] {
        let command = command(stdout, stderr);
        write!(command.stdout(), "out").unwrap();
        write!(command.stderr(), "err").unwrap();
    }
    assert_eq!(server.server().0, ["err", "out"]);
}
