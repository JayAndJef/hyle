//! Rights and limits, and that nobody can take more.

use std::net::Ipv4Addr;

use protocol::network::{self, REFUSED};
use protocol::{Error, streams};
use smoltcp::socket::tcp::State;

use crate::common::{DRIVER, Program, SECOND, World, answer, host, port, stream};
use crate::outside::{OWN, ROUTER};

/// An address at which nobody answers.
const NOBODY: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 200);

#[test]
fn each_name_allows_its_own() {
    let world = World::new();
    let connect = network::Request::Connect {
        host: host(ROUTER),
        port: port(80),
    };
    let ping = network::Request::Ping {
        host: host(ROUTER),
        bytes: 1,
        milliseconds: 1,
    };
    let look_up = network::Request::LookUp { length: 1 };
    let listen = network::Request::Listen { port: port(80) };
    let listens = world.limited(20, &["network-listen"]);
    listens.buffer();
    for request in [connect, ping, look_up] {
        assert_eq!(listens.ask(request), Err(Error::NotAllowed));
    }
    assert!(listens.ask(listen).is_ok());
    let connects = world.limited(21, &["network"]);
    assert_eq!(connects.ask(listen), Err(Error::NotAllowed));
    assert_eq!(connects.connected((ROUTER, 80)), Err(REFUSED));
    // The rest works with either.
    for program in [listens, connects] {
        assert!(program.ask(network::Request::State).is_ok());
        assert!(program.ask(network::Request::Card).is_ok());
        assert!(program.ask(streams::Request::Describe).is_ok());
    }
    // And with neither, nothing does.
    let nothing = world.limited(22, &["clock"]);
    assert_eq!(
        nothing.ask(network::Request::Describe),
        Err(Error::NotAllowed)
    );
    assert_eq!(
        nothing.ask(streams::Request::Buffer),
        Err(Error::NotAllowed)
    );
}

#[test]
fn the_root_program_is_asked_only_once() {
    let world = World::new();
    let program = world.program(20);
    program.state();
    let count = world.root.server().requests().len();
    for _ in 0..10 {
        program.state();
        let _ = program.listen(80);
    }
    assert_eq!(world.root.server().requests().len(), count);
}

#[test]
fn there_are_at_most_32_clients() {
    let world = World::new();
    // Somebody has asked for the state already.
    let programs: Vec<_> = (20..51).map(|number| world.program(number)).collect();
    for program in &programs {
        program.buffer();
    }
    let more = world.program(60);
    let request = network::Request::State;
    assert_eq!(more.ask(request), Err(Error::LimitReached));
    assert_eq!(more.ask(streams::Request::Buffer), Err(Error::LimitReached));
    // The driver has a place of its own.
    world.end(DRIVER);
    world.start_driver(11);
    world.end(25);
    assert!(more.ask(request).is_ok());
}

/// Opens connections at which nobody answers yet, with one program for each.
fn connect_all<'w>(
    world: &'w World,
    from: u64,
    count: u64,
) -> Vec<(Program<'w>, crate::common::Request<network::Request>)> {
    let programs = (from..from + count).map(|number| {
        let program = world.program(number);
        let request = program.connect((NOBODY, 80));
        (program, request)
    });
    programs.collect()
}

#[test]
fn thirty_programs_can_wait() {
    let world = World::new();
    let waiting = connect_all(&world, 20, 31);
    assert!(waiting[..30].iter().all(|(_, one)| answer(one).is_none()));
    assert_eq!(stream(&waiting[30].1), Some(Err(Error::LimitReached)));
    // Everybody else is still served.
    let (program, _) = &waiting[30];
    program.state();
    let listener = program.listen(80).unwrap();
    assert_eq!(
        answer(&program.accept(listener)),
        Some(Err(Error::LimitReached))
    );
    let ping = program.ping(ROUTER, 1, 100);
    assert_eq!(crate::common::pinged(&ping), Some(Err(Error::LimitReached)));
    let name = program.look_up("example.org");
    assert_eq!(program.found(&name), Some(Err(Error::LimitReached)));
    world.pass(31 * SECOND);
    assert!(waiting[..30].iter().all(|(_, one)| answer(one).is_some()));
    assert!(answer(&program.accept(listener)).is_none());
}

#[test]
fn a_program_can_have_sixteen_connections() {
    let world = World::new();
    let open = |program: &Program<'_>| {
        world.outside.borrow_mut().computer(ROUTER).listen(80);
        program.connected((ROUTER, 80))
    };
    let first = world.program(20);
    let streams: Vec<_> = (0..16).map(|_| open(&first).unwrap()).collect();
    assert_eq!(open(&first), Err(Error::LimitReached));
    // Closing is not enough. The other side has to end it too.
    assert_eq!(first.close(streams[0]), Ok(()));
    world.run();
    assert_eq!(open(&first), Err(Error::LimitReached));
    let second = world.program(21);
    for _ in 0..16 {
        open(&second).unwrap();
    }
    let third = world.program(22);
    assert_eq!(open(&third), Err(Error::LimitReached));
    world.end(20);
    world.run();
    // They still send their end, for at most a minute.
    world.pass(61 * SECOND);
    assert!(open(&third).is_ok());
}

#[test]
fn a_program_that_connects_to_nobody_keeps_nobody_waiting() {
    let world = World::new();
    let busy = world.program(20);
    let helpers: Vec<_> = (30..46).map(|number| world.program(number)).collect();
    let mut requests = Vec::new();
    for (index, helper) in (100..).zip(&helpers) {
        // Each one asks for another card.
        let nobody = Ipv4Addr::new(10, 0, 2, index);
        requests.push(helper.connect((nobody, 80)));
    }
    // By now, the library has forgotten the number of the router.
    for _ in 0..3 {
        world.pass(25 * SECOND);
        for (index, helper) in (100..).zip(&helpers) {
            let nobody = Ipv4Addr::new(10, 0, 2, index);
            requests.push(helper.connect((nobody, 80)));
        }
    }
    assert_eq!(busy.connected((ROUTER, 80)), Err(REFUSED));
    let name = busy.look_up("example.org");
    world.run();
    assert_eq!(busy.found(&name), Some(Ok(vec![ROUTER])));
}

#[test]
fn strangers_cannot_take_all_connections() {
    let world = World::new();
    let programs = [20, 21, 22, 23].map(|number| world.program(number));
    let mut listeners = Vec::new();
    for (program, at) in programs.iter().zip([80, 81, 82, 83]) {
        listeners.push(program.listen(at).unwrap());
    }
    let mut open = 0;
    for from in 0..40 {
        let at = 80 + from % 4;
        let mut outside = world.outside.borrow_mut();
        let there = outside.computer(ROUTER).connect((OWN, at), 5_000 + from);
        drop(outside);
        world.run();
        let mut outside = world.outside.borrow_mut();
        let is_open = outside.computer(ROUTER).tcp(there).state() == State::Established;
        drop(outside);
        if is_open {
            open += 1;
            let index = usize::from(from % 4);
            programs[index].accepted(listeners[index]);
        }
    }
    assert_eq!(open, 16);
    let program = world.program(30);
    for _ in 0..16 {
        world.outside.borrow_mut().computer(ROUTER).listen(90);
        assert!(program.connected((ROUTER, 90)).is_ok());
    }
}

#[test]
fn a_program_that_never_reads_cannot_collect_bytes_for_ever() {
    let world = World::new();
    let program = world.program(20);
    let mut count = 0;
    // Each connection has bytes, and then ends. It does not count any more, but its bytes stay.
    for _ in 0..60 {
        let there = world.outside.borrow_mut().computer(ROUTER).listen(80);
        let Ok(_) = program.connected((ROUTER, 80)) else {
            break;
        };
        count += 1;
        let mut outside = world.outside.borrow_mut();
        outside.computer(ROUTER).send(there, &[1; 65_535]);
        drop(outside);
        world.pass(50);
        let mut outside = world.outside.borrow_mut();
        outside.computer(ROUTER).tcp(there).abort();
        drop(outside);
        world.run();
    }
    assert_eq!(count, 16);
    // Others do not notice.
    world.outside.borrow_mut().computer(ROUTER).listen(80);
    assert!(world.program(21).connected((ROUTER, 80)).is_ok());
}

#[test]
fn a_program_can_use_64_streams() {
    let world = World::new();
    let program = world.program(20);
    let mut there = Vec::new();
    for _ in 0..64 {
        let mut outside = world.outside.borrow_mut();
        let socket = outside.computer(ROUTER).listen(80);
        drop(outside);
        program.connected((ROUTER, 80)).unwrap();
        // It is over, so it does not count as a connection any more.
        let mut outside = world.outside.borrow_mut();
        outside.computer(ROUTER).tcp(socket).abort();
        drop(outside);
        world.run();
        there.push(socket);
    }
    let request = program.connect((ROUTER, 80));
    assert_eq!(stream(&request), Some(Err(Error::LimitReached)));
    let listener = program.listen(80).unwrap();
    assert_eq!(
        answer(&program.accept(listener)),
        Some(Err(Error::LimitReached))
    );
}
