//! Protocol 17: connections to other computers. The server `net` serves it, next to protocol 5,
//! with which a program reads from a connection and writes to it.
//!
//! `docs/spec/network.md` specifies it.

use core::fmt;
use core::net::Ipv4Addr;
use core::num::{NonZeroU16, NonZeroU64};

use crate::common::{BUFFER, Buffer, DESCRIBE, Description};
use crate::error::{Argument, Error, Failure, own_error};
use crate::message::{Message, TypedAnswer, TypedRequest};
use crate::network_cards::CardNumber;

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(17).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::MIN;

/// The name of the service for `connect`, `look_up` and `ping`.
pub const SERVICE: &str = "network";

/// The name of the service for `listen` and `accept`. It leads to the same server.
pub const LISTEN_SERVICE: &str = "network-listen";

/// The number of [`Request::Connect`].
pub const CONNECT: u16 = 16;

/// The number of [`Request::Finish`].
pub const FINISH: u16 = 17;

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 18;

/// The number of [`Request::Accept`].
pub const ACCEPT: u16 = 19;

/// The number of [`Request::StopListening`].
pub const STOP_LISTENING: u16 = 20;

/// The number of [`Request::Ends`].
pub const ENDS: u16 = 21;

/// The number of [`Request::LookUp`].
pub const LOOK_UP: u16 = 22;

/// The number of [`Request::Ping`].
pub const PING: u16 = 23;

/// The number of [`Request::State`].
pub const STATE: u16 = 24;

/// The number of [`Request::Card`].
pub const CARD: u16 = 25;

/// There is no card, no cable, or no address yet. Or the connection has ended because of that.
pub const NO_NETWORK: Error = own_error(100);

/// The other computer does not want this connection.
pub const REFUSED: Error = own_error(101);

/// The other computer has not answered in time.
pub const TIMED_OUT: Error = own_error(102);

/// The other computer has broken the connection off.
pub const RESET: Error = own_error(103);

/// No name server could answer the question.
pub const NO_ANSWER: Error = own_error(104);

/// How many Pages the buffer has.
pub const BUFFER_PAGES: u64 = 16;

/// The most programs that can be clients at once.
pub const MAX_CLIENTS: usize = 32;

/// The most programs that can wait for an answer at once.
pub const MAX_WAITING: usize = 30;

/// The most of these that can wait for a name.
pub const MAX_LOOK_UPS: usize = 8;

/// The most of these that can wait for a `ping`.
pub const MAX_PINGS: usize = 8;

/// The most connections of one program.
pub const MAX_OWN_CONNECTIONS: usize = 16;

/// The most connections together.
pub const MAX_CONNECTIONS: usize = 32;

/// The most connections from outside together.
pub const MAX_FROM_OUTSIDE: usize = 16;

/// The most listeners of one program.
pub const MAX_OWN_LISTENERS: usize = 2;

/// The most listeners together.
pub const MAX_LISTENERS: usize = 4;

/// The most connections that can wait for one listener.
pub const MAX_PENDING: usize = 4;

/// The most bytes that can wait in one connection, in each direction.
pub const MAX_BYTES: usize = 65_535;

/// The most characters of a name, without a dot at its end.
pub const MAX_NAME: usize = 253;

/// The most characters of one part of a name.
const MAX_PART: usize = 63;

/// The highest length in [`Request::LookUp`]: the longest name with a dot at its end.
const MAX_LENGTH: u64 = 254;

/// The most addresses in one [`Answer::LookUp`].
pub const MAX_ADDRESSES: u64 = 4;

/// The most bytes in one [`Request::Ping`].
pub const MAX_PING_BYTES: u64 = 548;

/// The longest time for one [`Request::Ping`], in thousandths of a second.
pub const MAX_PING_TIME: u64 = 10_000;

/// Where the number of bits starts in word 2 of [`Answer::State`].
const BITS_SHIFT: u32 = 32;

/// Turns an address into a word, with its first part in the highest byte.
fn word_from(address: Ipv4Addr) -> u64 {
    u64::from(u32::from(address))
}

/// Undoes [`word_from`]. Returns `None` from 2^32 on.
fn address_from(word: u64) -> Option<Ipv4Addr> {
    u32::try_from(word).ok().map(Ipv4Addr::from)
}

/// Undoes [`word_from`], if 0 means that there is none.
fn optional_address(word: u64) -> Result<Option<Ipv4Addr>, Failure> {
    let address = address_from(word).ok_or(Failure::Malformed)?;
    Ok(Some(address).filter(|address| !address.is_unspecified()))
}

/// Reads a port. Returns `None` for 0 and above 65,535.
fn port_from(word: u64) -> Option<NonZeroU16> {
    u16::try_from(word).ok().and_then(NonZeroU16::new)
}

/// Returns the 4 bytes with which an address lies in the buffer after [`Request::LookUp`]. The
/// lowest one is first, so this is not [`Ipv4Addr::octets`].
///
/// # Examples
/// ```
/// use core::net::Ipv4Addr;
/// use protocol::network::{from_buffer, to_buffer};
///
/// let address = Ipv4Addr::new(10, 0, 2, 15);
/// assert_eq!(to_buffer(address), [15, 2, 0, 10]);
/// assert_eq!(from_buffer([15, 2, 0, 10]), address);
/// ```
#[must_use]
pub fn to_buffer(address: Ipv4Addr) -> [u8; 4] {
    u32::from(address).to_le_bytes()
}

/// Undoes [`to_buffer`].
#[must_use]
pub fn from_buffer(bytes: [u8; 4]) -> Ipv4Addr {
    u32::from_le_bytes(bytes).into()
}

/// Reports whether a text can be the name in [`Request::LookUp`]: parts with 1 to 63 characters
/// from `a` to `z`, `A` to `Z`, `0` to `9`, `-` and `_`, with dots between them, and at most
/// [`MAX_NAME`] characters. A dot at the end is allowed. An address is such a name too.
///
/// # Examples
/// ```
/// use protocol::network::is_name;
///
/// assert!(is_name(b"example.org") && is_name(b"example.org.") && is_name(b"10.0.2.2"));
/// assert!(!is_name(b"example..org") && !is_name(b".") && !is_name(b"two words"));
/// ```
#[must_use]
pub fn is_name(text: &[u8]) -> bool {
    let name = text.strip_suffix(b".").unwrap_or(text);
    let is_allowed = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    let is_part = |part: &[u8]| (1..=MAX_PART).contains(&part.len()) && part.iter().all(is_allowed);
    name.len() <= MAX_NAME && name.split(|byte| *byte == b'.').all(is_part)
}

/// The address of a single computer, as far as that can be seen without knowing the own network:
/// not one of 0.0.0.0/8 and 127.0.0.0/8, and none from 224.0.0.0 on.
///
/// The server also refuses its own address, and that of all computers in its network.
///
/// # Examples
/// ```
/// use core::net::Ipv4Addr;
/// use protocol::network::Host;
///
/// let address = Ipv4Addr::new(10, 0, 2, 2);
/// assert_eq!(Host::new(address).map(Host::get), Some(address));
/// assert_eq!(Host::new(Ipv4Addr::LOCALHOST), None);
/// assert_eq!(Host::new(Ipv4Addr::BROADCAST), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Host(Ipv4Addr);

impl Host {
    /// Returns `None` if `net` opens no connections to this address.
    #[must_use]
    pub const fn new(address: Ipv4Addr) -> Option<Self> {
        match address.octets() {
            [0 | 127 | 224..=255, ..] => None,
            _ => Some(Self(address)),
        }
    }

    /// Returns the address.
    #[must_use]
    pub const fn get(self) -> Ipv4Addr {
        self.0
    }

    /// Reads word 1 of a request.
    fn from_word(word: u64) -> Result<Self, Error> {
        let host = address_from(word).and_then(Self::new);
        host.ok_or(Error::InvalidArgument(Argument::Word1))
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One end of a connection.
///
/// # Examples
/// ```
/// use core::net::Ipv4Addr;
/// use core::num::NonZeroU16;
/// use protocol::network::End;
///
/// let port = NonZeroU16::new(80).unwrap();
/// let end = End { address: Ipv4Addr::new(10, 0, 2, 2), port };
/// assert_eq!(end.to_string(), "10.0.2.2:80");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct End {
    /// The address of the computer.
    pub address: Ipv4Addr,
    /// The port there.
    pub port: NonZeroU16,
}

impl End {
    /// Returns the two words of an answer.
    fn words(self) -> [u64; 2] {
        [word_from(self.address), self.port.get().into()]
    }

    /// Undoes [`End::words`].
    fn from_words([address, port]: [u64; 2]) -> Result<Self, Failure> {
        Ok(Self {
            address: address_from(address).ok_or(Failure::Malformed)?,
            port: port_from(port).ok_or(Failure::Malformed)?,
        })
    }
}

impl fmt::Display for End {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.address, self.port)
    }
}

/// Whether there is a network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    /// There is no card.
    NoCard,
    /// The card has no cable.
    NoCable,
    /// There is no address yet.
    NoAddress,
    /// Everything works.
    Ready(Addresses),
}

/// What `net` has got by DHCP.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Addresses {
    /// The own address, which is never 0.0.0.0.
    pub own: Ipv4Addr,
    /// How many of its bits name the network, up to 32.
    pub network_bits: u8,
    /// The address of the router, if there is one.
    pub router: Option<Ipv4Addr>,
    /// The address of the first name server, if there is one.
    pub name_server: Option<Ipv4Addr>,
}

impl State {
    /// Returns the words of the answer.
    fn words(self) -> [u64; 4] {
        match self {
            Self::NoCard => [0; 4],
            Self::NoCable => [1, 0, 0, 0],
            Self::NoAddress => [2, 0, 0, 0],
            Self::Ready(addresses) => {
                let Addresses {
                    own,
                    network_bits,
                    router,
                    name_server,
                } = addresses;
                [
                    3,
                    word_from(own) | (u64::from(network_bits) << BITS_SHIFT),
                    router.map_or(0, word_from),
                    name_server.map_or(0, word_from),
                ]
            }
        }
    }

    /// Undoes [`State::words`].
    fn from_words(words: [u64; 4]) -> Result<Self, Failure> {
        match words {
            [0, 0, 0, 0] => Ok(Self::NoCard),
            [1, 0, 0, 0] => Ok(Self::NoCable),
            [2, 0, 0, 0] => Ok(Self::NoAddress),
            [3, own, router, name_server] => {
                let network_bits = u8::try_from(own >> BITS_SHIFT).ok();
                let network_bits = network_bits.filter(|bits| *bits <= 32);
                let own = optional_address(own & u64::from(u32::MAX))?;
                Ok(Self::Ready(Addresses {
                    own: own.ok_or(Failure::Malformed)?,
                    network_bits: network_bits.ok_or(Failure::Malformed)?,
                    router: optional_address(router)?,
                    name_server: optional_address(name_server)?,
                }))
            }
            _ => Err(Failure::Malformed),
        }
    }
}

/// Everything that a client can ask.
///
/// # Examples
/// ```
/// use core::net::Ipv4Addr;
/// use core::num::NonZeroU16;
/// use protocol::TypedRequest;
/// use protocol::network::{Host, Request};
///
/// // Step 2 of the example in the specification.
/// let host = Host::new(Ipv4Addr::new(10, 0, 2, 2)).unwrap();
/// let port = NonZeroU16::new(80).unwrap();
/// let message = Request::Connect { host, port }.encode();
/// assert_eq!((message.label, message.words), (0x11_0010, [0x0a00_0202, 80, 0, 0]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Asks for the buffer of the caller.
    Buffer,
    /// Opens a connection. Waits.
    Connect {
        /// The other computer.
        host: Host,
        /// The port there.
        port: NonZeroU16,
    },
    /// Says that nothing more will be sent.
    Finish {
        /// The number of the stream.
        stream: u64,
    },
    /// Lets others connect to a port.
    Listen {
        /// The port.
        port: NonZeroU16,
    },
    /// Takes the next connection from outside. Waits.
    Accept {
        /// The number of the listener.
        listener: u64,
    },
    /// Ends a listener.
    StopListening {
        /// Its number.
        listener: u64,
    },
    /// Asks between which addresses a connection is.
    Ends {
        /// The number of the stream.
        stream: u64,
    },
    /// Finds the addresses for a name. Waits.
    LookUp {
        /// The length of the name at the start of the buffer, from 1 to 254. The server checks
        /// the name itself, with [`is_name`].
        length: u64,
    },
    /// Measures how long an answer takes. Waits.
    Ping {
        /// The other computer.
        host: Host,
        /// How many bytes, up to [`MAX_PING_BYTES`].
        bytes: u64,
        /// How many thousandths of a second to wait at most, from 1 to [`MAX_PING_TIME`].
        milliseconds: u64,
    },
    /// Asks whether there is a network.
    State,
    /// Asks which card there is, and how much went through it.
    Card,
}

/// What the server answers on success, with one variant for each [`Request`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
    /// The buffer of the caller.
    Buffer(Buffer),
    /// The connection is open.
    Connect {
        /// The number of its stream.
        stream: u64,
    },
    /// The other computer reads the end after the last byte.
    Finish,
    /// Others can connect to the port.
    Listen {
        /// The number of the listener, which is never that of a stream.
        listener: u64,
    },
    /// Somebody has connected.
    Accept {
        /// The number of the stream.
        stream: u64,
        /// The other computer, and its port.
        other: End,
    },
    /// The listener is gone.
    StopListening,
    /// Between which addresses the connection is.
    Ends {
        /// This computer.
        own: End,
        /// The other one.
        other: End,
    },
    /// The addresses are at the start of the buffer. [`from_buffer`] reads them.
    LookUp {
        /// How many there are, from 1 to [`MAX_ADDRESSES`].
        count: u64,
    },
    /// The answer has arrived.
    Ping {
        /// How many millionths of a second it took.
        microseconds: u64,
    },
    /// Whether there is a network.
    State(State),
    /// The card, and what went through it since it has arrived.
    Card {
        /// Its number.
        card: CardNumber,
        /// How many bytes have arrived.
        received: u64,
        /// How many bytes were sent.
        sent: u64,
    },
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match *self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Buffer => (BUFFER, [0; 4]),
            Self::Connect { host, port } => {
                (CONNECT, [word_from(host.get()), port.get().into(), 0, 0])
            }
            Self::Finish { stream } => (FINISH, [stream, 0, 0, 0]),
            Self::Listen { port } => (LISTEN, [port.get().into(), 0, 0, 0]),
            Self::Accept { listener } => (ACCEPT, [listener, 0, 0, 0]),
            Self::StopListening { listener } => (STOP_LISTENING, [listener, 0, 0, 0]),
            Self::Ends { stream } => (ENDS, [stream, 0, 0, 0]),
            Self::LookUp { length } => (LOOK_UP, [length, 0, 0, 0]),
            Self::Ping {
                host,
                bytes,
                milliseconds,
            } => (PING, [word_from(host.get()), bytes, milliseconds, 0]),
            Self::State => (STATE, [0; 4]),
            Self::Card => (CARD, [0; 4]),
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let none = |request| message.arguments().map(|[]| request);
        let wrong = Error::InvalidArgument;
        match message.operation(NUMBER)? {
            DESCRIBE => none(Self::Describe),
            BUFFER => none(Self::Buffer),
            CONNECT => {
                let [host, port] = message.arguments()?;
                Ok(Self::Connect {
                    host: Host::from_word(host)?,
                    port: port_from(port).ok_or(wrong(Argument::Word2))?,
                })
            }
            FINISH => message.arguments().map(|[stream]| Self::Finish { stream }),
            LISTEN => {
                let [port] = message.arguments()?;
                let port = port_from(port).ok_or(wrong(Argument::Word1))?;
                Ok(Self::Listen { port })
            }
            ACCEPT => {
                let [listener] = message.arguments()?;
                Ok(Self::Accept { listener })
            }
            STOP_LISTENING => {
                let [listener] = message.arguments()?;
                Ok(Self::StopListening { listener })
            }
            ENDS => message.arguments().map(|[stream]| Self::Ends { stream }),
            LOOK_UP => {
                let [length] = message.arguments()?;
                if !(1..=MAX_LENGTH).contains(&length) {
                    return Err(wrong(Argument::Word1));
                }
                Ok(Self::LookUp { length })
            }
            PING => {
                let [host, bytes, milliseconds] = message.arguments()?;
                let host = Host::from_word(host)?;
                if bytes > MAX_PING_BYTES {
                    return Err(wrong(Argument::Word2));
                }
                if !(1..=MAX_PING_TIME).contains(&milliseconds) {
                    return Err(wrong(Argument::Word3));
                }
                Ok(Self::Ping {
                    host,
                    bytes,
                    milliseconds,
                })
            }
            STATE => none(Self::State),
            CARD => none(Self::Card),
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        let words = match *self {
            Self::Describe { version } => {
                return Description {
                    protocol: NUMBER,
                    version,
                }
                .encode();
            }
            Self::Buffer(buffer) => return buffer.encode(),
            Self::Connect { stream } => [stream, 0, 0, 0],
            Self::Listen { listener } => [listener, 0, 0, 0],
            Self::Accept { stream, other } => {
                let [address, port] = other.words();
                [stream, address, port, 0]
            }
            Self::Ends { own, other } => {
                let ([address, port], [other_address, other_port]) = (own.words(), other.words());
                [address, port, other_address, other_port]
            }
            Self::LookUp { count } => [count, 0, 0, 0],
            Self::Ping { microseconds } => [microseconds, 0, 0, 0],
            Self::State(state) => state.words(),
            Self::Card {
                card,
                received,
                sent,
            } => [card.get(), received, sent, 0],
            Self::Finish | Self::StopListening => [0; 4],
        };
        Message::success(words)
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        let done = |answer| message.results().map(|[]| answer);
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Connect { .. } => {
                let [stream] = message.results()?;
                Ok(Self::Connect { stream })
            }
            Request::Finish { .. } => done(Self::Finish),
            Request::Listen { .. } => {
                let [listener] = message.results()?;
                Ok(Self::Listen { listener })
            }
            Request::Accept { .. } => {
                let [stream, address, port] = message.results()?;
                let other = End::from_words([address, port])?;
                Ok(Self::Accept { stream, other })
            }
            Request::StopListening { .. } => done(Self::StopListening),
            Request::Ends { .. } => {
                let [address, port, other_address, other_port] = message.results()?;
                Ok(Self::Ends {
                    own: End::from_words([address, port])?,
                    other: End::from_words([other_address, other_port])?,
                })
            }
            Request::LookUp { .. } => {
                let [count] = message.results()?;
                let is_right = (1..=MAX_ADDRESSES).contains(&count);
                is_right
                    .then_some(Self::LookUp { count })
                    .ok_or(Failure::Malformed)
            }
            Request::Ping { .. } => {
                let [microseconds] = message.results()?;
                Ok(Self::Ping { microseconds })
            }
            Request::State => State::from_words(message.results()?).map(Self::State),
            Request::Card => {
                let [card, received, sent] = message.results()?;
                let card = CardNumber::new(card).ok_or(Failure::Malformed)?;
                Ok(Self::Card {
                    card,
                    received,
                    sent,
                })
            }
        }
    }
}
