//! A server `net` on paper, and other computers that do whatever a test wants.
//!
//! It follows `docs/spec/network.md`, and is strict where a real computer would only hang: a
//! program that reads before its request is complete, or after an answer to a server that then
//! stays silent, is noticed.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::rc::Rc;

use abi::SlotName;
use protocol::clock::{self, Moment};
use protocol::memory::Pages;
use protocol::network::{self, Addresses, Answer, End, Request, State};
use protocol::network_cards::CardNumber;
use protocol::{Argument, Error, Message, ProgramNumber, TypedRequest, streams};
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::kernel::Received;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Reachable, StandIn};

use crate::world::{Line, Ran, ServerCalls, World, keep};

pub const OTHER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);

/// The number of the server.
pub const NET: u64 = 7;

/// More bytes than this from one computer mean that the program would read for ever. A program
/// has 16,384 Pages, which is 64 MiB.
const ENDLESS: usize = 80 << 20;

/// What comes after the last piece of an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    /// The other computer says that nothing more comes.
    End,
    /// The connection fails with this error.
    Fails(Error),
    /// Nothing. A program that still reads would wait for ever, so a test fails.
    Silence,
}

/// What another computer sends.
pub struct Reply {
    pub pieces: Box<dyn Iterator<Item = Vec<u8>>>,
    pub after: After,
}

/// Sends these bytes at once, and ends the connection.
pub fn reply(bytes: impl AsRef<[u8]>) -> Reply {
    in_pieces(bytes, usize::MAX, After::End)
}

/// Sends the bytes in pieces of this size.
pub fn in_pieces(bytes: impl AsRef<[u8]>, size: usize, after: After) -> Reply {
    let bytes = bytes.as_ref();
    let pieces: Vec<Vec<u8>> = bytes.chunks(size).map(Into::into).collect();
    Reply {
        pieces: Box::new(pieces.into_iter()),
        after,
    }
}

/// Makes a complete answer with a length.
pub fn page(body: &str) -> String {
    let length = body.len();
    format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{body}")
}

/// One connection.
pub struct Connection {
    pub to: End,
    /// What the program has sent.
    pub sent: Vec<u8>,
    reply: Option<Reply>,
    /// What the program has not read yet of the last piece.
    rest: Vec<u8>,
    /// How many bytes it has read.
    read: usize,
    is_open: bool,
}

/// Answers a request to a computer, after the whole request has arrived.
pub type Site = Box<dyn FnMut(End, &str) -> Reply>;

pub struct Net<C: RootCalls> {
    clients: Clients<(), 8, C>,
    pub state: Result<State, Error>,
    /// How many bytes were received and sent, or why there is no answer.
    pub card: Result<(u64, u64), Error>,
    pub names: BTreeMap<String, Result<Vec<Ipv4Addr>, Error>>,
    /// Which names somebody has looked up.
    pub looked_up: Vec<String>,
    /// How long each answer to `ping` takes, in millionths of a second.
    pub ping: Box<dyn FnMut(usize) -> Result<u64, Error>>,
    /// Each `ping`: when it came in thousandths of a second, to whom, how many bytes, and how
    /// long it may take.
    pub pinged: Vec<(u64, Ipv4Addr, u64, u64)>,
    pub site: Site,
    /// With which error `connect` fails.
    pub refusal: Option<Error>,
    pub connections: Vec<Connection>,
    /// Whether a program has waited for something that never comes.
    pub hangs: bool,
    /// How many bytes one `write` takes at most.
    pub takes: u64,
    /// The ports on which somebody listens.
    pub listeners: Vec<u16>,
    time: Rc<Cell<u64>>,
}

pub type Both = Either<Request, streams::Request>;

impl<C: RootCalls> Net<C> {
    fn answer(&mut self, request: Request, call: &Call<'_, Both>) -> Result<Answer, Error> {
        let client = call.client();
        Ok(match request {
            Request::Describe => Answer::Describe {
                version: network::VERSION,
            },
            Request::Buffer => {
                let pages = Pages::new(network::BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::State => Answer::State(self.state?),
            Request::Card => {
                let (received, sent) = self.card?;
                Answer::Card {
                    card: CardNumber::new(0x5254_0012_3456).unwrap(),
                    received,
                    sent,
                }
            }
            Request::LookUp { length } => {
                let mut name = vec![0; usize::try_from(length).unwrap()];
                let buffer = self.clients.buffer(client)?;
                buffer.read(0, &mut name).unwrap();
                if !is_name(&name) {
                    return Err(Error::InvalidArgument(Argument::Word1));
                }
                let name = String::from_utf8(name).unwrap();
                self.looked_up.push(name.clone());
                let found = match (name.parse(), self.names.get(&name)) {
                    (Ok(address), _) => vec![address],
                    (_, Some(found)) => found.clone()?,
                    _ => return Err(Error::NotFound),
                };
                for (index, address) in found.iter().enumerate() {
                    let bytes = u32::from(*address).to_le_bytes();
                    buffer.write(index as u64 * 4, &bytes).unwrap();
                }
                Answer::LookUp {
                    count: found.len() as u64,
                }
            }
            Request::Ping {
                host,
                bytes,
                milliseconds,
            } => {
                let place = self.pinged.len();
                let now = self.time.get();
                self.pinged.push((now, host.get(), bytes, milliseconds));
                let answer = (self.ping)(place);
                let passed = match answer {
                    Ok(microseconds) => microseconds.div_ceil(1_000),
                    Err(network::TIMED_OUT) => milliseconds,
                    Err(_) => 0,
                };
                self.time.set(now + passed);
                Answer::Ping {
                    microseconds: answer?,
                }
            }
            Request::Connect { host, port } => {
                let open = self.connections.iter().filter(|one| one.is_open).count();
                if open >= network::MAX_OWN_CONNECTIONS {
                    return Err(Error::LimitReached);
                }
                self.connections.push(Connection {
                    to: End {
                        address: host.get(),
                        port,
                    },
                    sent: Vec::new(),
                    reply: None,
                    rest: Vec::new(),
                    read: 0,
                    is_open: self.refusal.is_none(),
                });
                if let Some(error) = self.refusal {
                    return Err(error);
                }
                Answer::Connect {
                    stream: self.connections.len() as u64,
                }
            }
            Request::Finish { stream } => {
                self.connection(stream)?;
                Answer::Finish
            }
            Request::Listen { port } => {
                if self.listeners.contains(&port.get()) {
                    return Err(Error::AlreadyExists);
                }
                self.listeners.push(port.get());
                Answer::Listen {
                    listener: 1_000 + self.listeners.len() as u64,
                }
            }
            request => panic!("no test needs {request:?}"),
        })
    }

    fn connection(&mut self, stream: u64) -> Result<&mut Connection, Error> {
        let place = usize::try_from(stream).unwrap().checked_sub(1);
        let connection = place.and_then(|place| self.connections.get_mut(place));
        connection.filter(|one| one.is_open).ok_or(Error::NotFound)
    }

    fn stream_answer(
        &mut self,
        request: streams::Request,
        call: &Call<'_, Both>,
    ) -> Result<streams::Answer, Error> {
        use streams::{Answer, Request};
        let client = call.client();
        Ok(match request {
            Request::Buffer => {
                let pages = Pages::new(network::BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::Read { stream, most } => {
                let most = usize::try_from(most).unwrap();
                assert!(most > 0 && most <= 65_536, "{most}");
                let Some(piece) = self.read(stream, most)? else {
                    self.hangs = true;
                    // As if somebody had pressed Ctrl+C at last.
                    return Err(Error::Gone);
                };
                self.clients.buffer(client)?.write(0, &piece).unwrap();
                Answer::Read {
                    count: piece.len() as u64,
                }
            }
            Request::Write { stream, count } => {
                let count = count.min(self.takes);
                let mut bytes = vec![0; usize::try_from(count).unwrap()];
                self.clients.buffer(client)?.read(0, &mut bytes).unwrap();
                self.connection(stream)?.sent.extend(bytes);
                Answer::Write { count }
            }
            Request::Close { stream } => {
                self.connection(stream)?.is_open = false;
                Answer::Close
            }
            Request::Kind { stream } => {
                self.connection(stream)?;
                Answer::Kind {
                    kind: streams::Kind::Connection,
                    direction: streams::Direction::Both,
                }
            }
            request => panic!("no test needs {request:?}"),
        })
    }

    /// Returns the next bytes, or `None` if there will never be any.
    fn read(&mut self, stream: u64, most: usize) -> Result<Option<Vec<u8>>, Error> {
        self.connection(stream)?;
        let connection = &mut self.connections[usize::try_from(stream).unwrap() - 1];
        if connection.reply.is_none() {
            let request = String::from_utf8(connection.sent.clone()).unwrap();
            if !request.ends_with("\r\n\r\n") {
                return Ok(None);
            }
            connection.reply = Some((self.site)(connection.to, &request));
        }
        let reply = connection.reply.as_mut().unwrap();
        if connection.rest.is_empty() {
            let next = reply.pieces.find(|piece| !piece.is_empty());
            let Some(next) = next else {
                return match reply.after {
                    After::End => Ok(Some(Vec::new())),
                    After::Fails(error) => Err(error),
                    After::Silence => Ok(None),
                };
            };
            connection.rest = next;
        }
        let rest = connection.rest.split_off(connection.rest.len().min(most));
        let piece = std::mem::replace(&mut connection.rest, rest);
        connection.read += piece.len();
        assert!(connection.read < ENDLESS, "it reads without end");
        Ok(Some(piece))
    }
}

/// What the page says about names.
fn is_name(name: &[u8]) -> bool {
    let name = name.strip_suffix(b".").unwrap_or(name);
    let is_fine = |byte: &u8| byte.is_ascii_alphanumeric() || b"-_".contains(byte);
    name.len() <= 253
        && name
            .split(|byte| *byte == b'.')
            .all(|part| matches!(part.len(), 1..=63) && part.iter().all(is_fine))
}

impl<C: RootCalls> Server for Net<C> {
    type Request = Both;

    fn request(
        &mut self,
        request: Both,
        call: &mut Call<'_, Both>,
    ) -> Result<Outcome<<Both as TypedRequest>::Answer>, Error> {
        Ok(Outcome::Answer(match request {
            Either::First(request) => Either::First(self.answer(request, call)?),
            Either::Second(request) => Either::Second(self.stream_answer(request, call)?),
        }))
    }

    fn signal(&mut self, _: u64, _: &mut Context<'_, Both>) {
        self.clients.forget_ended(|_, ()| {});
    }
}

/// Writes down the words of each request, before the server sees it.
pub struct Tap {
    pub server: StandIn<Net<ServerCalls>>,
    pub requests: RefCell<Vec<(u64, [u64; 4])>>,
}

impl Reachable for Tap {
    fn call(
        &self,
        client: ProgramNumber,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        self.requests
            .borrow_mut()
            .push((request.label, request.words));
        self.server.call(client, request, target)
    }

    fn tell_of_ends(&self) {
        self.server.tell_of_ends();
    }
}

/// A clock whose time goes on only while somebody sleeps, or waits for a `ping`.
struct MovingClock(Rc<Cell<u64>>);

impl Server for MovingClock {
    type Request = clock::Request;

    fn request(
        &mut self,
        request: clock::Request,
        _: &mut Call<'_, clock::Request>,
    ) -> Result<Outcome<clock::Answer>, Error> {
        let time = self.0.get();
        let nanoseconds = u32::try_from(time % 1_000 * 1_000_000).unwrap();
        Ok(Outcome::Answer(match request {
            clock::Request::Now => {
                clock::Answer::Now(Moment::new(time / 1_000, nanoseconds.into()).unwrap())
            }
            clock::Request::Sleep { milliseconds } => {
                self.0.set(time + u64::from(milliseconds));
                clock::Answer::Sleep
            }
            _ => return Err(Error::UnknownOperation),
        }))
    }
}

/// A network where everything works.
pub const READY: State = State::Ready(Addresses {
    own: Ipv4Addr::new(10, 0, 2, 15),
    network_bits: 24,
    router: Some(OTHER),
    name_server: Some(Ipv4Addr::new(10, 0, 2, 3)),
});

/// A computer with a network, and `/home` with a file `old`.
pub struct Online {
    pub world: World,
    pub tap: &'static Tap,
}

/// What `old` contains.
pub const OLD: &str = "the old text\n";

impl Online {
    pub fn new(site: impl FnMut(End, &str) -> Reply + 'static) -> Self {
        Self::with(World::new(), site)
    }

    pub fn with(world: World, site: impl FnMut(End, &str) -> Reply + 'static) -> Self {
        let time = Rc::new(Cell::new(1_782_604_800_400));
        world.end(4);
        let clock = keep(StandIn::new(MovingClock(Rc::clone(&time))));
        world.add_server(9, clock::SERVICE, clock);
        let tap = start(world.root, NET, time, site);
        world.add_server(NET, network::SERVICE, tap);
        world.write("/home/old", OLD.as_bytes());
        Self { world, tap }
    }

    /// Always answers with these bytes.
    pub fn saying(bytes: impl AsRef<[u8]>) -> Self {
        let bytes = bytes.as_ref().to_vec();
        Self::new(move |_, _| reply(&bytes))
    }

    pub fn net(&self) -> std::cell::RefMut<'_, Net<ServerCalls>> {
        self.tap.server.server()
    }

    /// Lets a name have this address.
    pub fn name(&self, name: &str, addresses: &[[u8; 4]]) {
        let addresses = addresses.iter().map(|one| Ipv4Addr::from(*one)).collect();
        self.net().names.insert(name.into(), Ok(addresses));
    }

    /// Runs a tool whose output is text.
    pub fn run(&self, line: &str) -> Ran {
        let ran = self.world.run(line);
        self.check_manners(line);
        ran
    }

    /// Runs a tool, and returns the result, the output and the messages.
    pub fn run_bytes(&self, line: &str) -> (u64, Vec<u8>, String) {
        let ran = self.world.run_line(&Line::read(line));
        self.check_manners(line);
        ran
    }

    /// Checks what holds after every line.
    fn check_manners(&self, line: &str) {
        assert!(!self.net().hangs, "{line}: it waits for ever");
    }

    /// Checks that a line fails: the result is 1, `stdout` is empty, and a message of this tool
    /// says why.
    #[track_caller]
    pub fn fails(&self, line: &str) -> String {
        let (result, out, errors) = self.run_bytes(line);
        let tool = line.split(' ').next().unwrap();
        assert_eq!((result, out.as_slice()), (1, &b""[..]), "{line}: {errors}");
        assert!(errors.starts_with(&format!("{tool}: ")), "{line}: {errors}");
        errors
    }

    /// Returns what was asked in each connection: address, port and the first line.
    pub fn asked(&self) -> Vec<String> {
        let net = self.net();
        let connections = net.connections.iter();
        connections
            .map(|one| {
                let sent = String::from_utf8(one.sent.clone()).unwrap();
                format!("{} {}", one.to, sent.lines().next().unwrap_or_default())
            })
            .collect()
    }
}

/// Makes a server that nobody can find yet.
pub fn start(
    root: &'static StandIn<RootStandIn>,
    number: u64,
    time: Rc<Cell<u64>>,
    site: impl FnMut(End, &str) -> Reply + 'static,
) -> &'static Tap {
    let calls = Root::with_calls(root.client(number));
    keep(Tap {
        server: StandIn::new(Net {
            clients: Clients::new(calls, root.notification()).unwrap(),
            state: Ok(READY),
            card: Ok((1_234, 567)),
            names: BTreeMap::new(),
            looked_up: Vec::new(),
            ping: Box::new(|_| Ok(231)),
            pinged: Vec::new(),
            site: Box::new(site),
            refusal: None,
            connections: Vec::new(),
            hangs: false,
            takes: u64::MAX,
            listeners: Vec::new(),
            time,
        }),
        requests: RefCell::default(),
    })
}
