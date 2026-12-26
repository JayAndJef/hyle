//! What a client does with the network and with random numbers, against small servers for them.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::net::Ipv4Addr;
use std::num::{NonZeroU16, NonZeroU64};

use protocol::memory::Pages;
use protocol::network::{
    self, Addresses, Answer, End, Host, LISTEN_SERVICE, REFUSED, Request, SERVICE, State,
};
use protocol::network_cards::CardNumber;
use protocol::programs::{self, Permission};
use protocol::start_page::{self, Streams};
use protocol::streams::{self, Direction, Kind};
use protocol::{Argument, Error, Failure, Name, random};
use runtime::clients::Clients;
use runtime::command::Command;
use runtime::either::Either;
use runtime::links::Links;
use runtime::network::{CardNote, Ends, Listener, Network};
use runtime::random::Random;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network as Programs, StandIn};
use runtime::streams::Stream;

use crate::common::{name, number};

type Both = Either<Request, streams::Request>;

/// `net` on paper. Its connections return what was written into them, and its listeners have
/// somebody waiting at any time.
struct Net<C: RootCalls> {
    clients: Clients<(), 4, C>,
    /// The number of the next stream or listener.
    next: u64,
    /// What was written and not read.
    bytes: Vec<u8>,
    /// All requests, but for a buffer.
    requests: Vec<Both>,
    /// The names for which somebody has asked.
    names: Vec<String>,
    /// The error for the next request.
    error: Option<Error>,
}

const OWN: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const OTHER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
const FAR: Ipv4Addr = Ipv4Addr::new(93, 184, 215, 14);

fn port(port: u16) -> NonZeroU16 {
    NonZeroU16::new(port).unwrap()
}

fn end(address: Ipv4Addr, number: u16) -> End {
    let port = port(number);
    End { address, port }
}

const READY: State = State::Ready(Addresses {
    own: OWN,
    network_bits: 24,
    router: Some(OTHER),
    name_server: None,
});

fn card() -> CardNumber {
    CardNumber::new(0x5254_0012_3456).unwrap()
}

impl<C: RootCalls> Net<C> {
    fn new_number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

impl<C: RootCalls> Server for Net<C> {
    type Request = Both;

    fn request(
        &mut self,
        request: Both,
        call: &mut Call<'_, Both>,
    ) -> Result<Outcome<<Both as protocol::TypedRequest>::Answer>, Error> {
        let client = call.client();
        if let Either::First(Request::Buffer) | Either::Second(streams::Request::Buffer) = request {
            let pages = Pages::new(network::BUFFER_PAGES).unwrap();
            let buffer = self.clients.open_buffer(client, pages)?;
            return Ok(Outcome::Answer(match request {
                Either::First(_) => Either::First(Answer::Buffer(buffer)),
                Either::Second(_) => Either::Second(streams::Answer::Buffer(buffer)),
            }));
        }
        self.requests.push(request);
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        let answer = match request {
            Either::First(request) => Either::First(match request {
                Request::Connect { .. } => Answer::Connect {
                    stream: self.new_number(),
                },
                Request::Finish { .. } => Answer::Finish,
                Request::Listen { .. } => Answer::Listen {
                    listener: self.new_number(),
                },
                Request::Accept { .. } => Answer::Accept {
                    stream: self.new_number(),
                    other: end(FAR, 50_000),
                },
                Request::StopListening { .. } => Answer::StopListening,
                Request::Ends { .. } => Answer::Ends {
                    own: end(OWN, 49_152),
                    other: end(OTHER, 80),
                },
                Request::LookUp { length } => {
                    let buffer = self.clients.buffer(client)?;
                    let mut name = vec![0; usize::try_from(length).unwrap()];
                    buffer.read(0, &mut name).unwrap();
                    self.names.push(String::from_utf8(name).unwrap());
                    // What is behind the second one is no answer.
                    let addresses = [FAR, OTHER, OWN].map(network::to_buffer);
                    buffer.write(0, addresses.as_flattened()).unwrap();
                    Answer::LookUp { count: 2 }
                }
                Request::Ping { .. } => Answer::Ping {
                    microseconds: 1_234,
                },
                Request::State => Answer::State(READY),
                Request::Card => Answer::Card {
                    card: card(),
                    received: 5,
                    sent: 6,
                },
                Request::Describe | Request::Buffer => return Err(Error::UnknownOperation),
            }),
            Either::Second(request) => Either::Second(match request {
                streams::Request::Read { most, .. } => {
                    let count = self.bytes.len().min(usize::try_from(most).unwrap());
                    let bytes: Vec<u8> = self.bytes.drain(..count).collect();
                    self.clients.buffer(client)?.write(0, &bytes).unwrap();
                    let count = count as u64;
                    streams::Answer::Read { count }
                }
                streams::Request::Write { count, .. } => {
                    let mut bytes = vec![0; usize::try_from(count).unwrap()];
                    self.clients.buffer(client)?.read(0, &mut bytes).unwrap();
                    self.bytes.extend(bytes);
                    streams::Answer::Write { count }
                }
                streams::Request::Kind { .. } => streams::Answer::Kind {
                    kind: Kind::Connection,
                    direction: Direction::Both,
                },
                streams::Request::Close { .. } => streams::Answer::Close,
                _ => return Err(Error::UnknownOperation),
            }),
        };
        Ok(Outcome::Answer(answer))
    }
}

/// Makes the server with this program number.
fn net(root: &StandIn<RootStandIn>, number: u64) -> StandIn<Net<impl RootCalls + '_>> {
    let clients = Clients::new(Root::with_calls(root.client(number)), root.notification());
    StandIn::new(Net {
        clients: clients.unwrap(),
        next: 0,
        bytes: Vec::new(),
        requests: Vec::new(),
        names: Vec::new(),
        error: None,
    })
}

/// How many requests have arrived, but for a buffer.
fn count(server: &StandIn<Net<impl RootCalls>>) -> usize {
    server.server().requests.len()
}

const fn failure<T>(error: Error) -> Result<T, Failure> {
    Err(Failure::Error(error))
}

/// The names to which a program has tried to connect.
fn tried(root: &StandIn<RootStandIn>, program: u64) -> Vec<Name> {
    let root = root.server();
    let requests = root.requests().iter();
    let names = requests.filter_map(|(client, request)| match request {
        Either::Second(programs::Request::Connect { name }) if client.get() == program => {
            Some(*name)
        }
        _ => None,
    });
    names.collect()
}

#[test]
fn a_connection_is_a_stream() {
    let root = StandIn::root();
    let server = net(&root, 7);
    let programs = Programs::new(&root);
    programs.add(7, name(SERVICE), &server).unwrap();
    let links = Links::new(programs.root(12));
    let network = Network::new(&links).unwrap();

    let stream = network.connect(OTHER, port(80)).unwrap();
    let text: Vec<u8> = (0..100_000_u32).map(|number| number as u8).collect();
    stream.write(&text).unwrap();
    stream.finish().unwrap();
    let ends = Ends {
        own: end(OWN, 49_152),
        other: end(OTHER, 80),
    };
    assert_eq!(stream.ends(), Ok(ends));
    assert_eq!(stream.kind(), Ok((Kind::Connection, Direction::Both)));
    let mut read: Vec<u8> = Vec::new();
    let mut part = [0; 3_000];
    loop {
        match stream.read(&mut part).unwrap() {
            0 => break,
            count => read.extend(&part[..count]),
        }
    }
    assert!(read == text);
    stream.close().unwrap();

    let requests = &server.server().requests;
    let host = Host::new(OTHER).unwrap();
    let connect = Request::Connect {
        host,
        port: port(80),
    };
    assert_eq!(requests.first(), Some(&Either::First(connect)));
    let has = |request| requests.contains(&request);
    assert!(has(Either::First(Request::Finish { stream: 1 })));
    assert!(has(Either::First(Request::Ends { stream: 1 })));
    let close = streams::Request::Close { stream: 1 };
    assert_eq!(requests.last(), Some(&Either::Second(close)));
}

#[test]
fn a_listener_returns_connections() {
    let root = StandIn::root();
    let server = net(&root, 7);
    let programs = Programs::new(&root);
    programs.add(7, name(SERVICE), &server).unwrap();
    let links = Links::new(programs.root(12));
    let network = Network::new(&links).unwrap();

    let listener = network.listen(port(80)).unwrap();
    let accepted = listener.accept().unwrap();
    assert_eq!(accepted.other, end(FAR, 50_000));
    assert_eq!(accepted.stream.number(), 2);
    assert_eq!(listener.accept().unwrap().stream.number(), 3);
    listener.stop().unwrap();
    // The connection goes on.
    assert_eq!(accepted.stream.write(b"abc"), Ok(()));
    let expected = [
        Request::Listen { port: port(80) },
        Request::Accept { listener: 1 },
        Request::Accept { listener: 1 },
        Request::StopListening { listener: 1 },
    ];
    let server = server.server();
    assert_eq!(server.requests[..4], expected.map(Either::First));
}

#[test]
fn names_and_everything_else_reach_the_server() {
    let root = StandIn::root();
    let server = net(&root, 7);
    let programs = Programs::new(&root);
    programs.add(7, name(SERVICE), &server).unwrap();
    let links = Links::new(programs.root(12));
    let network = Network::new(&links).unwrap();

    let mut places = [Ipv4Addr::UNSPECIFIED; 4];
    let found = network.look_up("example.org", &mut places);
    assert_eq!(found, Ok(&[FAR, OTHER][..]));
    assert_eq!(server.server().names, ["example.org"]);
    assert_eq!(network.ping(OTHER, 56, 1_000), Ok(1_234));
    assert_eq!(network.state(), Ok(READY));
    let note = CardNote {
        card: card(),
        received: 5,
        sent: 6,
    };
    assert_eq!(network.card(), Ok(note));
    let ping = Request::Ping {
        host: Host::new(OTHER).unwrap(),
        bytes: 56,
        milliseconds: 1_000,
    };
    assert!(server.server().requests.contains(&Either::First(ping)));

    // Errors of the server come back, and the next request works.
    server.server().error = Some(REFUSED);
    let refused = network.connect(OTHER, port(80));
    assert_eq!(refused.unwrap_err(), Failure::Error(REFUSED));
    assert!(network.connect(OTHER, port(80)).is_ok());
}

#[test]
fn what_no_server_would_take_is_refused() {
    let root = StandIn::root();
    let server = net(&root, 7);
    let programs = Programs::new(&root);
    programs.add(7, name(SERVICE), &server).unwrap();
    let links = Links::new(programs.root(12));
    let network = Network::new(&links).unwrap();
    let first_word = Error::InvalidArgument(Argument::Word1);
    for address in [
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::BROADCAST,
        Ipv4Addr::new(224, 0, 0, 1),
    ] {
        let stream = network.connect(address, port(80)).map(drop);
        assert_eq!(stream, failure(first_word));
        assert_eq!(network.ping(address, 0, 1), failure(first_word));
    }
    let mut places = [Ipv4Addr::UNSPECIFIED; 4];
    for length in [0, 255, 65_536, 65_537, 100_000] {
        let found = network.look_up(&"a".repeat(length), &mut places);
        assert_eq!(found, failure(first_word), "{length}");
    }
    assert_eq!(server.server().names, [""; 0]);
}

/// "Both names lead to the same server, so a program connects to the one that it has."
#[test]
fn a_program_uses_the_name_that_it_has() {
    let both = [SERVICE, LISTEN_SERVICE];
    for (allowed, expected, works) in [
        (&both[..], &both[..1], true),
        (&both[..1], &both[..1], true),
        (&both[1..], &both[..], true),
        (&[], &both[..], false),
    ] {
        let root = StandIn::root();
        let allowed: Vec<_> = allowed
            .iter()
            .map(|text| (name(text), Permission::Connect))
            .collect();
        root.server().allow_only(number(12), &allowed);
        let server = net(&root, 7);
        let programs = Programs::new(&root);
        for service in both {
            programs.add(7, name(service), &server).unwrap();
        }
        let links = Links::new(programs.root(12));
        let network = Network::new(&links).unwrap();
        let state = if works {
            Ok(READY)
        } else {
            failure(Error::NotAllowed)
        };
        assert_eq!(network.state(), state);
        let expected: Vec<_> = expected.iter().map(|text| name(text)).collect();
        assert_eq!(tried(&root, 12), expected);
        // The connection stays, and only a name that is not allowed is tried again.
        let network = Network::new(&links).unwrap();
        assert_eq!(network.state(), state);
        let again = if works { expected.len() - 1 } else { 2 };
        assert_eq!(tried(&root, 12).len(), expected.len() + again);
    }
}

#[test]
fn after_a_crash_it_goes_on_with_the_next_server() {
    let root = StandIn::root();
    let (first, second, third) = (net(&root, 7), net(&root, 8), net(&root, 9));
    let programs = Programs::new(&root);
    let links = Links::new(programs.root(12));
    // There is no server yet.
    let network = Network::new(&links).unwrap();
    assert_eq!(network.state(), failure(Error::NotFound));
    let mut places = [Ipv4Addr::UNSPECIFIED; 4];
    let mut last: Option<(Stream<'_, _>, Listener<'_, _>)> = None;
    for (program, server) in [(7, &first), (8, &second), (9, &third)] {
        programs.add(program, name(SERVICE), server).unwrap();
        assert_eq!(network.state(), Ok(READY));
        // The numbers begin again, so the old ones would mean something here.
        let stream = network.connect(OTHER, port(80)).unwrap();
        let listener = network.listen(port(80)).unwrap();
        assert_eq!(stream.number(), 1);
        assert_eq!(stream.write(b"abc"), Ok(()));
        assert!(network.look_up("a", &mut places).is_ok());
        let before = count(server);
        if let Some((stream, listener)) = last.replace((stream, listener)) {
            let gone = failure(Error::Gone);
            assert_eq!(stream.write(b"old"), gone);
            assert_eq!(stream.read(&mut [0; 9]), failure(Error::Gone));
            assert_eq!(stream.finish(), gone);
            assert_eq!(stream.ends().map(drop), gone);
            assert_eq!(stream.kind().map(drop), gone);
            assert_eq!(stream.close(), gone);
            assert_eq!(listener.accept().map(drop), gone);
            assert_eq!(listener.stop(), gone);
            assert_eq!(
                count(server),
                before,
                "a request for the old server has arrived"
            );
        }
        programs.end(program);
        // Without a server, nothing works, and the next one is found later.
        let (stream, _) = last.as_ref().unwrap();
        assert_eq!(stream.write(b"abc"), failure(Error::Gone));
        assert_eq!(network.state(), failure(Error::NotFound));
        let found = network.look_up("a", &mut places);
        assert_eq!(found, failure(Error::NotFound));
        // The buffer of the last server is given back.
        let used = Root::with_calls(root.client(12)).usage().unwrap().used;
        assert_eq!(used, protocol::memory::PROGRAM_PAGES);
    }
    assert_eq!(second.server().bytes, b"abc");
}

/// "If `random` does not answer, `connect` and `look_up` fail with `Gone`." The server is still
/// there then, with everything that is open.
#[test]
fn gone_from_the_server_itself_ends_nothing() {
    let root = StandIn::root();
    let server = net(&root, 7);
    let programs = Programs::new(&root);
    programs.add(7, name(SERVICE), &server).unwrap();
    let links = Links::new(programs.root(12));
    let network = Network::new(&links).unwrap();
    let stream = network.connect(OTHER, port(80)).unwrap();
    server.server().error = Some(Error::Gone);
    let before = count(&server);
    let other = network.connect(OTHER, port(80)).map(drop);
    assert_eq!(other, failure(Error::Gone));
    assert_eq!(count(&server), before + 1);
    assert_eq!(stream.write(b"abc"), Ok(()));
}

/// A web server can hand a connection to another program. That one can use the network too.
#[test]
fn a_stream_of_the_creator_stays_with_the_first_server() {
    let root = StandIn::root();
    let (first, second) = (net(&root, 7), net(&root, 8));
    let programs = Programs::new(&root);
    programs.add(7, name(SERVICE), &first).unwrap();
    let stream = Some(start_page::Stream {
        service: name(SERVICE),
        number: NonZeroU64::new(1).unwrap(),
    });
    let streams = Streams {
        stdin: stream,
        stdout: stream,
        stderr: None,
    };
    let command = Command::new(programs.root(12), streams);
    let stream = command.stdin().unwrap();
    assert_eq!(stream.write(b"abc"), Ok(()));
    assert!(stream.ends().is_ok());
    let network = Network::new(command.links()).unwrap();
    assert_eq!(network.state(), Ok(READY));
    assert_eq!(stream.write(b"def"), Ok(()));
    programs.end(7);
    programs.add(8, name(SERVICE), &second).unwrap();
    assert_eq!(network.state(), Ok(READY));
    assert_eq!(stream.write(b"ghi"), failure(Error::Gone));
    assert_eq!(stream.finish(), failure(Error::Gone));
    assert_eq!(first.server().bytes, b"abcdef");
    assert_eq!(count(&second), 1);
}

#[test]
fn a_reference_to_the_buffer_keeps_the_link_at_its_server() {
    let root = StandIn::root();
    let (first, second) = (net(&root, 7), net(&root, 8));
    let programs = Programs::new(&root);
    programs.add(7, name(SERVICE), &first).unwrap();
    let links = Links::new(programs.root(12));
    let network = Network::new(&links).unwrap();
    let stream = network.connect(OTHER, port(80)).unwrap();
    stream.write(b"abc").unwrap();
    let link = links.get(name(SERVICE)).unwrap();
    let buffer = link.buffer(network::NUMBER).unwrap();
    // It is the same one.
    let mut bytes = [0; 3];
    buffer.read(0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"abc");
    stream.write(b"def").unwrap();
    buffer.read(0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"def");
    programs.end(7);
    programs.add(8, name(SERVICE), &second).unwrap();
    assert_eq!(network.state(), failure(Error::Gone));
    assert_eq!(count(&second), 0);
}

/// `random` on paper: it counts.
struct Counter(u64);

impl Server for Counter {
    type Request = random::Request;

    fn request(
        &mut self,
        request: random::Request,
        _call: &mut Call<'_, random::Request>,
    ) -> Result<Outcome<random::Answer>, Error> {
        let random::Request::Draw = request else {
            return Err(Error::UnknownOperation);
        };
        let words = [1, 2, 3, 4].map(|word| self.0 + word);
        self.0 += 4;
        Ok(Outcome::Answer(random::Answer::Draw { words }))
    }
}

#[test]
fn random_numbers_fill_everything() {
    let root = StandIn::root();
    let (first, second) = (StandIn::new(Counter(0)), StandIn::new(Counter(100)));
    let programs = Programs::new(&root);
    programs.add(7, name(random::SERVICE), &first).unwrap();
    let links = Links::new(programs.root(12));
    let random = Random::new(links.get(name(random::SERVICE)).unwrap());
    assert_eq!(random.draw(), Ok([1, 2, 3, 4]));
    for length in [0, 1, 31, 32, 33, 100] {
        let start = first.server().0;
        let mut bytes = vec![0; length];
        assert_eq!(random.fill(&mut bytes), Ok(()));
        let words = (start + 1..).flat_map(u64::to_le_bytes);
        assert!(bytes.iter().copied().eq(words.take(length)), "{length}");
        let draws = (first.server().0 - start) / 4;
        assert_eq!(draws, length.div_ceil(32) as u64);
    }
    programs.end(7);
    assert_eq!(random.draw(), failure(Error::NotFound));
    programs.add(8, name(random::SERVICE), &second).unwrap();
    assert_eq!(random.draw(), Ok([101, 102, 103, 104]));
}
