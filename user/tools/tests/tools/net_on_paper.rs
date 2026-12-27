//! A stand-in for `net`, whose other computers say what a test has written down.

use std::cell::Cell;
use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::rc::Rc;

use protocol::clock::{self, Moment};
use protocol::memory::Pages;
use protocol::network::{self, Addresses, Answer, End, NO_NETWORK, Request, State};
use protocol::network_cards::CardNumber;
use protocol::{Error, TypedRequest, streams};
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};
use runtime::stand_in::StandIn;

use crate::world::{ServerCalls, World, keep};

/// The computer that most tests ask.
pub const OTHER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);

/// The number of the server. The tests of `log` have number 6.
pub const NET: u64 = 7;

/// What another computer does with one connection.
#[derive(Clone, Debug)]
pub struct Served {
    /// With which error `connect` fails.
    pub refusal: Option<Error>,
    /// What each `read` returns. An empty one would be the end.
    pub pieces: VecDeque<Vec<u8>>,
    /// What comes after that.
    pub end: Result<(), Error>,
}

/// Sends these pieces, and ends the connection.
pub fn pieces(pieces: &[&str]) -> Served {
    Served {
        refusal: None,
        pieces: pieces
            .iter()
            .filter(|piece| !piece.is_empty())
            .map(|piece| piece.as_bytes().into())
            .collect(),
        end: Ok(()),
    }
}

/// Does the same with one piece.
pub fn text(text: &str) -> Served {
    pieces(&[text])
}

impl Served {
    /// Breaks off with this error, and does not end properly.
    pub fn then(mut self, error: Error) -> Self {
        self.end = Err(error);
        self
    }

    pub fn refused(error: Error) -> Self {
        Self {
            refusal: Some(error),
            ..text("")
        }
    }
}

/// The server.
pub struct Net<C: RootCalls> {
    clients: Clients<(), 8, C>,
    pub state: State,
    /// How many bytes were received and sent, or why there is no answer.
    pub card: Result<(u64, u64), Error>,
    /// Names with their addresses. All others do not exist.
    pub names: Vec<(&'static str, Result<Vec<Ipv4Addr>, Error>)>,
    /// The next answers to `ping`, and how many thousandths of a second pass before each.
    pub pings: VecDeque<(Result<u64, Error>, u64)>,
    /// What happens to the next connections.
    pub others: VecDeque<Served>,
    /// To where somebody has connected.
    pub connected: Vec<End>,
    /// What was sent through each connection.
    pub sent: Vec<String>,
    /// How many connections are open.
    pub open: usize,
    /// Every `ping`: the address, how many bytes, and for how long it can wait.
    pub pinged: Vec<(Ipv4Addr, u64, u64)>,
    /// With which error it refuses every request.
    pub refusal: Option<Error>,
    /// The time, in thousandths of a second.
    time: Rc<Cell<u64>>,
}

type Both = Either<Request, streams::Request>;

impl<C: RootCalls> Net<C> {
    fn answer(&mut self, request: Request, call: &Call<'_, Both>) -> Result<Answer, Error> {
        let client = call.client();
        Ok(match request {
            Request::Buffer => {
                let pages = Pages::new(network::BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::State => Answer::State(self.state),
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
                let wrong = Error::InvalidArgument(protocol::Argument::Word1);
                if !network::is_name(&name) {
                    return Err(wrong);
                }
                let name = String::from_utf8(name).unwrap();
                let known = self.names.iter().find(|(known, _)| *known == name);
                let found = match (name.parse(), known) {
                    (Ok(address), _) => vec![address],
                    (_, Some((_, found))) => found.clone()?,
                    _ => return Err(Error::NotFound),
                };
                let bytes: Vec<_> = found.iter().copied().map(network::to_buffer).collect();
                buffer.write(0, bytes.as_flattened()).unwrap();
                Answer::LookUp {
                    count: found.len() as u64,
                }
            }
            Request::Ping {
                host,
                bytes,
                milliseconds,
            } => {
                self.pinged.push((host.get(), bytes, milliseconds));
                let (answer, pause) = self.pings.pop_front().unwrap();
                self.time.set(self.time.get() + pause);
                Answer::Ping {
                    microseconds: answer?,
                }
            }
            Request::Connect { host, port } => {
                let address = host.get();
                self.connected.push(End { address, port });
                let refusal = self.others.front().unwrap().refusal;
                if let Some(error) = refusal {
                    self.others.pop_front();
                    return Err(error);
                }
                assert_eq!(self.open, 0, "there is a connection already");
                self.open += 1;
                self.sent.push(String::new());
                Answer::Connect {
                    stream: self.sent.len() as u64,
                }
            }
            request => panic!("no tool needs {request:?}"),
        })
    }

    fn stream_answer(
        &mut self,
        request: streams::Request,
        call: &Call<'_, Both>,
    ) -> Result<streams::Answer, Error> {
        use streams::{Answer, Request};
        let client = call.client();
        let last = self.sent.len() as u64;
        Ok(match request {
            Request::Buffer => {
                let pages = Pages::new(network::BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Request::Read { stream, most } => {
                assert_eq!((stream, self.open), (last, 1));
                let other = self.others.front_mut().unwrap();
                let Some(mut piece) = other.pieces.pop_front() else {
                    other.end?;
                    return Ok(Answer::Read { count: 0 });
                };
                let most = usize::try_from(most).unwrap();
                if piece.len() > most {
                    other.pieces.push_front(piece.split_off(most));
                }
                self.clients.buffer(client)?.write(0, &piece).unwrap();
                Answer::Read {
                    count: piece.len() as u64,
                }
            }
            Request::Write { stream, count } => {
                assert_eq!((stream, self.open), (last, 1));
                // The rest has to be sent again.
                let count = count.min(1_000);
                let mut bytes = vec![0; usize::try_from(count).unwrap()];
                self.clients.buffer(client)?.read(0, &mut bytes).unwrap();
                let sent = self.sent.last_mut().unwrap();
                sent.push_str(&String::from_utf8(bytes).unwrap());
                Answer::Write { count }
            }
            Request::Close { stream } => {
                assert_eq!((stream, self.open), (last, 1));
                self.open = 0;
                self.others.pop_front();
                Answer::Close
            }
            request => panic!("no tool needs {request:?}"),
        })
    }
}

impl<C: RootCalls> Server for Net<C> {
    type Request = Both;

    fn request(
        &mut self,
        request: Both,
        call: &mut Call<'_, Both>,
    ) -> Result<Outcome<<Both as TypedRequest>::Answer>, Error> {
        if let Some(error) = self.refusal {
            return Err(error);
        }
        Ok(Outcome::Answer(match request {
            Either::First(request) => Either::First(self.answer(request, call)?),
            Either::Second(request) => Either::Second(self.stream_answer(request, call)?),
        }))
    }

    fn signal(&mut self, _: u64, _: &mut Context<'_, Both>) {
        self.clients.forget_ended(|_, ()| {});
    }
}

/// A clock whose time goes on only while somebody sleeps, or waits for a `ping`.
pub struct MovingClock {
    time: Rc<Cell<u64>>,
    /// For how long somebody wanted to sleep.
    pub pauses: Vec<u32>,
}

impl Server for MovingClock {
    type Request = clock::Request;

    fn request(
        &mut self,
        request: clock::Request,
        _: &mut Call<'_, clock::Request>,
    ) -> Result<Outcome<clock::Answer>, Error> {
        let time = self.time.get();
        Ok(Outcome::Answer(match request {
            clock::Request::Now => {
                clock::Answer::Now(Moment::new(time / 1_000, time % 1_000 * 1_000_000).unwrap())
            }
            clock::Request::Sleep { milliseconds } => {
                self.pauses.push(milliseconds);
                self.time.set(time + u64::from(milliseconds));
                clock::Answer::Sleep
            }
            request => panic!("no tool needs {request:?}"),
        }))
    }
}

/// A computer with a network.
pub struct Online {
    pub world: World,
    pub net: &'static StandIn<Net<ServerCalls>>,
    pub clock: &'static StandIn<MovingClock>,
}

/// The state of a network where everything works, as in QEMU.
pub const READY: State = State::Ready(Addresses {
    own: Ipv4Addr::new(10, 0, 2, 15),
    network_bits: 24,
    router: Some(OTHER),
    name_server: Some(Ipv4Addr::new(10, 0, 2, 3)),
});

impl Online {
    pub fn new() -> Self {
        Self::with(World::new())
    }

    /// Adds the network to a computer.
    pub fn with(world: World) -> Self {
        let time = Rc::new(Cell::new(1_782_604_800_900));
        let root = Root::with_calls(world.root.client(NET));
        let net = keep(StandIn::new(Net {
            clients: Clients::new(root, world.root.notification()).unwrap(),
            state: READY,
            card: Ok((1_234, 567)),
            names: Vec::new(),
            pings: VecDeque::new(),
            others: VecDeque::new(),
            connected: Vec::new(),
            sent: Vec::new(),
            open: 0,
            pinged: Vec::new(),
            refusal: None,
            time: Rc::clone(&time),
        }));
        world.add_server(NET, network::SERVICE, net);
        let clock = keep(StandIn::new(MovingClock {
            time,
            pauses: Vec::new(),
        }));
        world.end(4);
        // In a world with a stick, 8 is `stick`.
        world.add_server(9, clock::SERVICE, clock);
        Self { world, net, clock }
    }

    /// Has these connections, one after the other.
    pub fn serving(others: impl IntoIterator<Item = Served>) -> Self {
        let online = Self::new();
        online.serve(others);
        online
    }

    /// Adds connections.
    pub fn serve(&self, others: impl IntoIterator<Item = Served>) {
        self.net.server().others.extend(others);
    }

    /// Takes the card away.
    pub fn without_network(&self, state: State) {
        let mut net = self.net.server();
        net.state = state;
        if state == State::NoCard {
            net.card = Err(NO_NETWORK);
        }
    }

    /// Checks that all connections were used, and closed.
    #[track_caller]
    pub fn check_closed(&self) {
        let net = self.net.server();
        assert_eq!((net.open, net.others.len()), (0, 0));
    }
}
