//! Packets of strangers: what `net` answers, what it does not, and that nobody can do harm.

use std::net::Ipv4Addr;

use crate::lan::{
    ALIVE, BY_HAND, CARD, Dice, FAR, FRIEND, OWN, Peer, STRANGER, arp_question, echo, text, to_net,
    udp,
};
use crate::listening::{begin, completes};
use crate::wire::{ACK, Body, EVERYBODY, FIN, Frame, ICMP, Icmp, Ip, PSH, RST, TCP, UDP};
use crate::world::{World, ready};

/// Starts `net`, which knows the card of the stranger already. So no answer gets lost.
fn known() -> World {
    let world = World::new();
    // The first answer gets lost, because `net` has to ask for the card.
    world.give(&echo(STRANGER, OWN, [0; 4], b""));
    world.give(&echo(STRANGER, OWN, [0; 4], b""));
    assert_eq!(world.take().iter().filter_map(Frame::icmp).count(), 1);
    world
}

/// Sends a packet, and returns the answers. The judge checks them.
fn answers(world: &World, frame: &Frame) -> Vec<Frame> {
    world.take();
    world.give(frame);
    world.take()
}

#[test]
fn it_answers_to_ping() {
    let world = known();
    for length in [0, 1, 2, 55, 56, 57, 548, 549, 1_471, 1_472] {
        let found = answers(&world, &echo(STRANGER, OWN, [1, 2, 3, 4], &text(4, length)));
        assert_eq!(found.len(), 1, "{length} bytes");
        assert_eq!(found[0].icmp().unwrap().data.len(), length);
    }
}

#[test]
fn it_answers_through_the_router() {
    let world = World::new();
    world.give(&echo(FAR, OWN, [0; 4], b""));
    let found = answers(&world, &echo(FAR, OWN, [0; 4], b"far"));
    assert_eq!(found.len(), 1);
}

#[test]
fn it_says_where_it_does_not_listen() {
    let world = known();
    for port in [1, 53, 67, 69, 80, 49_152, 65_535] {
        for length in [0, 1, 9, 1_400] {
            let frame = udp((STRANGER, 53), (OWN, port), text(1, length));
            let found = answers(&world, &frame);
            assert_eq!(found.len(), 1, "UDP to port {port}");
            let icmp = found[0].icmp().unwrap();
            assert_eq!((icmp.kind, icmp.code), (3, 3));
            // RFC 1812, 4.3.2.3: no more than 576 bytes.
            assert!(found[0].ip().unwrap().bytes().len() <= 576);
        }
        for flags in [crate::wire::SYN, ACK, FIN | ACK, PSH | ACK] {
            let peer = Peer::new(STRANGER, 9, port, BY_HAND, 0xffff_ffff);
            let mut segment = peer.segment(0, flags, b"x");
            segment.ack = 0x1234_5678;
            let found = answers(&world, &peer.pack(&segment));
            assert_eq!(found.len(), 1, "TCP to port {port}");
            assert!(found[0].tcp().unwrap().has(RST));
        }
    }
    for protocol in [2, 4, 41, 47, 50, 51, 132, 255] {
        let frame = to_net(STRANGER, OWN, protocol, text(2, 40));
        let found = answers(&world, &frame);
        assert_eq!(found.len(), 1, "protocol {protocol}");
        let icmp = found[0].icmp().unwrap();
        assert_eq!((icmp.kind, icmp.code), (3, 2));
    }
}

#[test]
fn a_refusal_of_a_segment_without_an_ack() {
    let world = known();
    for flags in [0, FIN, PSH] {
        let peer = Peer::new(STRANGER, 9, 81, BY_HAND, 700);
        let segment = peer.segment(0, flags, b"abc");
        // RFC 9293, 3.10.7.1: "sequence number zero is used, <SEQ=0><ACK=SEG.SEQ+SEG.LEN>".
        // The judge checks it. A refusal without these numbers counts for nothing.
        let found = answers(&world, &peer.pack(&segment));
        assert_eq!(found.len(), 1, "flags {flags}");
        let reset = found[0].tcp().unwrap();
        assert_eq!((reset.seq, reset.ack), (0, segment.seq + segment.len()));
    }
}

#[test]
fn a_refusal_contains_the_packet_as_it_was() {
    let world = known();
    for (id, fragment, options) in [(77, 0, 0), (0x1234, 0x4000, 0), (0, 0x4000, 4)] {
        for protocol in [UDP, 47] {
            let mut frame = udp((STRANGER, 53), (OWN, 99), b"0123456789".to_vec());
            let Body::Ip(ip) = &mut frame.body else {
                panic!("not IP");
            };
            (ip.id, ip.fragment, ip.protocol) = (id, fragment, protocol);
            ip.options = vec![1; options];
            let original = ip.bytes();
            let found = answers(&world, &frame);
            let icmp = found[0].icmp().unwrap();
            // RFC 792, and RFC 1122, 3.2.2: the start of the packet, "unchanged from the received
            // datagram". Otherwise the sender cannot tell which one it was.
            assert_eq!(icmp.data[..28 + options], original[..28 + options]);
        }
    }
}

#[test]
fn what_gets_no_answer() {
    let world = known();
    let mut packets = vec![
        // The port of DHCP.
        udp((STRANGER, 67), (OWN, 68), text(3, 300)),
        udp((STRANGER, 1), (OWN, 68), Vec::new()),
        // A refusal of a refusal would never stop.
        Peer::new(STRANGER, 9, 80, BY_HAND, 1).rst(),
    ];
    let refused = to_net(OWN, STRANGER, UDP, text(4, 30));
    for (kind, code) in [
        (0, 0),
        (3, 1),
        (3, 3),
        (4, 0),
        (5, 1),
        (9, 0),
        (11, 0),
        (12, 0),
        (13, 0),
        (15, 0),
        (17, 0),
        (99, 0),
    ] {
        let icmp = Icmp {
            kind,
            code,
            rest: [10, 0, 2, 66],
            data: refused.ip().unwrap().bytes(),
        };
        packets.push(to_net(STRANGER, OWN, ICMP, icmp.bytes()));
    }
    for packet in &packets {
        assert_eq!(answers(&world, packet), Vec::new(), "{packet:?}");
    }
    assert_eq!(world.state(), ready(&crate::lan::Offer::new()));
}

#[test]
fn nothing_that_goes_to_everybody_gets_an_answer() {
    let world = known();
    world.program(20).listen(80).unwrap();
    let everybody = [
        Ipv4Addr::new(10, 0, 2, 255),
        Ipv4Addr::BROADCAST,
        Ipv4Addr::new(224, 0, 0, 1),
        Ipv4Addr::new(239, 1, 2, 3),
        // This one is right, but Ethernet carries it to all.
        OWN,
        // Not this computer at all.
        FRIEND,
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::LOCALHOST,
    ];
    for to in everybody {
        let mut peer = Peer::new(STRANGER, 9, 80, BY_HAND, 5);
        peer.to = to;
        let mut packets = vec![
            echo(STRANGER, to, [1; 4], b"all"),
            udp((STRANGER, 5), (to, 99), b"all".to_vec()),
            to_net(STRANGER, to, 47, b"all".to_vec()),
            peer.syn(),
        ];
        for packet in &mut packets {
            for card in [EVERYBODY, [1, 0, 0x5e, 0, 0, 1], CARD] {
                if to == OWN && card == CARD {
                    continue;
                }
                packet.to = card;
                assert_eq!(answers(&world, packet), Vec::new(), "{packet:?}");
            }
        }
    }
}

#[test]
fn senders_that_do_not_exist() {
    let world = known();
    world.program(20).listen(80).unwrap();
    let senders = [
        OWN,
        Ipv4Addr::new(10, 0, 2, 255),
        Ipv4Addr::BROADCAST,
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::new(224, 0, 0, 1),
        Ipv4Addr::new(255, 1, 1, 1),
    ];
    for from in senders {
        let peer = Peer::new(from, 9, 80, BY_HAND, 5);
        for mut packet in [
            echo(from, OWN, [1; 4], b"?"),
            udp((from, 5), (OWN, 99), b"?".to_vec()),
            to_net(from, OWN, 47, b"?".to_vec()),
            peer.syn(),
        ] {
            packet.from = [2, 0, 10, 0, 2, 66];
            assert_eq!(answers(&world, &packet), Vec::new(), "{packet:?}");
            world.pass(1_100);
            assert_eq!(world.take(), Vec::new(), "{packet:?}");
        }
    }
}

#[test]
fn fragments() {
    let world = known();
    let listener = world.program(20).listen(80).unwrap();
    let syn = Peer::new(STRANGER, 9, 80, BY_HAND, 5).syn();
    for mut packet in [
        echo(STRANGER, OWN, [1; 4], &text(5, 64)),
        udp((STRANGER, 5), (OWN, 99), text(5, 64)),
        to_net(STRANGER, OWN, 47, text(5, 64)),
        syn,
    ] {
        // The first one, one from the middle, and the last one.
        for fragment in [0x2000, 0x2008, 8, 0x1fff, 0x3fff] {
            let Body::Ip(ip) = &mut packet.body else {
                panic!("not IP");
            };
            ip.fragment = fragment;
            assert_eq!(answers(&world, &packet), Vec::new(), "{fragment:x}");
        }
    }
    assert!(world.program(20).accept(listener).waits());
}

#[test]
fn packets_that_are_wrong() {
    let world = known();
    let right = echo(STRANGER, OWN, [1; 4], &text(6, 100)).bytes();
    let end = 14 + 20 + 8 + 100;
    assert_eq!(right.len(), end);
    // Returns the packet with other bytes in the header of IP, and with a right checksum.
    let change = |changes: &[(usize, u8)]| {
        let mut bytes = right.clone();
        for (place, value) in changes {
            bytes[14 + place] = *value;
        }
        bytes[24..26].fill(0);
        let sum = crate::wire::checksum(&bytes[14..34]);
        bytes[24..26].copy_from_slice(&sum.to_be_bytes());
        bytes
    };
    let mut wrong = vec![
        // Versions, and lengths of the header.
        change(&[(0, 0x55)]),
        change(&[(0, 0x65)]),
        change(&[(0, 0x44)]),
        change(&[(0, 0x40)]),
        // The packet says that it is longer than it is, or shorter than its header.
        change(&[(3, 129)]),
        change(&[(2, 255)]),
        change(&[(3, 19)]),
        change(&[(3, 0)]),
        // Its checksum covers less than there is.
        change(&[(3, 100)]),
    ];
    for place in 14..end {
        let mut bytes = right.clone();
        bytes[place] ^= 0x20;
        wrong.push(bytes);
    }
    for length in [14, 15, 33, 34, 35, 41, 42, end - 1] {
        wrong.push(right[..length].to_vec());
    }
    for kind in [0x0801_u16, 0x86dd, 0x8100, 100, 0] {
        let mut bytes = right.clone();
        bytes[12..14].copy_from_slice(&kind.to_be_bytes());
        wrong.push(bytes);
    }
    for bytes in &wrong {
        world.give_bytes(bytes);
        assert_eq!(world.take(), Vec::new(), "{bytes:02x?}");
    }
    world.give_bytes(&right);
    assert_eq!(world.take().len(), 1);
}

#[test]
fn segments_and_datagrams_that_are_wrong() {
    let world = known();
    let from = |protocol, data: Vec<u8>| to_net(STRANGER, OWN, protocol, data);
    let datagram = udp((STRANGER, 5), (OWN, 99), text(7, 20));
    let datagram = datagram.ip().unwrap().data.clone();
    let segment = Peer::new(STRANGER, 9, 81, BY_HAND, 5).syn();
    let segment = segment.ip().unwrap().data.clone();
    let mut wrong = Vec::new();
    for (protocol, right) in [(UDP, &datagram), (TCP, &segment)] {
        for place in 0..right.len() {
            let mut bytes = right.clone();
            bytes[place] ^= 1;
            wrong.push(from(protocol, bytes));
        }
        for length in [0, 1, 7, right.len() - 1] {
            wrong.push(from(protocol, right[..length].to_vec()));
        }
    }
    for packet in &wrong {
        assert_eq!(answers(&world, packet), Vec::new(), "{packet:?}");
    }
    // A checksum of 0 means that there is none (RFC 768), so this one is right.
    let mut bytes = datagram;
    bytes[6..8].fill(0);
    world.judge().has_liar = false;
    let mut plain = from(UDP, bytes);
    plain.to = CARD;
    let sent = world.exchange(&world.driver(), &[plain.bytes()]).unwrap();
    assert!(sent.len() <= 1);
}

#[test]
fn strange_arp() {
    let world = known();
    let right = arp_question(STRANGER, OWN).bytes();
    for (place, value) in [
        (14, 1),
        (15, 6),
        (16, 0x86),
        (17, 1),
        (18, 8),
        (19, 16),
        (20, 1),
        (21, 0),
        (21, 3),
        (21, 9),
    ] {
        let mut bytes = right.clone();
        bytes[place] = value;
        world.give_bytes(&bytes);
        assert_eq!(world.take(), Vec::new(), "byte {place}");
    }
    for length in [14, 20, 41] {
        world.give_bytes(&right[..length]);
        assert_eq!(world.take(), Vec::new());
    }
    world.give_bytes(&right[..42]);
    assert_eq!(world.take().len(), 1);
    // Somebody claims the own address. Nothing breaks.
    world.judge().has_liar = true;
    let mut claim = arp_question(STRANGER, OWN);
    if let Body::Arp(arp) = &mut claim.body {
        arp.from = OWN;
    }
    world.give(&claim);
    if let Body::Arp(arp) = &mut claim.body {
        arp.is_answer = true;
        arp.to = OWN;
        arp.to_mac = CARD;
    }
    claim.to = CARD;
    world.give(&claim);
    let program = world.program(20);
    let (stream, flow) = program.opened();
    program.put(stream, b"works");
    assert_eq!(world.peer(flow).got, b"works");
}

#[test]
fn many_strangers_do_not_push_out_a_friend() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    for last in 100..254 {
        world.give(&echo(Ipv4Addr::new(10, 0, 2, last), OWN, [0; 4], b""));
        world.give(&arp_question(Ipv4Addr::new(10, 0, 2, last), OWN));
        if last % 10 == 0 {
            world.pass(300);
        }
    }
    world.take();
    program.put(stream, b"still here?");
    world.pass(3_000);
    assert_eq!(world.peer(flow).got, b"still here?");
}

#[test]
fn strangers_without_a_card_do_not_stop_connections() {
    let world = World::new();
    let program = world.program(20);
    program.listen(80).unwrap();
    // They have addresses that nobody has, so `net` asks for their cards in vain.
    let ghosts: Vec<_> = (100..150)
        .map(|last| Ipv4Addr::new(10, 0, 2, last))
        .collect();
    world.lan().absent.extend(ghosts.iter().copied());
    world.lan().servers.insert((FRIEND, 80), ALIVE);
    let request = program.connect(FRIEND, 80);
    let mut dice = Dice::new(3);
    for _ in 0..290 {
        for _ in 0..5 {
            let ghost = ghosts[dice.below(ghosts.len())];
            let port = 1 + u16::try_from(dice.below(60_000)).unwrap();
            if dice.percent(50) {
                world.give(&echo(ghost, OWN, [0; 4], b"boo"));
            } else {
                world.give(&Peer::new(ghost, port, 80, BY_HAND, 5).syn());
            }
        }
        world.pass(100);
    }
    assert!(request.one().is_ok(), "{:?}", request.answer());
}

#[test]
fn strangers_who_only_begin_do_not_stop_others() {
    let world = known();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    world.lan().absent.insert(FRIEND);
    let mut dice = Dice::new(4);
    for round in 0..100 {
        for _ in 0..20 {
            let from = Ipv4Addr::from(0x5000_0000 + u32::try_from(dice.below(1 << 24)).unwrap());
            let port = 1 + u16::try_from(dice.below(60_000)).unwrap();
            world.give(&Peer::new(from, port, 80, BY_HAND, dice.first()).syn());
        }
        let peer = begin(&world, (STRANGER, 1_000 + round), 80).expect("it is kept out");
        assert!(completes(&world, &peer));
        let (stream, _) = program.accepted(listener);
        world.give(&{ peer }.rst());
        program.close(stream).unwrap();
        world.pass(50);
    }
}

/// Makes a packet of nonsense, often with checksums that are right.
fn nonsense(dice: &mut Dice, world: &World) -> Vec<u8> {
    let length = dice.below(120);
    let mut data: Vec<u8> = (0..length).map(|_| dice.word().to_be_bytes()[0]).collect();
    let from = [STRANGER, FAR, FRIEND, OWN, Ipv4Addr::UNSPECIFIED][dice.below(5)];
    let to = [OWN, OWN, OWN, Ipv4Addr::BROADCAST][dice.below(4)];
    let protocol = [TCP, UDP, ICMP, 200][dice.below(4)];
    let ports = world.judge().ports.clone();
    if data.len() >= 8 {
        // Often a port that is in use.
        let port = [80, 68, 53, ports[dice.below(ports.len())]][dice.below(4)];
        data[2..4].copy_from_slice(&port.to_be_bytes());
        if dice.percent(50) {
            let port: u16 = [80, 53, 67][dice.below(3)];
            data[..2].copy_from_slice(&port.to_be_bytes());
        }
        if protocol == UDP && dice.percent(80) {
            let length = u16::try_from(data.len()).unwrap();
            data[4..6].copy_from_slice(&length.to_be_bytes());
        }
        if protocol == TCP && data.len() >= 20 {
            if dice.percent(80) {
                let start = 5 + dice.below(data.len() / 4 - 4);
                data[12] = u8::try_from(start.min(15)).unwrap() << 4;
            }
            // Without an ACK, a refusal has wrong numbers. There is a test for that.
            if data[13] & 0x16 == 0 {
                data[13] |= ACK;
            }
        }
        let place = match protocol {
            TCP => 16,
            UDP => 6,
            _ => 2,
        };
        if data.len() >= place + 2 {
            data[place..place + 2].fill(0);
            let sum = if protocol == ICMP {
                crate::wire::checksum(&data)
            } else {
                crate::wire::checksum(&crate::wire::with_addresses(from, to, protocol, &data))
            };
            data[place..place + 2].copy_from_slice(&sum.to_be_bytes());
        }
    }
    let mut ip = Ip::new(from, to, protocol, data);
    if dice.percent(10) {
        ip.fragment = u16::try_from(dice.below(65_536)).unwrap();
    }
    if dice.percent(10) {
        ip.options = vec![1; 4 * dice.below(11)];
    }
    let mut frame = to_net(from, to, protocol, Vec::new());
    frame.body = Body::Ip(ip);
    let mut bytes = frame.bytes();
    if dice.percent(20) {
        let place = dice.below(bytes.len());
        bytes[place] = dice.word().to_be_bytes()[0];
    }
    if dice.percent(10) {
        bytes.truncate(dice.below(bytes.len()));
    }
    bytes
}

#[test]
fn nonsense_does_no_harm() {
    for seed in 0..4 {
        let world = known();
        let program = world.program(20);
        let listener = program.listen(80).unwrap();
        let (stream, flow) = program.open(FRIEND, 5_555, ALIVE);
        let mut dice = Dice::new(seed);
        for round in 0..4_000 {
            let bytes = nonsense(&mut dice, &world);
            // The judge looks at all answers, and forgets nothing that `net` may answer.
            world.give_bytes(&bytes);
            if round % 200 == 0 {
                world.pass(1_000);
                world.take();
            }
        }
        program.put(stream, b"still there");
        world.sends(flow, b"yes");
        assert_eq!(program.get(stream).unwrap(), b"yes");
        assert_eq!(world.peer(flow).got, b"still there");
        let request = program.accept(listener);
        assert!(request.waits(), "nobody can open a connection by chance");
    }
}
