//! The own address, from a DHCP server.
//!
//! The library has a client for DHCP too. This one is our own because of what the library's does
//! with answers that lie: it panics at some, and does not say which it has dropped. The library
//! still reads and writes the packets.

use alloc::vec;
use alloc::vec::Vec;
use core::net::Ipv4Addr;

use protocol::Error;
use protocol::network::Host;
use protocol::network_cards::CardNumber;
use runtime::reserve::has_memory;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::udp;
use smoltcp::wire::{
    DHCP_CLIENT_PORT, DHCP_SERVER_PORT, DhcpMessageType, DhcpPacket, DhcpRepr, EthernetAddress,
    IpAddress, IpEndpoint,
};

use crate::clock::SECOND;
use crate::number::half;
use crate::stack::{Place, Stack};

/// How many name servers `net` uses.
pub(crate) const MAX_NAME_SERVERS: usize = 3;

/// How long the client waits for an offer: first one second, then twice as long each time, up to
/// this many seconds.
const LONGEST_WAIT: u64 = 16;

/// How often it asks for an address that was offered, before it begins again.
const MOST_TRIES: u32 = 4;

/// How long it waits after a refusal, and if `random` does not answer. Otherwise a server that
/// offers and refuses without end would keep it busy.
const PAUSE: u64 = SECOND;

/// How long an address can be used if the server does not say it, in seconds.
const USUAL_LEASE: u64 = 3_600;

/// The usual shortest time between two attempts to keep an address, as RFC 2131 says.
const USUAL_STEP: u64 = 60 * SECOND;

/// The size of the smallest packet that every DHCP server takes. It is that of BOOTP, which is
/// older.
const SMALLEST: usize = 300;

/// How many bytes one packet can have, which is more than any that the client sends.
const LARGEST: usize = 576;

/// The numbers of the options that the client asks for and reads.
mod option {
    /// Which bits of the address name the network.
    pub(super) const MASK: u8 = 1;
    /// The routers.
    pub(super) const ROUTER: u8 = 3;
    /// The name servers.
    pub(super) const NAME_SERVERS: u8 = 6;
}

/// What a server has given to this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lease {
    /// The address and the router.
    pub(crate) place: Place,
    /// The name servers. Those that are there come first.
    pub(crate) name_servers: [Option<Host>; MAX_NAME_SERVERS],
}

/// What has changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    /// This computer has these addresses now.
    Got(Lease),
    /// It has none any more.
    Lost,
}

/// How far the client is.
#[derive(Clone, Copy, Debug)]
enum State {
    /// There is no card, or no cable.
    Off,
    /// It looks for a server.
    Looking {
        /// The number of its question, if it has asked.
        number: Option<u32>,
        /// How often it has asked.
        tries: u32,
        /// When it asks again.
        due: u64,
    },
    /// It has got an offer, and wants to have that.
    Asking {
        /// The number of its question.
        number: u32,
        /// The address that was offered.
        own: Host,
        /// The server.
        server: Host,
        /// How often it has asked.
        tries: u32,
        /// When it asks again.
        due: u64,
    },
    /// It has an address.
    Has {
        /// What it has got.
        lease: Lease,
        /// The server.
        server: Host,
        /// How long the address can be used in all.
        length: u64,
        /// The number of its question, if it has asked again.
        number: Option<u32>,
        /// When it asks again.
        due: u64,
        /// From when on it asks all servers, because its own one does not answer.
        rebind_at: u64,
        /// When the address cannot be used any more.
        ends_at: u64,
    },
}

/// The client.
#[derive(Debug)]
pub(crate) struct Dhcp {
    /// How far it is.
    state: State,
    /// The card, whose number goes into each question.
    card: Option<CardNumber>,
    /// For sending. What arrives never goes through it.
    socket: Option<SocketHandle>,
}

impl Dhcp {
    /// Does nothing yet.
    pub(crate) const fn new() -> Self {
        Self {
            state: State::Off,
            card: None,
            socket: None,
        }
    }

    /// Begins from the start, with this card.
    pub(crate) fn start(&mut self, card: CardNumber, stack: &mut Stack, now: u64) {
        self.stop(stack);
        self.card = Some(card);
        self.state = look_at(now);
    }

    /// Forgets everything.
    pub(crate) fn stop(&mut self, stack: &mut Stack) {
        self.state = State::Off;
        if let Some(socket) = self.socket.take() {
            stack.remove(socket);
        }
    }

    /// Returns what the client has got, if it has an address.
    pub(crate) const fn lease(&self) -> Option<Lease> {
        match self.state {
            State::Has { lease, .. } => Some(lease),
            _ => None,
        }
    }

    /// Returns the server, if it is asked directly at the moment.
    pub(crate) const fn wanted(&self) -> Option<Ipv4Addr> {
        match self.state {
            State::Has {
                server,
                number: Some(_),
                ..
            } => Some(server.get()),
            _ => None,
        }
    }

    /// Returns when [`act`](Self::act) has something to do.
    pub(crate) fn due(&self) -> Option<u64> {
        match self.state {
            State::Off => None,
            State::Looking { due, .. } | State::Asking { due, .. } => Some(due),
            State::Has { due, ends_at, .. } => Some(due.min(ends_at)),
        }
    }

    /// Lets the time of the address begin again, because nobody knows how much of it has passed. So
    /// it asks the server at once whether it can keep the address.
    pub(crate) const fn begin_again(&mut self, now: u64) {
        if let State::Has {
            length,
            due,
            rebind_at,
            ends_at,
            ..
        } = &mut self.state
        {
            *due = now;
            (*rebind_at, *ends_at) = limits(now, *length);
        }
    }

    /// Asks again if it is time for that.
    pub(crate) fn act(
        &mut self,
        stack: &mut Stack,
        now: u64,
        draw: impl FnOnce() -> Option<[u64; 4]>,
    ) -> Option<Change> {
        if self.due().is_none_or(|due| now < due) {
            return None;
        }
        // Each question has a number of its own.
        let fresh = |draw: Option<[u64; 4]>| draw.map(|[word, ..]| half(word));
        match self.state {
            State::Off => None,
            State::Looking { tries, .. } => {
                let number = fresh(draw());
                let wait = 1_u64.checked_shl(tries).unwrap_or(LONGEST_WAIT);
                let wait = wait.min(LONGEST_WAIT).saturating_mul(SECOND);
                let due = now.saturating_add(if number.is_some() { wait } else { PAUSE });
                self.state = State::Looking {
                    number,
                    tries: tries.saturating_add(u32::from(number.is_some())),
                    due,
                };
                if let Some(number) = number {
                    self.send(number, Question::Discover, stack);
                }
                None
            }
            State::Asking { tries, .. } if tries >= MOST_TRIES => {
                self.state = look_at(now);
                None
            }
            State::Asking {
                number,
                own,
                server,
                tries,
                ..
            } => {
                let wait = SECOND.saturating_mul(1_u64.checked_shl(tries).unwrap_or(1));
                self.state = State::Asking {
                    number,
                    own,
                    server,
                    tries: tries.saturating_add(1),
                    due: now.saturating_add(wait),
                };
                self.send(number, Question::Request { own, server }, stack);
                None
            }
            State::Has { ends_at, .. } if now >= ends_at => {
                self.state = look_at(now);
                Some(Change::Lost)
            }
            State::Has {
                lease,
                server,
                length,
                rebind_at,
                ends_at,
                ..
            } => {
                let number = fresh(draw());
                let limit = if now < rebind_at { rebind_at } else { ends_at };
                let step = limit.saturating_sub(now) / 2;
                // Short leases need shorter steps, but never more than one each second.
                let shortest = USUAL_STEP.min(length / 8).max(SECOND);
                let step = if number.is_some() {
                    step.max(shortest)
                } else {
                    PAUSE
                };
                self.state = State::Has {
                    lease,
                    server,
                    length,
                    number,
                    due: now
                        .saturating_add(step)
                        .min(limit.max(now.saturating_add(SECOND))),
                    rebind_at,
                    ends_at,
                };
                if let Some(number) = number {
                    let server = (now < rebind_at).then_some(server);
                    let own = lease.place.own;
                    self.send(number, Question::Renew { own, server }, stack);
                }
                None
            }
        }
    }

    /// Reads what a server says. Everything that does not answer the last question is dropped.
    pub(crate) fn receive(&mut self, from: Host, text: &[u8], now: u64) -> Option<Change> {
        let answer = Answer::read(from, text, self.card?)?;
        match self.state {
            State::Looking {
                number: Some(number),
                ..
            } if number == answer.number => {
                if answer.kind == DhcpMessageType::Offer {
                    self.state = State::Asking {
                        number,
                        own: answer.own?,
                        server: answer.server,
                        tries: 0,
                        due: now,
                    };
                }
                None
            }
            State::Asking {
                number,
                own,
                server,
                ..
            } if number == answer.number && server == answer.server => match answer.kind {
                DhcpMessageType::Ack if answer.own == Some(own) => self.take(&answer, now),
                DhcpMessageType::Nak => {
                    self.state = look_at(now.saturating_add(PAUSE));
                    None
                }
                _ => None,
            },
            State::Has {
                number: Some(number),
                lease,
                server,
                rebind_at,
                ..
            } if number == answer.number && (server == answer.server || now >= rebind_at) => {
                match answer.kind {
                    // With another address, all connections would end.
                    DhcpMessageType::Ack if answer.own == Some(lease.place.own) => {
                        self.take(&answer, now)
                    }
                    DhcpMessageType::Nak => {
                        self.state = look_at(now.saturating_add(PAUSE));
                        Some(Change::Lost)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Takes the address that a server has confirmed, if there is nothing wrong with it.
    fn take(&mut self, answer: &Answer, now: u64) -> Option<Change> {
        let lease = answer.lease()?;
        let length = answer.seconds.saturating_mul(SECOND);
        let renew_at = now.saturating_add(length / 2);
        let (rebind_at, ends_at) = limits(now, length);
        self.state = State::Has {
            lease,
            server: answer.server,
            length,
            number: None,
            due: renew_at,
            rebind_at,
            ends_at,
        };
        Some(Change::Got(lease))
    }

    /// Hands a question to the library.
    fn send(&mut self, number: u32, question: Question, stack: &mut Stack) {
        let Some(card) = self.card else {
            return;
        };
        let (kind, client, target) = match question {
            Question::Discover => (DhcpMessageType::Discover, None, None),
            Question::Request { .. } => (DhcpMessageType::Request, None, None),
            Question::Renew { own, server } => (DhcpMessageType::Request, Some(own), server),
        };
        let (requested, server) = match question {
            Question::Request { own, server } => (Some(own.get()), Some(server.get())),
            _ => (None, None),
        };
        let nobody = Ipv4Addr::UNSPECIFIED;
        let source = client.map_or(nobody, Host::get);
        let card = EthernetAddress(card.bytes());
        let text = DhcpRepr {
            message_type: kind,
            transaction_id: number,
            secs: 0,
            client_hardware_address: card,
            client_ip: source,
            your_ip: nobody,
            server_ip: nobody,
            router: None,
            subnet_mask: None,
            relay_agent_ip: nobody,
            broadcast: false,
            requested_ip: requested,
            client_identifier: Some(card),
            server_identifier: server,
            parameter_request_list: Some(&[option::MASK, option::ROUTER, option::NAME_SERVERS]),
            dns_servers: None,
            max_size: u16::try_from(LARGEST).ok(),
            lease_duration: None,
            renew_duration: None,
            rebind_duration: None,
            additional_options: &[],
        };
        let mut bytes = [0; LARGEST];
        let length = text.buffer_len().max(SMALLEST);
        if text
            .emit(&mut DhcpPacket::new_unchecked(&mut bytes))
            .is_err()
        {
            return;
        }
        let Some(bytes) = bytes.get(..length) else {
            return;
        };
        let target = target.map_or(Ipv4Addr::BROADCAST, Host::get);
        let mut to = udp::UdpMetadata::from(IpEndpoint {
            addr: IpAddress::Ipv4(target),
            port: DHCP_SERVER_PORT,
        });
        to.local_address = Some(IpAddress::Ipv4(source));
        // An old question that still waits is worth nothing any more.
        if let Some(socket) = self.socket.take() {
            stack.remove(socket);
        }
        if let Ok(mut socket) = make_udp_socket(LARGEST)
            && socket.bind(DHCP_CLIENT_PORT).is_ok()
            && socket.send_slice(bytes, to).is_ok()
        {
            self.socket = Some(stack.add(socket));
        }
    }
}

/// Returns when the client asks all servers, which is after seven eighths of the time, and when the
/// address cannot be used any more.
const fn limits(now: u64, length: u64) -> (u64, u64) {
    let ends_at = now.saturating_add(length);
    (ends_at.saturating_sub(length / 8), ends_at)
}

/// Returns the state in which the client looks for a server from this time on.
const fn look_at(due: u64) -> State {
    State::Looking {
        number: None,
        tries: 0,
        due,
    }
}

/// How much memory must be free in a row before a small socket is made.
const RESERVE: usize = 1 << 14;

/// Makes a socket that can send one packet with up to `size` bytes, and receives nothing.
///
/// # Errors
/// [`Error::LimitReached`] if there is no memory.
pub(crate) fn make_udp_socket(size: usize) -> Result<udp::Socket<'static>, Error> {
    if !has_memory(RESERVE) {
        return Err(Error::LimitReached);
    }
    let nothing = udp::PacketBuffer::new(Vec::new(), Vec::new());
    let one = udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY], vec![0; size]);
    Ok(udp::Socket::new(nothing, one))
}

/// What the client wants.
#[derive(Clone, Copy, Debug)]
enum Question {
    /// An offer from any server.
    Discover,
    /// The address that this server has offered.
    Request {
        /// The address.
        own: Host,
        /// The server.
        server: Host,
    },
    /// To keep its address.
    Renew {
        /// The address.
        own: Host,
        /// The server, or `None` for all.
        server: Option<Host>,
    },
}

/// What a server has said, as far as `net` wants to know it.
#[derive(Clone, Copy, Debug)]
struct Answer {
    /// The number of the question.
    number: u32,
    /// What kind of answer it is.
    kind: DhcpMessageType,
    /// The server, as it calls itself.
    server: Host,
    /// The address for this computer.
    own: Option<Host>,
    /// How many of its bits name the network.
    bits: Option<u8>,
    /// The router.
    router: Option<Host>,
    /// The first name servers.
    name_servers: [Option<Host>; MAX_NAME_SERVERS],
    /// For how many seconds the address can be used.
    seconds: u64,
}

impl Answer {
    /// Reads an answer to this card. `None` if it is none.
    fn read(from: Host, text: &[u8], card: CardNumber) -> Option<Self> {
        let packet = DhcpPacket::new_checked(text).ok()?;
        let text = DhcpRepr::parse(&packet).ok()?;
        let is_answer = matches!(
            text.message_type,
            DhcpMessageType::Offer | DhcpMessageType::Ack | DhcpMessageType::Nak
        );
        if !is_answer || text.client_hardware_address != EthernetAddress(card.bytes()) {
            return None;
        }
        // The library knows only one router and some name servers. A server can name more routers
        // than one, and then the library would see none.
        let addresses = |kind: u8| {
            let options = packet.options();
            let mut options = options.filter(move |option| option.kind == kind);
            let bytes = options.next().map_or(&[][..], |option| option.data);
            let (addresses, _) = bytes.as_chunks::<4>();
            addresses
                .iter()
                .filter_map(|bytes| Host::new((*bytes).into()))
        };
        let mut name_servers = [None; MAX_NAME_SERVERS];
        let servers = addresses(option::NAME_SERVERS);
        for (place, server) in name_servers.iter_mut().zip(servers) {
            *place = Some(server);
        }
        let mask = text.subnet_mask.map(u32::from);
        let is_mask = |mask: &u32| mask.leading_ones().saturating_add(mask.trailing_zeros()) >= 32;
        let bits = mask.filter(is_mask).map(u32::leading_ones);
        Some(Self {
            number: text.transaction_id,
            kind: text.message_type,
            // A packet can come through another computer in between.
            server: text.server_identifier.and_then(Host::new).unwrap_or(from),
            own: Host::new(text.your_ip),
            bits: bits.and_then(|bits| u8::try_from(bits).ok()),
            router: addresses(option::ROUTER).next(),
            name_servers,
            seconds: text.lease_duration.map_or(USUAL_LEASE, u64::from),
        })
    }

    /// Returns what this computer gets, or `None` if it cannot be used.
    fn lease(&self) -> Option<Lease> {
        let place = Place {
            own: self.own?,
            bits: self.bits?,
            router: None,
        };
        let own = place.own.get();
        let network = u32::MAX.checked_shr(place.bits.into()).unwrap_or(0);
        let is_first = place.bits <= 30 && u32::from(own) & network == 0;
        if Some(own) == place.everybody() || is_first || self.seconds == 0 {
            return None;
        }
        let is_other = |host: &Host| place.is_other(host.get());
        let mut name_servers = [None; MAX_NAME_SERVERS];
        let servers = self.name_servers.into_iter().flatten().filter(is_other);
        for (place, server) in name_servers.iter_mut().zip(servers) {
            *place = Some(server);
        }
        Some(Lease {
            place: Place {
                router: self.router.filter(is_other),
                ..place
            },
            name_servers,
        })
    }
}
