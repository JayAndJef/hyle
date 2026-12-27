//! The client in the runtime: which words it sends, and what it does when `net` ends.

use std::net::Ipv4Addr;
use std::num::NonZeroU16;
use std::rc::Rc;

use protocol::network::{LISTEN_SERVICE, NO_NETWORK, SERVICE, State};
use protocol::programs::Permission;
use protocol::{Error, Failure, ProgramNumber};
use runtime::command::Command;
use runtime::network::{Listener, Network};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network as Servers, StandIn};

use crate::net::{NET, OTHER, READY, Tap, page, reply, start};
use crate::world::{Calls, World, keep, name};

/// The number of the program under test.
const CLIENT: u64 = 50;

/// The root program, `net` and one program.
struct Place {
    root: &'static StandIn<RootStandIn>,
    network: &'static Servers<'static>,
    tap: &'static Tap,
}

impl Place {
    /// Other computers always send this page.
    fn with(text: &'static str) -> Self {
        let root = keep(StandIn::root());
        let network = keep(Servers::new(root));
        let tap = Self::start(root, network, NET, text);
        Self { root, network, tap }
    }

    fn start(
        root: &'static StandIn<RootStandIn>,
        network: &Servers<'static>,
        number: u64,
        text: &'static str,
    ) -> &'static Tap {
        let tap = start(root, number, Rc::default(), move |_, _| reply(page(text)));
        network.add(number, name(SERVICE), tap).unwrap();
        tap
    }

    /// Starts another server, as `init` does after the end of the first one.
    fn restart(&mut self, number: u64, text: &'static str) {
        self.tap = Self::start(self.root, self.network, number, text);
    }

    /// Makes the program. It may connect to these names, or to all of them.
    fn program(&self, names: Option<&[&str]>) -> &'static Command<Calls> {
        if let Some(names) = names {
            let names = names.iter().map(|one| (name(one), Permission::Connect));
            let names: Vec<_> = names.collect();
            let number = ProgramNumber::new(CLIENT).unwrap();
            self.root.server().allow_only(number, &names);
        }
        keep(Command::new(self.network.root(CLIENT), World::streams()))
    }

    /// Returns the requests of the protocols 17 and 5 with their words, without those for the
    /// buffer.
    fn requests(&self) -> Vec<(u64, [u64; 4])> {
        let mut requests = self.tap.requests.borrow().clone();
        requests.retain(|(label, _)| label & 0xffff >= 16);
        requests
    }
}

fn port(number: u16) -> NonZeroU16 {
    NonZeroU16::new(number).unwrap()
}

#[test]
fn the_words_are_those_of_the_page() {
    let place = Place::with("text");
    let command = place.program(None);
    let network = Network::new(command.links()).unwrap();
    // The first steps of the example.
    let stream = network.connect(OTHER, port(80)).unwrap();
    stream.write(b"GET / HTTP/1.0\r\n\r\n").unwrap();
    stream.finish().unwrap();
    let mut bytes = [0; 100];
    let count = stream.read(&mut bytes).unwrap();
    assert!(bytes[..count].ends_with(b"text"));
    assert_eq!(stream.read(&mut bytes), Ok(0));
    stream.close().unwrap();
    assert_eq!(network.ping(OTHER, 56, 1_000), Ok(231));
    assert_eq!(network.state(), Ok(READY));
    let card = network.card().unwrap();
    assert_eq!((card.received, card.sent), (1_234, 567));
    let addresses = [Ipv4Addr::new(10, 0, 2, 9), Ipv4Addr::new(1, 2, 3, 4)];
    let known = Ok(addresses.to_vec());
    place
        .tap
        .server
        .server()
        .names
        .insert("example.org".into(), known);
    let mut places = [Ipv4Addr::UNSPECIFIED; 4];
    let found = network.look_up("example.org", &mut places).unwrap();
    assert_eq!(found, addresses);
    assert_eq!(
        place.requests(),
        [
            (0x11_0010, [0x0a00_0202, 80, 0, 0]),
            (0x5_0011, [1, 18, 0, 0]),
            (0x11_0011, [1, 0, 0, 0]),
            (0x5_0010, [1, 100, 0, 0]),
            (0x5_0010, [1, 100, 0, 0]),
            (0x5_0012, [1, 0, 0, 0]),
            (0x11_0017, [0x0a00_0202, 56, 1_000, 0]),
            (0x11_0018, [0; 4]),
            (0x11_0019, [0; 4]),
            (0x11_0016, [11, 0, 0, 0]),
        ]
    );
}

#[test]
fn either_name_leads_to_the_server() {
    for names in [
        &[SERVICE][..],
        &[LISTEN_SERVICE],
        &[SERVICE, LISTEN_SERVICE],
    ] {
        let place = Place::with("");
        // The same server, under its second name.
        place
            .network
            .add(NET, name(LISTEN_SERVICE), place.tap)
            .unwrap();
        let command = place.program(Some(names));
        let network = Network::new(command.links()).unwrap();
        assert_eq!(network.state(), Ok(READY), "{names:?}");
        assert!(network.listen(port(80)).is_ok());
        assert_eq!(place.tap.server.server().listeners, [80]);
    }
}

#[test]
fn without_a_permission_nothing_works() {
    let place = Place::with("text");
    let command = place.program(Some(&["files", "terminal/1"]));
    let refused = Failure::Error(Error::NotAllowed);
    let network = Network::new(command.links()).unwrap();
    assert_eq!(network.connect(OTHER, port(80)).err(), Some(refused));
    assert_eq!(network.listen(port(80)).err(), Some(refused));
    assert_eq!(network.state(), Err(refused));
    assert_eq!(network.ping(OTHER, 1, 1), Err(refused));
    assert_eq!(
        network.look_up("a", &mut [Ipv4Addr::UNSPECIFIED; 4]),
        Err(refused)
    );
    assert!(place.tap.requests.borrow().is_empty());
}

#[test]
fn it_goes_on_with_the_next_server() {
    let mut place = Place::with("old");
    let command = place.program(None);
    let network = Network::new(command.links()).unwrap();
    let stream = network.connect(OTHER, port(80)).unwrap();
    let listener: Listener<'_, Calls> = network.listen(port(81)).unwrap();
    place.network.end(NET);
    assert!(network.state().is_err());
    place.restart(30, "new");
    assert_eq!(network.state(), Ok(READY));
    // The new server gives the same number to another connection.
    let other = network.connect(OTHER, port(82)).unwrap();
    let before = place.requests();
    let gone = Failure::Error(Error::Gone);
    assert_eq!(stream.write(b"for the old one"), Err(gone));
    assert_eq!(stream.read(&mut [0; 9]), Err(gone));
    assert_eq!(stream.finish(), Err(gone));
    assert_eq!(stream.ends().err(), Some(gone));
    assert_eq!(listener.accept().err(), Some(gone));
    assert_eq!(listener.stop(), Err(gone));
    assert_eq!(place.requests(), before);
    other.write(b"hello").unwrap();
    assert_eq!(place.tap.server.server().connections[0].sent, b"hello");
}

#[test]
fn errors_come_back_as_they_are() {
    let place = Place::with("");
    let command = place.program(None);
    let network = Network::new(command.links()).unwrap();
    place.tap.server.server().refusal = Some(NO_NETWORK);
    let failure = Failure::Error(NO_NETWORK);
    assert_eq!(network.connect(OTHER, port(80)).err(), Some(failure));
    place.tap.server.server().state = Ok(State::NoCable);
    assert_eq!(network.state(), Ok(State::NoCable));
    place.tap.server.server().card = Err(NO_NETWORK);
    assert_eq!(network.card().err(), Some(failure));
    network.listen(port(80)).unwrap();
    let exists = Failure::Error(Error::AlreadyExists);
    assert_eq!(network.listen(port(80)).err(), Some(exists));
}
