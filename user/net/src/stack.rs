//! The library for TCP/IP, with the card, the own address and the queue for packets.
//!
//! Everything else in this program talks to the library through [`Stack`]. It knows the traps of
//! the library, so that no other part has to:
//!
//! - A socket that is not there leads to a panic there, and to `None` here.
//! - An address that does not belong to a single computer leads to a panic there, and has another
//!   type here: [`Host`].
//! - A round for sending begins only if there is room for a packet of each socket. Otherwise the
//!   first ones would always win.

use alloc::vec::Vec;
use core::net::Ipv4Addr;
use core::num::NonZeroU16;

use protocol::Error;
use protocol::network::{End, Host, MAX_CONNECTIONS, MAX_LOOK_UPS, MAX_PINGS};
use protocol::network_cards::CardNumber;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet, SocketStorage};
use smoltcp::socket::{AnySocket, Socket, tcp};
use smoltcp::time::Instant;
use smoltcp::wire::{
    EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint, Ipv4Cidr,
};

use crate::neighbors::Neighbors;
use crate::queue::{Line, Queue};
use crate::refusals;

/// The most sockets at once: the connections, the names, the `ping`s, and one for DHCP.
const MAX_SOCKETS: usize = MAX_CONNECTIONS + MAX_LOOK_UPS + MAX_PINGS + 1;

/// Where this computer is in the network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    /// The own address.
    pub(crate) own: Host,
    /// How many of its bits name the network.
    pub(crate) bits: u8,
    /// The router.
    pub(crate) router: Option<Host>,
}

impl Place {
    /// Returns the address of all computers in this network. The smallest networks have none.
    pub(crate) fn everybody(self) -> Option<Ipv4Addr> {
        if self.bits > 30 {
            return None;
        }
        let rest = u32::MAX.checked_shr(self.bits.into()).unwrap_or(0);
        Some(Ipv4Addr::from(u32::from(self.own.get()) | rest))
    }

    /// Returns whether an address is in this network.
    pub(crate) fn is_near(self, address: Ipv4Addr) -> bool {
        let rest = u32::MAX.checked_shr(self.bits.into()).unwrap_or(0);
        (u32::from(address) ^ u32::from(self.own.get())) & !rest == 0
    }

    /// Returns whether this can be the address of another computer.
    pub(crate) fn is_other(self, address: Ipv4Addr) -> bool {
        address != self.own.get() && Some(address) != self.everybody()
    }
}

/// A card, as the library needs to know it.
#[derive(Clone, Copy, Debug)]
struct Card {
    /// Its number.
    number: CardNumber,
    /// The size of the largest packet.
    largest: usize,
}

/// Turns the time of the server into that of the library.
fn instant(now: u64) -> Instant {
    // The clock shows nothing above 2^62.
    Instant::from_micros(i64::try_from(now).unwrap_or(0))
}

/// The library, and all that it works with.
pub(crate) struct Stack {
    /// The packets to send.
    pub(crate) queue: Queue,
    /// Every connection, question and `ping` that the library knows.
    sockets: SocketSet<'static>,
    /// The card.
    card: Option<Card>,
    /// The own address, if there is one.
    place: Option<Place>,
    /// What the library remembers about the network, such as the numbers of other cards.
    interface: Option<Interface>,
    /// The other cards in this network.
    neighbors: Neighbors,
}

impl Stack {
    /// Has no card yet. The memory for the queue and the list of sockets is there from now on.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`].
    pub(crate) fn new() -> Result<Self, Error> {
        let mut storage = Vec::new();
        storage
            .try_reserve_exact(MAX_SOCKETS)
            .map_err(|_| Error::OutOfMemory)?;
        storage.resize_with(MAX_SOCKETS, || SocketStorage::EMPTY);
        Ok(Self {
            queue: Queue::new()?,
            sockets: SocketSet::new(storage),
            card: None,
            place: None,
            interface: None,
            neighbors: Neighbors::new()?,
        })
    }

    /// Begins with a card. The library starts its random numbers with `seed`.
    pub(crate) fn start(&mut self, number: CardNumber, largest: usize, seed: u64, now: u64) {
        self.queue.clear();
        self.card = Some(Card { number, largest });
        self.place = None;
        self.interface = self.make_interface(seed, now);
    }

    /// Forgets the card, its address, and all packets.
    pub(crate) fn stop(&mut self) {
        self.queue.clear();
        self.neighbors.clear();
        self.card = None;
        self.place = None;
        self.interface = None;
    }

    /// Returns the address, if there is one.
    pub(crate) const fn place(&self) -> Option<Place> {
        self.place
    }

    /// Changes the address, or takes it away.
    pub(crate) fn set_place(&mut self, place: Option<Place>) {
        self.place = place;
        // The library forgets them too.
        self.neighbors.clear();
        if let Some(interface) = &mut self.interface {
            set_place(interface, place);
        }
    }

    /// Makes what the library calls an interface, with these random numbers.
    fn make_interface(&mut self, seed: u64, now: u64) -> Option<Interface> {
        let Card { number, largest } = self.card?;
        let mut config = Config::new(HardwareAddress::Ethernet(EthernetAddress(number.bytes())));
        config.random_seed = seed;
        let mut line = Line {
            arrived: None,
            queue: &mut self.queue,
            largest,
        };
        let mut interface = Interface::new(config, &mut line, instant(now));
        set_place(&mut interface, self.place);
        Some(interface)
    }

    /// Makes sure that packets can go to this computer, which somebody wants to reach: either to
    /// itself, or to the router. Returns when to do this again, if somebody still wants it then.
    pub(crate) fn look_for(&mut self, address: Ipv4Addr, now: u64) -> Option<u64> {
        let place = self.place?;
        let next = if place.is_near(address) {
            address
        } else {
            place.router?.get()
        };
        let ends = (self.card?.number, place.own.get());
        self.neighbors.look_for(next, ends, &mut self.queue, now)
    }

    /// Passes a packet of ARP to the library.
    pub(crate) fn receive_arp(&mut self, packet: &[u8], now: u64) {
        if let Some(place) = self.place {
            self.neighbors.learn(packet, place, now);
        }
        self.receive(packet, now);
    }

    /// Passes a packet from outside to the library, and corrects its answer if that is a refusal.
    pub(crate) fn receive(&mut self, packet: &[u8], now: u64) {
        let (Some(card), Some(interface)) = (self.card, &mut self.interface) else {
            return;
        };
        let before = self.queue.len();
        let mut line = Line {
            arrived: Some(packet),
            queue: &mut self.queue,
            largest: card.largest,
        };
        interface.poll_ingress_single(instant(now), &mut line, &mut self.sockets);
        if self.queue.len() > before {
            let correct = |answer: &mut _, length| refusals::correct(answer, length, packet);
            self.queue.change_newest(correct);
        }
    }

    /// Does the same with an interface that lives only for this packet. So the number with which
    /// a new connection begins comes from `seed` alone.
    pub(crate) fn receive_fresh(&mut self, packet: &[u8], seed: u64, now: u64) {
        let Some(fresh) = self.make_interface(seed, now) else {
            return;
        };
        let usual = self.interface.replace(fresh);
        self.receive(packet, now);
        self.interface = usual;
    }

    /// Begins to connect. The first number of the connection comes from `seed` alone. Returns
    /// whether it worked.
    pub(crate) fn connect(
        &mut self,
        handle: SocketHandle,
        (own, other): (End, End),
        seed: u64,
        now: u64,
    ) -> bool {
        let Some(mut fresh) = self.make_interface(seed, now) else {
            return false;
        };
        let Some(socket) = self.get::<tcp::Socket<'_>>(handle) else {
            return false;
        };
        let result = socket.connect(fresh.context(), end_of(other), listen_end_of(own));
        result.is_ok()
    }

    /// Lets each socket send one packet, if there is room for that. Returns whether there is a new
    /// packet in the queue.
    pub(crate) fn round(&mut self, now: u64) -> bool {
        if self.queue.free() < self.sockets.iter().count() {
            return false;
        }
        let (Some(card), Some(interface)) = (self.card, &mut self.interface) else {
            return false;
        };
        let before = self.queue.len();
        let mut line = Line {
            arrived: None,
            queue: &mut self.queue,
            largest: card.largest,
        };
        interface.poll_egress(instant(now), &mut line, &mut self.sockets);
        self.queue.len() > before
    }

    /// Returns when the next round is due. A time that has passed means "now".
    pub(crate) fn next_round(&mut self, now: u64) -> Option<u64> {
        let interface = self.interface.as_mut()?;
        let time = interface.poll_at(instant(now), &self.sockets)?;
        Some(u64::try_from(time.total_micros()).unwrap_or(0))
    }

    /// Adds a socket. The limits of `net` keep it to [`MAX_SOCKETS`].
    pub(crate) fn add<S: AnySocket<'static>>(&mut self, socket: S) -> SocketHandle {
        self.sockets.add(socket)
    }

    /// Takes a socket out. What it wanted to send is not sent any more.
    pub(crate) fn remove(&mut self, handle: SocketHandle) -> Option<Socket<'static>> {
        let is_there = self.sockets.iter().any(|(other, _)| other == handle);
        is_there.then(|| self.sockets.remove(handle))
    }

    /// Returns a socket of this kind.
    pub(crate) fn get<S: AnySocket<'static>>(&mut self, handle: SocketHandle) -> Option<&mut S> {
        let mut sockets = self.sockets.iter_mut();
        let (_, socket) = sockets.find(|(other, _)| *other == handle)?;
        S::downcast_mut(socket)
    }

    /// The same for somebody who only looks at it.
    pub(crate) fn peek<S: AnySocket<'static>>(&self, handle: SocketHandle) -> Option<&S> {
        let mut sockets = self.sockets.iter();
        let (_, socket) = sockets.find(|(other, _)| *other == handle)?;
        S::downcast(socket)
    }
}

/// Tells an interface its address and its router.
fn set_place(interface: &mut Interface, place: Option<Place>) {
    // This also forgets the numbers of the other cards.
    interface.update_ip_addrs(|addresses| {
        addresses.clear();
        if let Some(Place { own, bits, .. }) = place {
            let address = IpCidr::Ipv4(Ipv4Cidr::new(own.get(), bits.min(32)));
            // There is room, because the list is empty.
            let _ = addresses.push(address);
        }
    });
    let routes = interface.routes_mut();
    routes.remove_default_ipv4_route();
    if let Some(router) = place.and_then(|place| place.router) {
        // The same here.
        let _ = routes.add_default_ipv4_route(router.get());
    }
}

/// Turns one end of a connection into the type of the library.
pub(crate) fn end_of(end: End) -> IpEndpoint {
    IpEndpoint {
        addr: IpAddress::Ipv4(end.address),
        port: end.port.get(),
    }
}

/// The same for the own end.
pub(crate) fn listen_end_of(end: End) -> IpListenEndpoint {
    IpListenEndpoint::from(end_of(end))
}

/// The first port for connections and questions that begin here. All ports from there on are for
/// that.
pub(crate) const FIRST_OWN_PORT: u16 = 49_152;

/// Chooses an own port with random numbers, one that is not in use.
pub(crate) fn choose_port(
    random: &[u64],
    is_used: impl Fn(NonZeroU16) -> bool,
) -> Option<NonZeroU16> {
    let ports = random
        .iter()
        .flat_map(|word| crate::number::quarters(*word));
    // The two highest bits are the same for all of these ports.
    let mut ports = ports.map(|port| port | FIRST_OWN_PORT);
    let first = ports.clone().next()?;
    // At most 60 of 16,384 ports are in use, so the first one is nearly always free.
    let mut free = |port: &u16| NonZeroU16::new(*port).is_some_and(|port| !is_used(port));
    let port = ports.find(&mut free);
    let port = port.or_else(|| {
        (first..=u16::MAX)
            .chain(FIRST_OWN_PORT..first)
            .find(&mut free)
    });
    port.and_then(NonZeroU16::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a computer in a network of this size.
    fn place(own: [u8; 4], bits: u8) -> Place {
        let own = Host::new(own.into()).expect("a single computer");
        Place {
            own,
            bits,
            router: None,
        }
    }

    #[test]
    fn a_network_has_an_address_for_everybody() {
        for (own, bits, everybody) in [
            ([10, 0, 2, 15], 24, Some([10, 0, 2, 255])),
            ([172, 16, 5, 4], 12, Some([172, 31, 255, 255])),
            ([192, 168, 1, 2], 30, Some([192, 168, 1, 3])),
            ([192, 168, 1, 2], 31, None),
            ([192, 168, 1, 2], 32, None),
            ([1, 2, 3, 4], 0, Some([255, 255, 255, 255])),
        ] {
            let everybody = everybody.map(Ipv4Addr::from);
            assert_eq!(place(own, bits).everybody(), everybody, "{own:?}/{bits}");
        }
    }

    #[test]
    fn a_port_in_use_is_never_chosen() {
        let random = [0x0001_0001_0001_0001; 3];
        let port = |used: &[u16]| {
            choose_port(&random, |port| used.contains(&port.get())).map(NonZeroU16::get)
        };
        assert_eq!(port(&[]), Some(49_153));
        assert_eq!(port(&[49_153]), Some(49_154));
        assert_eq!(port(&[49_153, 49_154]), Some(49_155));

        // It begins again at the first one.
        let random = [u64::MAX; 3];
        let port = choose_port(&random, |port| port.get() == u16::MAX);
        assert_eq!(port.map(NonZeroU16::get), Some(49_152));
        assert_eq!(choose_port(&random, |_| true), None);
    }
}
