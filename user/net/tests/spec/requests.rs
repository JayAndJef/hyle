//! What a request must look like, who may ask what, and streams that several programs use.

use std::net::Ipv4Addr;

use protocol::{Message, Name, programs};
use runtime::either::Either;

use crate::lan::{ALIVE, FAR, FRIEND, OWN};
use crate::world::{
    ACCEPT, ADMIT, BUFFER, CARD_INFO, CLOSE, CONNECT, ENDS, EXISTS, FINISH, HEAR, KIND, LIMIT,
    LISTEN, LOOK_UP, NO_NETWORK, NOT_ALLOWED, NOT_FOUND, PING, Program, READ, READ_NOW, READY,
    STATE, STOP, TAKE_BACK, UNKNOWN, WRITE, WRITE_NOW, World, word, wrong,
};

#[test]
fn versions() {
    let world = World::without_card();
    let program = world.program(20);
    assert_eq!(program.ask(0x11_0000, [0; 4]), Ok([17, 1, 0, 0]));
    assert_eq!(program.ask(0x5_0000, [0; 4]), Ok([5, 3, 0, 0]));
    // There is one buffer for both protocols.
    let first = program.ask(0x11_0001, [0; 4]).unwrap();
    assert_eq!(first[1..], [16, 0, 0]);
    assert_eq!(program.ask(BUFFER, [0; 4]), Ok(first));
    let other = world.program(21).ask(BUFFER, [0; 4]).unwrap();
    assert_ne!(other[0], first[0]);
}

#[test]
fn operations_that_do_not_exist() {
    let world = World::new();
    let program = world.program(20);
    let network = (2..16).chain(26..60).map(|number| 0x11_0000 + number);
    let streams = (2..16).chain(26..60).map(|number| 0x5_0000 + number);
    let others = [
        0,
        16,
        0xfa17,
        0xffff,
        0x1_0010,
        0x4_0000,
        0x13_0010,
        0x1_0011_0010,
        1 << 63 | STATE,
        u64::MAX,
    ];
    for label in network.chain(streams).chain(others) {
        assert_eq!(program.ask(label, [9; 4]), Err(UNKNOWN), "{label:x}");
    }
}

#[test]
fn words_that_are_not_used() {
    let world = World::new();
    let program = world.program(20);
    program.buffer();
    let used = [
        (0x11_0000, 0),
        (0x11_0001, 0),
        (CONNECT, 2),
        (FINISH, 1),
        (LISTEN, 1),
        (ACCEPT, 1),
        (STOP, 1),
        (ENDS, 1),
        (LOOK_UP, 1),
        (PING, 3),
        (STATE, 0),
        (CARD_INFO, 0),
        (0x5_0000, 0),
        (BUFFER, 0),
        (READ, 2),
        (WRITE, 2),
        (CLOSE, 1),
        (ADMIT, 2),
        (TAKE_BACK, 1),
        (KIND, 1),
        (READ_NOW, 2),
        (WRITE_NOW, 2),
        (READY, 2),
        (HEAR, 0),
    ];
    for (label, count) in used {
        for place in count..4 {
            for value in [1, 1 << 40] {
                // The words that are used are wrong too, but these count first.
                let mut words = [0; 4];
                words[place] = value;
                assert_eq!(program.ask(label, words), Err(wrong(0)), "{label:x}");
            }
        }
    }
}

#[test]
fn a_capability_that_nobody_wants() {
    let world = World::new();
    let program = world.program(20);
    let capability = world.net.capability();
    let answer = program.send(STATE, [0; 4], Some(capability));
    assert_eq!(answer.now().unwrap()[0], 3);
    assert_eq!(world.net.held(capability), 0);
}

#[test]
fn numbers_that_no_program_has() {
    let world = World::new();
    for badge in [0, 1 << 48 | 20, 1 << 62 | 20] {
        for label in [STATE, 0x11_0000, 0xffff_ffff] {
            let message = Message {
                label,
                words: [0; 4],
                capability: None,
            };
            let answer = world.net.message(badge, message).unwrap();
            assert_eq!((answer.label, answer.words), (4, [0; 4]), "{badge:x}");
        }
    }
}

#[test]
fn who_may_do_what() {
    let world = World::new();
    world.lan().servers.insert((FRIEND, 80), ALIVE);
    let names: [(&[&str], bool, bool); 3] = [
        (&["network"], true, false),
        (&["network-listen"], false, true),
        (&["network", "network-listen"], true, true),
    ];
    for (number, (names, may_connect, may_listen)) in (20..).zip(names) {
        let program = world.limited(number, names);
        program.buffer();
        // Everybody may ask this.
        assert_eq!(program.ask(STATE, [0; 4]).unwrap()[0], 3);
        assert!(program.ask(CARD_INFO, [0; 4]).is_ok());
        assert_eq!(program.ask(0x11_0000, [0; 4]), Ok([17, 1, 0, 0]));
        assert_eq!(program.ask(TAKE_BACK, [5, 0, 0, 0]), Ok([0; 4]));
        for request in [
            program.connect(FRIEND, 80),
            program.ping(FRIEND, 1, 100),
            program.look_up("example.org"),
        ] {
            let is_refused = request.answer() == Some(Err(NOT_ALLOWED));
            assert_eq!(is_refused, !may_connect, "{names:?}");
        }
        world.run();
        let port = 1_000 + u16::try_from(number).unwrap();
        assert_eq!(program.listen(port).is_ok(), may_listen, "{names:?}");
        if !may_listen {
            assert_eq!(program.listen(port), Err(NOT_ALLOWED));
            assert_eq!(program.ask(LISTEN, [0; 4]), Err(wrong(1)));
            assert_eq!(program.ask(ACCEPT, [1, 0, 0, 0]), Err(NOT_FOUND));
            assert_eq!(program.ask(STOP, [1, 0, 0, 0]), Err(NOT_FOUND));
        }
    }
    // It asks the root program only once about each of them.
    let root = world.root.server();
    for number in 20..23 {
        for name in ["network", "network-listen"] {
            let asked = root.requests().iter().filter(|(_, request)| {
                let Either::Second(programs::Request::MayConnect {
                    program,
                    name: other,
                }) = request
                else {
                    return false;
                };
                *program == number && *other == Name::new(name).unwrap()
            });
            assert!(asked.count() <= 1);
        }
    }
}

#[test]
fn errors_of_connect() {
    let world = World::without_card();
    let program = world.program(20);
    let stranger = world.limited(21, &["network-listen"]);
    let addresses = [
        "0.0.0.0",
        "0.255.255.255",
        "127.0.0.0",
        "127.255.255.255",
        "224.0.0.0",
        "239.1.2.3",
        "240.0.0.0",
        "255.255.255.255",
    ];
    let ask = |program: &Program<'_>, address, port| program.ask(CONNECT, [address, port, 0, 0]);
    for address in addresses {
        let address = word(address.parse().unwrap());
        assert_eq!(ask(&program, address, 0), Err(wrong(1)), "{address:x}");
        assert_eq!(ask(&stranger, address, 80), Err(wrong(1)));
    }
    assert_eq!(ask(&program, 1 << 32, 80), Err(wrong(1)));
    assert_eq!(ask(&program, 1 << 32 | word(FRIEND), 80), Err(wrong(1)));
    for port in [0, 65_536, u64::MAX] {
        assert_eq!(ask(&program, word(FRIEND), port), Err(wrong(2)));
        assert_eq!(ask(&stranger, word(FRIEND), port), Err(wrong(2)));
    }
    assert_eq!(ask(&stranger, word(FRIEND), 80), Err(NOT_ALLOWED));
    for address in ["1.0.0.0", "126.255.255.255", "128.0.0.0", "223.255.255.255"] {
        let address = word(address.parse().unwrap());
        assert_eq!(ask(&program, address, 65_535), Err(NO_NETWORK));
    }
    // Without a network, nobody knows which one is the own address.
    assert_eq!(ask(&program, word(OWN), 80), Err(NO_NETWORK));
    let world = World::new();
    let program = world.program(20);
    for address in [OWN, Ipv4Addr::new(10, 0, 2, 255)] {
        assert_eq!(ask(&program, word(address), 80), Err(wrong(1)));
    }
    // This is the address of a computer, although it ends in 255.
    world
        .lan()
        .servers
        .insert((Ipv4Addr::new(10, 0, 3, 255), 80), ALIVE);
    let request = program.connect(Ipv4Addr::new(10, 0, 3, 255), 80);
    world.run();
    assert!(request.one().is_ok());
}

#[test]
fn errors_of_listeners() {
    let world = World::without_card();
    let [first, second, third] = [20, 21, 22].map(|number| world.program(number));
    for port in [0, 65_536, u64::MAX] {
        assert_eq!(first.ask(LISTEN, [port, 0, 0, 0]), Err(wrong(1)));
    }
    let one = first.listen(1).unwrap();
    let two = first.listen(65_535).unwrap();
    assert_ne!(one, two);
    assert_eq!(first.listen(80), Err(LIMIT));
    // That somebody listens there counts before the limit, also if it is the same program.
    assert_eq!(first.listen(1), Err(EXISTS));
    assert_eq!(second.listen(1), Err(EXISTS));
    let three = second.listen(80).unwrap();
    second.listen(81).unwrap();
    assert_eq!(third.listen(82), Err(LIMIT));
    assert_eq!(third.listen(81), Err(EXISTS));
    // Nobody else has it.
    assert_eq!(second.ask(ACCEPT, [one, 0, 0, 0]), Err(NOT_FOUND));
    assert_eq!(second.ask(STOP, [one, 0, 0, 0]), Err(NOT_FOUND));
    assert_eq!(first.ask(STOP, [0; 4]), Err(NOT_FOUND));
    assert_eq!(first.ask(STOP, [one, 0, 0, 0]), Ok([0; 4]));
    assert_eq!(first.ask(STOP, [one, 0, 0, 0]), Err(NOT_FOUND));
    assert_eq!(first.ask(ACCEPT, [one, 0, 0, 0]), Err(NOT_FOUND));
    assert_ne!(third.listen(1).unwrap(), one);
    // The listeners of a program end with it.
    second.end();
    third.listen(80).unwrap();
    assert_eq!(third.ask(ACCEPT, [three, 0, 0, 0]), Err(NOT_FOUND));
}

#[test]
fn errors_of_streams() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = {
        // Only `read` and `write` need the buffer.
        let result = program.opened();
        for label in [READ, WRITE] {
            let words = [result.0, 0, 0, 0];
            assert_eq!(program.ask(label, words), Err(NOT_ALLOWED), "no buffer");
        }
        result
    };
    program.buffer();
    let other = world.program(21);
    other.buffer();
    for label in [READ, WRITE] {
        for count in [0, 65_537, u64::MAX] {
            assert_eq!(program.ask(label, [stream, count, 0, 0]), Err(wrong(2)));
            assert_eq!(program.ask(label, [0, count, 0, 0]), Err(wrong(2)));
        }
        for number in [0, stream + 1, u64::MAX] {
            assert_eq!(program.ask(label, [number, 1, 0, 0]), Err(NOT_FOUND));
        }
        assert_eq!(other.ask(label, [stream, 65_536, 0, 0]), Err(NOT_FOUND));
    }
    for label in [CLOSE, KIND, ENDS, FINISH] {
        assert_eq!(program.ask(label, [stream + 1, 0, 0, 0]), Err(NOT_FOUND));
        assert_eq!(other.ask(label, [stream, 0, 0, 0]), Err(NOT_FOUND));
    }
    assert_eq!(program.ask(KIND, [stream, 0, 0, 0]), Ok([4, 3, 0, 0]));
    for number in [0, 1 << 48, u64::MAX, 20] {
        // That counts before the stream.
        assert_eq!(
            program.ask(ADMIT, [stream + 1, number, 0, 0]),
            Err(wrong(2))
        );
    }
    assert_eq!(program.ask(ADMIT, [stream + 1, 21, 0, 0]), Err(NOT_FOUND));
    assert_eq!(
        program.ask(ADMIT, [stream, (1 << 48) - 1, 0, 0]),
        Ok([0; 4])
    );
    assert_eq!(program.ask(TAKE_BACK, [u64::MAX, 0, 0, 0]), Ok([0; 4]));
}

#[test]
fn numbers_of_streams_and_listeners() {
    let world = World::new();
    let program = world.program(20);
    let mut numbers = Vec::new();
    for round in 0..6 {
        let listener = program.listen(80).unwrap();
        let (stream, _) = program.open(FRIEND, 100 + round, ALIVE);
        let flow = world.call_in((FAR, 3_000 + round), 80, ALIVE);
        let (accepted, found) = program.accepted(listener);
        assert_eq!(flow, found);
        for label in [CLOSE, KIND, ENDS, FINISH] {
            assert_eq!(program.ask(label, [listener, 0, 0, 0]), Err(NOT_FOUND));
        }
        for label in [ACCEPT, STOP] {
            assert_eq!(program.ask(label, [stream, 0, 0, 0]), Err(NOT_FOUND));
        }
        numbers.extend([listener, stream, accepted]);
        for stream in [stream, accepted] {
            assert_eq!(program.close(stream), Ok([0; 4]));
        }
        assert_eq!(program.ask(STOP, [listener, 0, 0, 0]), Ok([0; 4]));
    }
    assert!(numbers.iter().all(|number| *number >= 1));
    let count = numbers.len();
    numbers.sort_unstable();
    numbers.dedup();
    assert_eq!(numbers.len(), count, "a number twice");
}

#[test]
fn two_programs_with_one_stream() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    world.set_creator(30, 20);
    let child = world.program(30);
    assert_eq!(program.ask(ADMIT, [stream, 30, 0, 0]), Ok([0; 4]));
    assert_eq!(program.ask(ADMIT, [stream, 30, 0, 0]), Ok([0; 4]));
    // The admission counts as a user.
    assert_eq!(program.close(stream), Ok([0; 4]));
    assert_eq!(program.close(stream), Err(NOT_FOUND));
    assert!(!world.peer(flow).has_end);
    assert_eq!(child.ask(KIND, [stream, 0, 0, 0]), Ok([4, 3, 0, 0]));
    child.put(stream, b"from the child");
    assert_eq!(world.peer(flow).got, b"from the child");
    world.sends(flow, b"and back");
    assert_eq!(child.get(stream).unwrap(), b"and back");
    child.end();
    world.run();
    assert!(world.peer(flow).has_end, "the last user is gone");
}

#[test]
fn only_the_creator_can_admit() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = program.opened();
    world.set_creator(30, 21);
    assert_eq!(program.ask(ADMIT, [stream, 30, 0, 0]), Ok([0; 4]));
    let child = world.program(30);
    assert_eq!(child.ask(KIND, [stream, 0, 0, 0]), Err(NOT_FOUND));
    // What a creator takes back is gone, unless the program has used it.
    world.set_creator(31, 20);
    world.set_creator(32, 20);
    for number in [31, 32] {
        assert_eq!(program.ask(ADMIT, [stream, number, 0, 0]), Ok([0; 4]));
    }
    let [late, early] = [31, 32].map(|number| world.program(number));
    early.ask(STATE, [0; 4]).unwrap();
    for number in [31, 32] {
        assert_eq!(program.ask(TAKE_BACK, [number, 0, 0, 0]), Ok([0; 4]));
    }
    assert_eq!(late.ask(KIND, [stream, 0, 0, 0]), Err(NOT_FOUND));
    assert_eq!(early.ask(KIND, [stream, 0, 0, 0]), Ok([4, 3, 0, 0]));
}

#[test]
fn a_child_that_may_only_listen() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let child = world.limited(30, &["network-listen"]);
    world.set_creator(30, 20);
    program.ask(ADMIT, [stream, 30, 0, 0]).unwrap();
    // It uses the stream that it has got, but opens none.
    child.put(stream, b"hello");
    assert_eq!(world.peer(flow).got, b"hello");
    assert_eq!(child.connect(FRIEND, 80).now(), Err(NOT_ALLOWED));
    world.judge().connects.clear();
}

#[test]
fn two_hundred_and_fifty_six_admissions() {
    let world = World::new();
    let program = world.program(20);
    let streams = [(); 4].map(|()| program.opened().0);
    for number in 100..164 {
        for stream in streams {
            assert_eq!(program.ask(ADMIT, [stream, number, 0, 0]), Ok([0; 4]));
        }
    }
    let stream = streams[0];
    assert_eq!(program.ask(ADMIT, [stream, 164, 0, 0]), Err(LIMIT));
    assert_eq!(
        program.ask(ADMIT, [stream, 100, 0, 0]),
        Ok([0; 4]),
        "it is there"
    );
    program.ask(TAKE_BACK, [130, 0, 0, 0]).unwrap();
    for stream in streams {
        assert_eq!(program.ask(ADMIT, [stream, 164, 0, 0]), Ok([0; 4]));
    }
    assert_eq!(program.ask(ADMIT, [stream, 165, 0, 0]), Err(LIMIT));
    // One that ends without having asked anything makes room too.
    world.end(110);
    world.run();
    assert_eq!(program.ask(ADMIT, [stream, 165, 0, 0]), Ok([0; 4]));
}

/// Those that are taken back take no place, although they go on running.
#[test]
fn a_thousand_programs_can_be_taken_back() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = program.opened();
    for number in 1_000..2_000 {
        assert_eq!(program.ask(ADMIT, [stream, number, 0, 0]), Ok([0; 4]));
        assert_eq!(program.ask(TAKE_BACK, [number, 0, 0, 0]), Ok([0; 4]));
    }
}

/// "It ends with that program, and with the one that is admitted."
#[test]
fn an_admission_ends_with_either_program() {
    for ends_first in [20, 30] {
        let world = World::new();
        let program = world.program(20);
        let (stream, flow) = program.opened();
        world.set_creator(30, 20);
        program.ask(ADMIT, [stream, 30, 0, 0]).unwrap();
        assert_eq!(program.close(stream), Ok([0; 4]));
        world.run();
        assert!(!world.peer(flow).has_end, "the admission is a user");
        world.end(ends_first);
        world.run();
        assert!(world.peer(flow).has_end, "{ends_first} was the last one");
    }
}

/// "A server without room for another client answers the request in step 4 with `LimitReached`.
/// The admissions stay." `net` has room for 32, so this can happen here.
#[test]
fn an_admission_waits_for_a_place() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = program.opened();
    world.set_creator(30, 20);
    program.ask(ADMIT, [stream, 30, 0, 0]).unwrap();
    for number in 101..132 {
        world.program(number).ask(STATE, [0; 4]).unwrap();
        world.program(number).buffer();
    }
    let child = world.program(30);
    for _ in 0..2 {
        assert_eq!(child.ask(KIND, [stream, 0, 0, 0]), Err(LIMIT));
    }
    world.end(110);
    world.run();
    assert_eq!(child.ask(KIND, [stream, 0, 0, 0]), Ok([4, 3, 0, 0]));
}

/// "This also succeeds if there is no such program [...]. Then the server keeps nothing."
#[test]
fn a_program_that_has_ended_is_admitted_to_nothing() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    world.set_creator(30, 20);
    world.end(30);
    assert_eq!(program.ask(ADMIT, [stream, 30, 0, 0]), Ok([0; 4]));
    assert_eq!(program.close(stream), Ok([0; 4]));
    world.run();
    assert!(world.peer(flow).has_end, "nobody uses it any more");
}
