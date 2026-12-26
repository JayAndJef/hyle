//! One connection for each server, and what happens when a server ends.

use protocol::example::{Answer, NUMBER, Request};
use protocol::{Error, Failure};
use runtime::example::ExampleServer;
use runtime::links::{LINK_SLOTS, Links, MAX_LINKS};
use runtime::log::LOG_SLOT;
use runtime::stand_in::{Network, StandIn};

use crate::common::name;

const ADD: Request = Request::Add { left: 1, right: 2 };
const SUM: Answer = Answer::Add { sum: 3 };

fn failure<T>(error: Error) -> Result<T, Failure> {
    Err(Failure::Error(error))
}

#[test]
fn the_slots_lie_directly_before_that_of_the_log() {
    let slots = LINK_SLOTS.map(|slot| slot.raw());
    assert!(slots.into_iter().eq(243..=254));
    assert_eq!(LOG_SLOT.raw(), 255);
}

#[test]
fn a_link_connects_when_it_is_needed_and_again_after_the_end_of_a_server() {
    let root = StandIn::root();
    let (first, second) = (
        StandIn::new(ExampleServer::<4>::new()),
        StandIn::new(ExampleServer::<4>::new()),
    );
    let network = Network::new(&root);
    let links = Links::new(network.root(12));
    let link = links.get(name("example")).unwrap();
    // There is no server yet, which is an error only now.
    assert_eq!(link.ask(&ADD), failure(Error::NotFound));

    network.add(7, name("example"), &first).unwrap();
    assert_eq!(link.ask(&ADD), Ok(SUM));
    let requests = root.server().requests().len();
    assert_eq!(link.ask(&ADD), Ok(SUM));
    assert_eq!(root.server().requests().len(), requests);

    network.end(7);
    assert_eq!(link.ask(&ADD), failure(Error::NotFound));
    network.add(8, name("example"), &second).unwrap();
    assert_eq!(link.ask(&ADD), Ok(SUM));

    // Without the old connection, it makes a new one.
    let mut links = links;
    let requests = root.server().requests().len();
    links.reset(name("example"));
    links.reset(name("unknown"));
    let link = links.get(name("example")).unwrap();
    assert_eq!(link.ask(&ADD), Ok(SUM));
    assert_eq!(root.server().requests().len(), requests + 1);

    // This protocol has no buffer.
    let buffer = link.buffer(NUMBER);
    assert_eq!(buffer.unwrap_err(), Failure::Error(Error::UnknownOperation));
}

/// So a program can find out whether an error came from the server or from the root program.
#[test]
fn a_link_can_connect_again() {
    let root = StandIn::root();
    let server = StandIn::new(ExampleServer::<4>::new());
    let network = Network::new(&root);
    let links = Links::new(network.root(12));
    let link = links.get(name("example")).unwrap();
    assert_eq!(link.connect_again(), failure(Error::NotFound));
    network.add(7, name("example"), &server).unwrap();
    for _ in 0..2 {
        assert_eq!(link.connect_again(), Ok(()));
        assert_eq!(link.ask(&ADD), Ok(SUM));
    }
    network.end(7);
    assert_eq!(link.connect_again(), failure(Error::NotFound));
}

#[test]
fn everybody_gets_the_same_link_and_there_are_eight() {
    let root = StandIn::root();
    let network = Network::new(&root);
    let links = Links::new(network.root(12));
    let first = links.get(name("a0")).unwrap();
    for number in 0..MAX_LINKS {
        let link = links.get(name(&format!("a{number}"))).unwrap();
        assert_eq!(std::ptr::eq(link, first), number == 0);
    }
    let more = links.get(name("more"));
    assert_eq!(more.unwrap_err(), Failure::Error(Error::LimitReached));
    assert!(std::ptr::eq(links.get(name("a0")).unwrap(), first));
}
