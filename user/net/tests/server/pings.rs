//! `ping`, in both directions.

use std::net::Ipv4Addr;

use protocol::network::{self, NO_NETWORK, TIMED_OUT};
use protocol::{Argument, Error, Message};
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::wire::{EthernetFrame, Icmpv4Packet, Icmpv4Repr, IpProtocol, Ipv4Packet};

use crate::common::{DRIVER, SECOND, World, pinged};
use crate::outside::{CARD_BYTES, OWN, Packet, ROUTER, card_of, ip_packet, read_tcp};

/// Reads an answer or a question: whether it is an answer, its two numbers, and its bytes.
fn read(packet: &[u8]) -> Option<(bool, u16, u16, Vec<u8>)> {
    let frame = EthernetFrame::new_checked(packet).ok()?;
    let ip = Ipv4Packet::new_checked(frame.payload()).ok()?;
    if frame.ethertype() != smoltcp::wire::EthernetProtocol::Ipv4
        || ip.next_header() != IpProtocol::Icmp
    {
        return None;
    }
    let icmp = Icmpv4Packet::new_checked(ip.payload()).ok()?;
    match Icmpv4Repr::parse(&icmp, &ChecksumCapabilities::default()).ok()? {
        Icmpv4Repr::EchoRequest {
            ident,
            seq_no,
            data,
        } => Some((false, ident, seq_no, data.to_vec())),
        Icmpv4Repr::EchoReply {
            ident,
            seq_no,
            data,
        } => Some((true, ident, seq_no, data.to_vec())),
        _ => None,
    }
}

fn make(repr: Icmpv4Repr<'_>, from: Ipv4Addr, to: Ipv4Addr) -> Packet {
    let mut bytes = vec![0; repr.buffer_len()];
    let mut packet = Icmpv4Packet::new_unchecked(&mut bytes);
    repr.emit(&mut packet, &ChecksumCapabilities::default());
    let cards = (card_of(from), CARD_BYTES);
    ip_packet(cards, (from, to), IpProtocol::Icmp, &bytes)
}

#[test]
fn it_measures_the_time() {
    let world = World::new();
    let program = world.limited(20, &["network"]);
    for bytes in [0, 1, 56, 548] {
        let request = program.ping(ROUTER, bytes, 1_000);
        // The packet is on its way.
        for _ in 0..4 {
            world.step();
        }
        world.run();
        let time = pinged(&request).unwrap().unwrap();
        assert!(time < 1_000, "{time}");
        let sent = &world.outside.borrow().sent;
        let last = sent.iter().filter_map(|one| read(one)).next_back().unwrap();
        assert!(!last.0);
        assert_eq!(last.3.len() as u64, bytes);
    }
}

#[test]
fn only_the_right_answer_counts() {
    let world = World::new();
    world.outside.borrow_mut().computer(ROUTER).is_deaf = true;
    let program = world.program(20);
    let request = program.ping(ROUTER, 8, 5_000);
    world.run();
    let (_, ident, seq_no, data) = {
        let outside = world.outside.borrow();
        outside.sent.iter().find_map(|one| read(one)).unwrap()
    };
    world.pass(1_500);
    let push = |ident, seq_no, data: &[u8], from| {
        let reply = Icmpv4Repr::EchoReply {
            ident,
            seq_no,
            data,
        };
        world.outside.borrow_mut().more.push(make(reply, from, OWN));
        world.run();
    };
    push(ident ^ 1, seq_no, &data, ROUTER);
    push(ident, seq_no ^ 1, &data, ROUTER);
    push(ident, seq_no, &data[1..], ROUTER);
    push(ident, seq_no, &[7; 8], ROUTER);
    push(ident, seq_no, &data, Ipv4Addr::new(10, 0, 2, 7));
    assert_eq!(pinged(&request), None);
    push(ident, seq_no, &data, ROUTER);
    assert_eq!(pinged(&request), Some(Ok(1_500_000)));
}

#[test]
fn nobody_answers() {
    let world = World::new();
    let program = world.program(20);
    let request = program.ping(Ipv4Addr::new(10, 0, 2, 200), 8, 700);
    world.pass(699);
    assert_eq!(pinged(&request), None);
    world.pass(1);
    assert_eq!(pinged(&request), Some(Err(TIMED_OUT)));
    // Somebody says that it cannot arrive. Everybody could say so.
    let request = program.ping(Ipv4Addr::new(10, 9, 9, 9), 8, 700);
    world.pass(1);
    let header = smoltcp::wire::Ipv4Repr {
        src_addr: OWN,
        dst_addr: Ipv4Addr::new(10, 9, 9, 9),
        next_header: IpProtocol::Icmp,
        payload_len: 16,
        hop_limit: 1,
    };
    let refusal = Icmpv4Repr::DstUnreachable {
        reason: smoltcp::wire::Icmpv4DstUnreachable::HostUnreachable,
        header,
        data: &[8; 16],
    };
    world
        .outside
        .borrow_mut()
        .more
        .push(make(refusal, ROUTER, OWN));
    world.pass(1);
    assert_eq!(pinged(&request), None);
}

#[test]
fn errors_in_their_order() {
    let world = World::new();
    let wrong = |argument| Err(Error::InvalidArgument(argument));
    let raw = |words| {
        let message = Message {
            label: 0x11_0017,
            words,
            capability: None,
        };
        let answer = world.net.message(20, message).unwrap();
        Error::decode(&answer).map_or(Ok(()), Err)
    };
    assert_eq!(raw([0x7f00_0001, 549, 0, 0]), wrong(Argument::Word1));
    assert_eq!(raw([0x0a00_0202, 549, 0, 0]), wrong(Argument::Word2));
    for time in [0, 10_001] {
        assert_eq!(raw([0x0a00_0202, 548, time, 0]), wrong(Argument::Word3));
    }
    let program = world.program(20);
    let own = program.ping(OWN, 8, 100);
    assert_eq!(pinged(&own), Some(wrong(Argument::Word1).map(|()| 0)));
    let stranger = world.limited(21, &["network-listen"]);
    let request = stranger.ping(ROUTER, 8, 100);
    assert_eq!(pinged(&request), Some(Err(Error::NotAllowed)));

    let nobody = Ipv4Addr::new(10, 0, 2, 200);
    let programs: Vec<_> = (30..39).map(|number| world.program(number)).collect();
    let requests: Vec<_> = programs
        .iter()
        .map(|one| one.ping(nobody, 8, 9_000))
        .collect();
    assert!(requests[..8].iter().all(|one| pinged(one).is_none()));
    assert_eq!(pinged(&requests[8]), Some(Err(Error::LimitReached)));
    world.pass(SECOND);
    world.end(DRIVER);
    for request in &requests[..8] {
        assert_eq!(pinged(request), Some(Err(NO_NETWORK)));
    }
    assert_eq!(
        pinged(&programs[8].ping(nobody, 8, 1)),
        Some(Err(NO_NETWORK))
    );
}

#[test]
fn it_answers_others() {
    let world = World::new();
    let ask = |to, data: &[u8]| {
        let request = Icmpv4Repr::EchoRequest {
            ident: 7,
            seq_no: 9,
            data,
        };
        world.outside.borrow_mut().sent.clear();
        world
            .outside
            .borrow_mut()
            .more
            .push(make(request, ROUTER, to));
        world.run();
        let outside = world.outside.borrow();
        let mut answers = outside.sent.iter().filter_map(|one| read(one));
        answers.next()
    };
    // Its first answer can be lost, because it has to ask for the card of the router.
    ask(OWN, b"first");
    assert_eq!(ask(OWN, b"hello"), Some((true, 7, 9, b"hello".to_vec())));
    assert_eq!(ask(Ipv4Addr::new(10, 0, 2, 255), b"hello"), None);
    assert_eq!(ask(Ipv4Addr::BROADCAST, b"hello"), None);
    assert!(
        world
            .outside
            .borrow()
            .sent
            .iter()
            .all(|one| read_tcp(one).is_none())
    );
    // No program needs to do anything for that.
    let answer = world.program(20).ask(network::Request::Describe);
    assert!(answer.is_ok());
}
