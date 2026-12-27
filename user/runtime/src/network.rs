//! Connections to other computers, as a client of the server [`net`](protocol::network).
//!
//! A connection is a [`Stream`], so it is read and written like a file, also without waiting. This
//! module adds [`Stream::finish`] and [`Stream::ends`], which only connections have.

use core::net::Ipv4Addr;
use core::num::NonZeroU16;

use abi::SlotName;
use protocol::network::{
    Answer, End, Host, LISTEN_SERVICE, MAX_ADDRESSES, NUMBER, Request, SERVICE, State, from_buffer,
};
use protocol::network_cards::CardNumber;
use protocol::{Argument, Error, Failure, Name, ProgramNumber, streams};

use crate::calls::SystemCalls;
use crate::links::{Link, Links};
use crate::root::RootCalls;
use crate::streams::Stream;

/// How many addresses [`Network::look_up`] can find at most.
pub const ADDRESSES: usize = 4;

const _: () = assert!(MAX_ADDRESSES == 4, "it is the limit of the protocol");

/// The network, as one of its clients sees it.
///
/// **If the server `net` crashes, this goes on with the next one.** `init` starts that one
/// after a moment, and until then there is [`Error::NotFound`]. All connections and listeners of
/// the last server are gone: every request for them fails with [`Error::Gone`], and never
/// reaches the next server. So a program that listens calls [`listen`](Self::listen) again then, and
/// also [`listen_to_streams`](Self::listen_to_streams).
///
/// # Errors
/// Every function can fail with these errors, and with those that `docs/spec/network.md` lists
/// for the request:
/// - [`Error::NotAllowed`] if this program may connect neither to `network` nor to
///   `network-listen`.
/// - [`Error::NotFound`] if the server does not run.
/// - [`Error::Gone`] if the server has ended during the request, or if somebody has a reference
///   to the buffer of the last server from [`Link::buffer`].
///
/// # Examples
/// ```no_run
/// use core::net::Ipv4Addr;
/// use core::num::NonZeroU16;
/// use runtime::network::Network;
///
/// # fn example(command: &runtime::command::Command) -> Result<(), protocol::Failure> {
/// let network = Network::new(command.links())?;
/// let mut places = [Ipv4Addr::UNSPECIFIED; 4];
/// for address in network.look_up("example.org", &mut places)? {
///     let connection = network.connect(*address, NonZeroU16::MIN)?;
///     connection.write(b"Hello!")?;
///     connection.finish()?;
///     let mut answer = [0; 512];
///     while connection.read(&mut answer)? > 0 {}
///     connection.close()?;
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Network<'a, C = SystemCalls> {
    /// The server.
    link: &'a Link<C>,
}

impl<C> Clone for Network<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C> Copy for Network<'_, C> {}

/// A port on which this program takes connections.
///
/// The value only names it. It stays open until [`stop`](Self::stop), or until this program or
/// the server ends.
#[derive(Debug)]
pub struct Listener<'a, C = SystemCalls> {
    /// The server.
    link: &'a Link<C>,
    /// The number of this server.
    server: ProgramNumber,
    /// The number of the listener there.
    number: u64,
}

/// A connection from outside.
#[derive(Debug)]
pub struct Accepted<'a, C = SystemCalls> {
    /// The connection.
    pub stream: Stream<'a, C>,
    /// The other computer, and its port.
    pub other: End,
}

/// The two ends of a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ends {
    /// This computer.
    pub own: End,
    /// The other one.
    pub other: End,
}

/// The network card, and what went through it since it has arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardNote {
    /// Its number.
    pub card: CardNumber,
    /// How many bytes have arrived.
    pub received: u64,
    /// How many bytes were sent.
    pub sent: u64,
}

/// Checks an address for a request, as the server would.
fn host(address: Ipv4Addr) -> Result<Host, Failure> {
    Host::new(address).ok_or(Error::InvalidArgument(Argument::Word1).into())
}

/// Returns the link to a service of `net`.
fn link<'a, C: RootCalls>(links: &'a Links<C>, service: &str) -> Result<&'a Link<C>, Failure> {
    links.get(Name::new(service).ok_or(Failure::Malformed)?)
}

impl<'a, C: RootCalls> Network<'a, C> {
    /// Finds out under which name this program may use the server: first `network`, and then
    /// `network-listen`. A program has only one connection to a server, so it never uses both.
    ///
    /// This works also if there is no server, or if neither name is allowed. The requests return
    /// that.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if the program uses too many other services.
    pub fn new(links: &'a Links<C>) -> Result<Self, Failure> {
        let first = link(links, SERVICE)?;
        let link = match first.reach() {
            Err(Failure::Error(Error::NotAllowed)) => link(links, LISTEN_SERVICE)?,
            _ => first,
        };
        Ok(Self { link })
    }

    /// Opens a connection. **Waits,** at most 30 seconds.
    ///
    /// # Errors
    /// Those of `connect`, such as [`REFUSED`](protocol::network::REFUSED).
    pub fn connect(&self, address: Ipv4Addr, port: NonZeroU16) -> Result<Stream<'a, C>, Failure> {
        let host = host(address)?;
        match self.ask(&Request::Connect { host, port })? {
            (Answer::Connect { stream }, server) => Ok(Stream::at(self.link, server, stream)),
            _ => Err(Failure::Malformed),
        }
    }

    /// Lets others connect to a port of this computer.
    ///
    /// # Errors
    /// Those of `listen`.
    pub fn listen(&self, port: NonZeroU16) -> Result<Listener<'a, C>, Failure> {
        match self.ask(&Request::Listen { port })? {
            (Answer::Listen { listener: number }, server) => Ok(Listener {
                link: self.link,
                server,
                number,
            }),
            _ => Err(Failure::Malformed),
        }
    }

    /// Says where this program hears that a connection is ready, after [`Stream::read_now`],
    /// [`Stream::write_now`] or [`Stream::ready`] has said "not yet". It counts for all connections of
    /// this program. The server signals once at the start.
    ///
    /// It has nothing to do with [`listen`](Self::listen).
    ///
    /// # Errors
    /// Those of `listen` in `docs/spec/streams.md`.
    pub fn listen_to_streams(&self, notification: SlotName) -> Result<(), Failure> {
        let request = streams::Request::Listen { notification };
        self.with_server(|server| self.link.ask_at(Some(server), &request))
            .map(drop)
    }

    /// Finds the addresses for a name, and puts them into `places`. Returns those that it has
    /// found, which is at least one. **Waits,** at most 10 seconds.
    ///
    /// # Errors
    /// Those of `look_up`.
    pub fn look_up<'p>(
        &self,
        name: &str,
        places: &'p mut [Ipv4Addr; ADDRESSES],
    ) -> Result<&'p [Ipv4Addr], Failure> {
        let length = u64::try_from(name.len()).unwrap_or(u64::MAX);
        let request = Request::LookUp { length };
        let ask = |server| {
            let is_written = self
                .link
                .with_buffer(NUMBER, |buffer| buffer.write(0, name.as_bytes()))?;
            // Such a name is longer than the longest one by far.
            is_written.map_err(|_| Error::InvalidArgument(Argument::Word1))?;
            let answer = self.link.ask_at(Some(server), &request)?;
            let mut bytes = [0; 4 * ADDRESSES];
            let is_read = self
                .link
                .with_buffer(NUMBER, |buffer| buffer.read(0, &mut bytes))?;
            is_read.map_err(|_| Failure::Malformed)?;
            Ok((answer, bytes))
        };
        let (Answer::LookUp { count }, bytes) = self.with_server(ask)? else {
            return Err(Failure::Malformed);
        };
        let (addresses, _) = bytes.as_chunks();
        for (place, bytes) in places.iter_mut().zip(addresses) {
            *place = from_buffer(*bytes);
        }
        // Decoding has checked that there are not more than fit.
        let count = usize::try_from(count).unwrap_or(ADDRESSES);
        places.get(..count).ok_or(Failure::Malformed)
    }

    /// Measures how long another computer takes to answer a packet with so many bytes. Returns
    /// millionths of a second. **Waits,** at most for this many thousandths of a second.
    ///
    /// # Errors
    /// Those of `ping`.
    pub fn ping(&self, address: Ipv4Addr, bytes: u64, milliseconds: u64) -> Result<u64, Failure> {
        let request = Request::Ping {
            host: host(address)?,
            bytes,
            milliseconds,
        };
        match self.ask(&request)? {
            (Answer::Ping { microseconds }, _) => Ok(microseconds),
            _ => Err(Failure::Malformed),
        }
    }

    /// Returns whether there is a network, and the addresses that belong to it.
    ///
    /// # Errors
    /// Only those that every function has.
    pub fn state(&self) -> Result<State, Failure> {
        match self.ask(&Request::State)? {
            (Answer::State(state), _) => Ok(state),
            _ => Err(Failure::Malformed),
        }
    }

    /// Returns the number of the network card, and how much went through it.
    ///
    /// # Errors
    /// [`NO_NETWORK`](protocol::network::NO_NETWORK) if there is no card.
    pub fn card(&self) -> Result<CardNote, Failure> {
        match self.ask(&Request::Card)? {
            (
                Answer::Card {
                    card,
                    received,
                    sent,
                },
                _,
            ) => Ok(CardNote {
                card,
                received,
                sent,
            }),
            _ => Err(Failure::Malformed),
        }
    }

    /// Sends a request that does not need anything from before. Returns also which server has
    /// answered.
    fn ask(&self, request: &Request) -> Result<(Answer, ProgramNumber), Failure> {
        self.with_server(|server| {
            let answer = self.link.ask_at(Some(server), request)?;
            Ok((answer, server))
        })
    }

    /// Does something with the server, and once more with the next one if the first has ended.
    fn with_server<T>(
        &self,
        work: impl Fn(ProgramNumber) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let server = self.link.reach()?;
        match work(server) {
            Err(Failure::Error(Error::Gone)) => {
                let next = self.link.reach()?;
                if next == server {
                    // `net` also says this if `random` is gone.
                    return Err(Error::Gone.into());
                }
                work(next)
            }
            result => result,
        }
    }
}

impl<'a, C: RootCalls> Listener<'a, C> {
    /// Takes the next connection from outside. **Waits** until there is one.
    ///
    /// # Errors
    /// Those of `accept`, and [`Error::Gone`] if the server has ended. Then
    /// [listen](Network::listen) again.
    pub fn accept(&self) -> Result<Accepted<'a, C>, Failure> {
        let listener = self.number;
        match self.ask(&Request::Accept { listener })? {
            Answer::Accept { stream, other } => Ok(Accepted {
                stream: Stream::at(self.link, self.server, stream),
                other,
            }),
            _ => Err(Failure::Malformed),
        }
    }

    /// Ends the listener. Connections that `accept` has returned go on.
    ///
    /// # Errors
    /// Those of `stop_listening`, and [`Error::Gone`] if the server has ended.
    pub fn stop(self) -> Result<(), Failure> {
        let listener = self.number;
        self.ask(&Request::StopListening { listener }).map(drop)
    }

    /// Sends a request about this listener.
    fn ask(&self, request: &Request) -> Result<Answer, Failure> {
        self.link.ask_at(Some(self.server), request)
    }
}

impl<C: RootCalls> Stream<'_, C> {
    /// Says that this program will send nothing more through a connection. The other computer
    /// reads the end after the last byte, and this program can still read.
    ///
    /// # Errors
    /// Those of [`Link::ask`], and `NotFound` if this program does not use the stream.
    pub fn finish(&self) -> Result<(), Failure> {
        let stream = self.number();
        self.ask(&Request::Finish { stream }).map(drop)
    }

    /// Returns between which addresses and ports a connection is.
    ///
    /// # Errors
    /// Those of [`Link::ask`], and `NotFound` if this program does not use the stream.
    pub fn ends(&self) -> Result<Ends, Failure> {
        let stream = self.number();
        match self.ask(&Request::Ends { stream })? {
            Answer::Ends { own, other } => Ok(Ends { own, other }),
            _ => Err(Failure::Malformed),
        }
    }
}
