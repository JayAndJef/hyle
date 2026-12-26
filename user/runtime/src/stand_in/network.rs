//! Several servers on paper that programs find by their names.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::ptr::NonNull;
use std::vec::Vec;

use abi::SlotName;
use protocol::memory::Address;
use protocol::programs::{self, ROOT_SLOT};
use protocol::{Failure, Message, Name, ProgramNumber, TypedRequest};

use super::root::RootStandIn;
use super::{Client, StandIn};
use crate::calls::{ClientCalls, SlotCalls};
use crate::kernel::Received;
use crate::root::{Root, RootCalls};
use crate::server::Server;

/// A server that a [`Network`] can reach. Every [`StandIn`] is one.
pub trait Reachable {
    /// Sends a request of the program `client`, and returns what `call` would return.
    ///
    /// # Errors
    /// As [`ClientCalls::call`].
    fn call(
        &self,
        client: ProgramNumber,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error>;

    /// Lets the server find out who has ended.
    fn tell_of_ends(&self);
}

impl<S: Server, const REPLIES: usize> Reachable for StandIn<S, REPLIES> {
    fn call(
        &self,
        client: ProgramNumber,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        // The stand-in has one server, so the slot does not matter.
        self.client(client.get()).call(ROOT_SLOT, request, target)
    }

    fn tell_of_ends(&self) {
        self.signal(1);
    }
}

/// The root program and other servers. Each program reaches a server through the slot into
/// which `connect` has put the capability, as in Hyle.
///
/// A server that keeps a request makes the test fail, because everything happens in one
/// Thread.
///
/// # Examples
/// ```
/// use protocol::Name;
/// use protocol::example::{Answer, Request};
/// use runtime::example::ExampleServer;
/// use runtime::links::Links;
/// use runtime::stand_in::{Network, StandIn};
///
/// let root = StandIn::root();
/// let example = StandIn::new(ExampleServer::<4>::new());
/// let network = Network::new(&root);
/// let name = Name::new("example").unwrap();
/// // The server is program 7.
/// network.add(7, name, &example)?;
///
/// // Program 12 finds it by its name.
/// let links = Links::new(network.root(12));
/// let answer = links.get(name)?.ask(&Request::Add { left: 20, right: 22 });
/// assert_eq!(answer, Ok(Answer::Add { sum: 42 }));
/// # Ok::<(), protocol::Failure>(())
/// ```
pub struct Network<'a> {
    /// The root program.
    root: &'a StandIn<RootStandIn>,
    /// The others, by their numbers.
    servers: RefCell<BTreeMap<ProgramNumber, &'a dyn Reachable>>,
    /// To which server a slot of a program leads.
    connections: RefCell<BTreeMap<(ProgramNumber, u64), ProgramNumber>>,
}

impl<'a> Network<'a> {
    /// Has only the root program.
    #[must_use]
    pub const fn new(root: &'a StandIn<RootStandIn>) -> Self {
        Self {
            root,
            servers: RefCell::new(BTreeMap::new()),
            connections: RefCell::new(BTreeMap::new()),
        }
    }

    /// Adds a server, which has this number and offers this service.
    ///
    /// # Errors
    /// Those of [`Root::offer`].
    ///
    /// # Panics
    /// If no program can have this number.
    pub fn add(&self, number: u64, name: Name, server: &'a dyn Reachable) -> Result<(), Failure> {
        let client = self.root.client(number);
        client.ask(programs::Request::Offer { name })?;
        self.servers.borrow_mut().insert(client.number, server);
        Ok(())
    }

    /// Returns what program `number` has in slot 1.
    ///
    /// # Panics
    /// If no program can have this number.
    #[must_use]
    pub fn root(&self, number: u64) -> Root<Node<'_, 'a>> {
        Root::with_calls(Node {
            network: self,
            client: self.root.client(number),
        })
    }

    /// Ends a program, and lets all servers find out. If it is a server, nobody reaches it any
    /// more, and the slots of its clients become empty.
    pub fn end(&self, number: u64) {
        self.root.end(number);
        self.connections
            .borrow_mut()
            .retain(|(client, slot), server| {
                let stays = server.get() != number;
                if !stays {
                    let mut client = self.root.client(client.get());
                    client.delete(SlotName::from_raw(*slot));
                }
                stays
            });
        self.servers
            .borrow_mut()
            .retain(|server, _| server.get() != number);
        let servers: Vec<_> = self.servers.borrow().values().copied().collect();
        for server in servers {
            server.tell_of_ends();
        }
    }
}

/// The calls of one program in a [`Network`].
#[derive(Clone, Copy)]
pub struct Node<'n, 'a> {
    /// Where it is.
    network: &'n Network<'a>,
    /// Its way to the root program.
    client: Client<'a, RootStandIn>,
}

impl fmt::Debug for Node<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Node({})", self.client.number.get())
    }
}

impl SlotCalls for Node<'_, '_> {
    fn is_empty(&mut self, slot: SlotName) -> bool {
        self.client.is_empty(slot)
    }

    fn delete(&mut self, slot: SlotName) {
        self.client.delete(slot);
        let place = (self.client.number, slot.raw());
        self.network.connections.borrow_mut().remove(&place);
    }
}

impl ClientCalls for Node<'_, '_> {
    fn call(
        &mut self,
        endpoint: SlotName,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        let number = self.client.number;
        if endpoint != ROOT_SLOT {
            let place = (number, endpoint.raw());
            let server = self.network.connections.borrow().get(&place).copied();
            let servers = self.network.servers.borrow();
            let server = server.and_then(|server| servers.get(&server).copied());
            // It can call others itself, so nothing may be borrowed meanwhile.
            drop(servers);
            let server = server.ok_or(abi::Error::EmptySlot)?;
            return server.call(number, request, target);
        }
        let received = self.client.call(endpoint, request, target)?;
        let connects = matches!(
            programs::Request::decode(&request),
            Ok(programs::Request::Connect { .. } | programs::Request::ConnectLater { .. })
        );
        if let (true, Some(slot)) = (connects && received.has_capability, target) {
            let [server, ..] = received.words;
            let server = ProgramNumber::new(server).ok_or(abi::Error::EmptySlot)?;
            let mut connections = self.network.connections.borrow_mut();
            // A program has only one connection to each server.
            connections.retain(|(client, _), other| *client != number || *other != server);
            connections.insert((number, slot.raw()), server);
        }
        Ok(received)
    }
}

impl crate::root::Sealed for Node<'_, '_> {}

impl RootCalls for Node<'_, '_> {
    fn find(&self, address: Address) -> NonNull<u8> {
        self.client.find(address)
    }

    fn source(&self, pages: &[u8]) -> u64 {
        self.client.source(pages)
    }
}
