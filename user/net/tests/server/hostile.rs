//! Packets of strangers that mean harm.

use std::net::Ipv4Addr;

use protocol::network::{self, State};
use smoltcp::socket::tcp;
use smoltcp::wire::{
    ArpOperation, ArpPacket, ArpRepr, EthernetAddress, EthernetFrame, EthernetProtocol,
    EthernetRepr, Icmpv4Packet, IpAddress, IpProtocol, Ipv4Packet, TcpPacket, UdpPacket,
};

use crate::common::{Dice, READY, World, answer, stream};
use crate::outside::{
    CARD_BYTES, OWN, Packet, ROUTER, Tcp, card_of, ip_packet, read_tcp, tcp_packet, udp_packet,
};

/// Corrects all checksums, as somebody who means harm would.
fn repair(packet: &mut [u8]) -> Option<()> {
    let mut frame = EthernetFrame::new_checked(packet).ok()?;
    let mut ip = Ipv4Packet::new_checked(frame.payload_mut()).ok()?;
    ip.fill_checksum();
    let (from, to) = (
        IpAddress::Ipv4(ip.src_addr()),
        IpAddress::Ipv4(ip.dst_addr()),
    );
    let protocol = ip.next_header();
    let text = ip.payload_mut();
    match protocol {
        IpProtocol::Tcp => TcpPacket::new_checked(text).ok()?.fill_checksum(&from, &to),
        IpProtocol::Udp => UdpPacket::new_checked(text).ok()?.fill_checksum(&from, &to),
        IpProtocol::Icmp => Icmpv4Packet::new_checked(text).ok()?.fill_checksum(),
        _ => {}
    }
    Some(())
}

/// Makes a packet that could come from somebody who sees everything that `net` sends.
fn forge(dice: &mut Dice, sent: &[Packet]) -> Packet {
    if sent.is_empty() || dice.one_in(6) {
        let protocol = [1, 6, 17, 99][dice.index(4)];
        let text: Vec<u8> = (0..dice.below(200))
            .map(|_| dice.word().to_le_bytes()[0])
            .collect();
        let to = [OWN, Ipv4Addr::BROADCAST][usize::from(dice.one_in(5))];
        let mut packet = ip_packet(
            (card_of(ROUTER), CARD_BYTES),
            (ROUTER, to),
            protocol.into(),
            &text,
        );
        repair(&mut packet);
        return packet;
    }
    let mut packet = sent[dice.index(sent.len())].clone();
    if let Some(tcp) = read_tcp(&packet)
        && !dice.one_in(5)
    {
        // Near the edge of what the connection takes.
        let near = |dice: &mut Dice| match dice.below(6) {
            0..=2 => 0,
            3 => i32::try_from(dice.below(5)).unwrap() - 2,
            4 => 65_533 + i32::try_from(dice.below(5)).unwrap(),
            _ => i32::try_from(dice.below(140_000)).unwrap() - 70_000,
        };
        let length = i32::try_from(tcp.count).unwrap() + i32::from(tcp.syn) + i32::from(tcp.fin);
        let flags = dice.word();
        let forged = Tcp {
            from: tcp.to,
            to: tcp.from,
            number: tcp.confirmed.wrapping_add(near(dice)),
            confirmed: tcp.number.wrapping_add(length).wrapping_add(near(dice)),
            syn: flags & 7 == 0,
            ack: flags >> 3 & 7 != 0,
            fin: flags >> 6 & 3 == 0,
            rst: flags >> 8 & 15 == 0,
            count: 0,
        };
        let text = vec![7; [0, 0, 1, 2, 1_000, 1_460][dice.index(6)]];
        packet = tcp_packet((card_of(tcp.to.0), CARD_BYTES), forged, &text);
    } else {
        // It comes back with sender and receiver exchanged.
        let (to, from) = packet.split_at_mut(6);
        to.swap_with_slice(&mut from[..6]);
        if packet.len() >= 34 && packet[12..14] == [8, 0] {
            let (from, to) = packet[26..34].split_at_mut(4);
            from.swap_with_slice(to);
        }
    }
    for _ in 0..dice.below(3) {
        let index = dice.index(packet.len());
        packet[index] = [0, 1, 0xff, dice.word().to_le_bytes()[0]][dice.index(4)];
    }
    if dice.one_in(8) {
        packet.truncate(dice.index(packet.len() + 1));
    }
    if !dice.one_in(6) {
        repair(&mut packet);
    }
    packet
}

#[test]
fn nothing_from_outside_stops_it() {
    for seed in 0..100 {
        let mut dice = Dice::new(seed);
        let world = World::new();
        let programs: Vec<_> = (20..24).map(|one| world.program(one)).collect();
        let listener = programs[0].listen(80).unwrap();
        let mut outside = world.outside.borrow_mut();
        outside.computer(ROUTER).listen(90);
        outside.names = Box::new(|_| vec![]);
        drop(outside);
        let mut open = vec![programs[0].connected((ROUTER, 90)).unwrap()];
        let requests = [
            programs[1].look_up("example.org"),
            programs[2].ping(Ipv4Addr::new(10, 0, 2, 99), 8, 10_000),
            programs[3].connect((Ipv4Addr::new(10, 0, 2, 99), 80)),
        ];
        let mut sent = Vec::new();
        for _ in 0..150 {
            let mut outside = world.outside.borrow_mut();
            sent.append(&mut outside.sent);
            let old = sent.len().saturating_sub(20);
            sent.drain(..old);
            let count = dice.below(6);
            let forged = (0..count).map(|_| forge(&mut dice, &sent));
            let forged: Vec<_> = forged.collect();
            outside.more.extend(forged);
            if dice.one_in(3) {
                let from = 4_000 + u16::try_from(dice.below(1_000)).unwrap();
                outside.computer(ROUTER).connect((OWN, 80), from);
            }
            drop(outside);
            world.run();
            if dice.one_in(3)
                && let Some(Ok(network::Answer::Accept { stream, .. })) =
                    answer(&programs[0].accept(listener))
            {
                open.push(stream);
            }
            if let Some(stream) = open.last().copied() {
                match dice.below(6) {
                    0 | 1 => drop(programs[0].write(stream, &[9; 5_000])),
                    2 | 3 => drop(programs[0].read(stream, 3_000)),
                    4 if dice.one_in(3) => {
                        open.pop();
                        programs[0].close(stream).unwrap();
                    }
                    _ => {}
                }
            }
            world.pass([0, 1, 10, 300, 2_000][dice.index(5)]);
        }
        // Everybody has an answer in the end, and all is as before.
        world.pass(31_000);
        assert!(
            requests.iter().all(|one| answer(one).is_some()),
            "run {seed}"
        );
        assert!(matches!(world.state(), State::Ready(_)), "run {seed}");
        world.end(20);
        world.pass(70_000);
        let last = world.program(60);
        world.outside.borrow_mut().computer(ROUTER).listen(91);
        assert!(last.connected((ROUTER, 91)).is_ok(), "run {seed}");
    }
}

/// Sends one packet, and returns what `net` answers.
fn provoke(world: &World, packet: Packet) -> Vec<Packet> {
    world.outside.borrow_mut().sent.clear();
    world.outside.borrow_mut().more.push(packet);
    world.run();
    let mut outside = world.outside.borrow_mut();
    std::mem::take(&mut outside.sent)
}

/// Returns the kind and the code of a report of a mistake.
fn mistake(packet: &[u8]) -> Option<(u8, u8)> {
    let frame = EthernetFrame::new_checked(packet).ok()?;
    let ip = Ipv4Packet::new_checked(frame.payload()).ok()?;
    let is_icmp =
        frame.ethertype() == EthernetProtocol::Ipv4 && ip.next_header() == IpProtocol::Icmp;
    is_icmp.then(|| (ip.payload()[0], ip.payload()[1]))
}

#[test]
fn a_stranger_gets_few_answers() {
    let world = World::new();
    let cards = (card_of(ROUTER), CARD_BYTES);
    let syn = Tcp {
        from: (ROUTER, 5_000),
        to: (OWN, 80),
        number: 1,
        confirmed: 0,
        syn: true,
        ack: false,
        fin: false,
        rst: false,
        count: 0,
    };
    // It knows the card of the router from now on.
    provoke(&world, tcp_packet(cards, syn, &[]));

    let refused = provoke(&world, tcp_packet(cards, syn, &[]));
    assert_eq!(refused.len(), 1);
    assert!(read_tcp(&refused[0]).unwrap().rst);
    let no_port = provoke(&world, udp_packet(cards, (ROUTER, 1), (OWN, 2), b"x"));
    assert_eq!(
        no_port.iter().map(|one| mistake(one)).collect::<Vec<_>>(),
        [Some((3, 3))]
    );
    let unknown = provoke(&world, ip_packet(cards, (ROUTER, OWN), 99.into(), b"x"));
    assert_eq!(
        unknown.iter().map(|one| mistake(one)).collect::<Vec<_>>(),
        [Some((3, 2))]
    );

    // And none to all of these.
    let good = tcp_packet(cards, syn, &[]);
    let everybody = Ipv4Addr::new(10, 0, 2, 255);
    let mut silent = vec![
        tcp_packet(cards, Tcp { rst: true, ..syn }, &[]),
        udp_packet(cards, (ROUTER, 1), (everybody, 2), b"x"),
        udp_packet(cards, (ROUTER, 1), (Ipv4Addr::BROADCAST, 2), b"x"),
        udp_packet((card_of(ROUTER), [0xff; 6]), (ROUTER, 1), (OWN, 2), b"x"),
        udp_packet(cards, (ROUTER, 67), (OWN, 68), b"x"),
        udp_packet(cards, (ROUTER, 1), (Ipv4Addr::new(10, 0, 2, 16), 2), b"x"),
        good[..good.len() - 1].to_vec(),
    ];
    for from in [
        OWN,
        everybody,
        Ipv4Addr::BROADCAST,
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::new(224, 0, 0, 1),
    ] {
        silent.push(udp_packet(cards, (from, 1), (OWN, 2), b"x"));
        let from = (from, 5_000);
        silent.push(tcp_packet(cards, Tcp { from, ..syn }, &[]));
    }
    // Each damaged byte shows.
    for index in 14..good.len() {
        let mut packet = good.clone();
        packet[index] ^= 0x10;
        silent.push(packet);
    }
    // A fragment: "more follow", or not the first one.
    for bytes in [[0x20, 0], [0, 1]] {
        let mut packet = good.clone();
        packet[20..22].copy_from_slice(&bytes);
        repair(&mut packet);
        silent.push(packet);
    }
    for (index, packet) in silent.into_iter().enumerate() {
        assert_eq!(
            provoke(&world, packet),
            Vec::<Packet>::new(),
            "packet {index}"
        );
    }
    assert_eq!(world.state(), State::Ready(READY));
}

#[test]
fn it_says_who_it_is_only_for_its_own_address() {
    let world = World::new();
    let ask = |target| {
        let question = ArpRepr::EthernetIpv4 {
            operation: ArpOperation::Request,
            source_hardware_addr: EthernetAddress(card_of(ROUTER)),
            source_protocol_addr: ROUTER,
            target_hardware_addr: EthernetAddress([0; 6]),
            target_protocol_addr: target,
        };
        let header = EthernetRepr {
            src_addr: EthernetAddress(card_of(ROUTER)),
            dst_addr: EthernetAddress::BROADCAST,
            ethertype: EthernetProtocol::Arp,
        };
        let mut packet = vec![0; header.buffer_len() + question.buffer_len()];
        let mut frame = EthernetFrame::new_unchecked(&mut packet);
        header.emit(&mut frame);
        question.emit(&mut ArpPacket::new_unchecked(frame.payload_mut()));
        provoke(&world, packet).len()
    };
    assert_eq!(ask(OWN), 1);
    assert_eq!(ask(Ipv4Addr::new(10, 0, 2, 16)), 0);
    assert_eq!(ask(Ipv4Addr::BROADCAST), 0);
}

#[test]
fn a_flood_does_not_stop_the_others() {
    let world = World::new();
    let program = world.program(20);
    let there = world.outside.borrow_mut().computer(ROUTER).listen(80);
    let request = program.connect((ROUTER, 80));
    let cards = (card_of(ROUTER), CARD_BYTES);
    let driver = world.driver();
    driver.room.set(8);
    let mut answers = 0;
    let bytes = vec![5; 50_000];
    let mut got = 0;
    for round in 0..400 {
        // Each of these would get an answer.
        let flood = (0..56).map(|port| udp_packet(cards, (ROUTER, 1), (OWN, 2 + port), b"x"));
        let mut packets: Vec<_> = flood.collect();
        let now = world.time.now();
        packets.extend(world.outside.borrow_mut().packets(now, 8));
        for packet in driver.exchange(&packets).unwrap() {
            answers += u32::from(mistake(&packet).is_some());
            world.outside.borrow_mut().take(packet, now);
        }
        world.tick();
        if round == 50 {
            let stream = stream(&request).expect("no connection").unwrap();
            program.put(stream, &bytes);
        }
        let mut outside = world.outside.borrow_mut();
        got += outside.computer(ROUTER).receive(there).len();
        assert!(outside.computer(ROUTER).tcp(there).state() != tcp::State::Closed);
    }
    assert!(answers > 100, "{answers}");
    assert_eq!(got, bytes.len());
}
