//! When a program, `clock`, `random` or the driver ends.

use protocol::Error;
use protocol::network::{NO_NETWORK, REFUSED, State, TIMED_OUT};
use protocol::network_cards;
use smoltcp::socket::tcp;

use crate::common::{DRIVER, READY, SECOND, World, answer, pinged, stream};
use crate::outside::{OWN, ROUTER, Record};

#[test]
fn a_program_ends_while_it_waits() {
    let world = World::new();
    world.outside.borrow_mut().names = Box::new(|_| vec![]);
    let nobody = std::net::Ipv4Addr::new(10, 0, 2, 200);
    // Often enough that anything left behind would use up a limit.
    for round in 0..40 {
        let first = 100 + 10 * round;
        let programs: Vec<_> = (first..first + 5).map(|one| world.program(one)).collect();
        let listener = programs[0].listen(80).unwrap();
        world.outside.borrow_mut().computer(ROUTER).listen(90);
        let open = programs[4].connected((ROUTER, 90)).unwrap();
        let requests = [
            programs[0].accept(listener),
            programs[1].connect((nobody, 80)),
            programs[2].look_up("example.org"),
            programs[3].ping(nobody, 8, 10_000),
        ];
        let reading = programs[4].read(open, 1);
        world.run();
        assert!(requests.iter().all(|one| answer(one).is_none()));
        assert!(answer(&reading).is_none());
        for program in &programs {
            world.end(program.number);
        }
        world.run();
        // Nobody gets an answer who is not there any more.
        assert!(requests.iter().all(|one| answer(one).is_none()));
        world.pass(2 * SECOND);
    }
}

#[test]
fn a_program_that_ends_ends_its_connections() {
    let world = World::new();
    let there = world.outside.borrow_mut().computer(ROUTER).listen(80);
    let program = world.program(20);
    let stream = program.connected((ROUTER, 80)).unwrap();
    program.put(stream, b"last words");
    world.end(20);
    world.run();
    let mut outside = world.outside.borrow_mut();
    let router = outside.computer(ROUTER);
    assert_eq!(router.receive(there), b"last words");
    assert_eq!(router.tcp(there).state(), tcp::State::CloseWait);
}

#[test]
fn a_second_user_keeps_a_connection_open() {
    let world = World::new();
    world.outside.borrow_mut().computer(ROUTER).listen(80);
    let program = world.program(20);
    let stream = program.connected((ROUTER, 80)).unwrap();
    assert_eq!(program.let_in(stream, 21), Ok(()));
    let tool = world.program(21);
    let reading = tool.read(stream, 1);
    // Only the one that ends hears nothing.
    world.end(20);
    assert_eq!(tool.bytes(&reading), None);
    tool.put(stream, b"x");
}

#[test]
fn waiting_connections_of_a_program_that_ends_are_broken_off() {
    let world = World::new();
    let program = world.program(20);
    program.listen(80).unwrap();
    let mut outside = world.outside.borrow_mut();
    let there = outside.computer(ROUTER).connect((OWN, 80), 5_000);
    drop(outside);
    world.run();
    world.end(20);
    world.run();
    let mut outside = world.outside.borrow_mut();
    let state = outside.computer(ROUTER).tcp(there).state();
    assert_eq!(state, tcp::State::Closed);
}

#[test]
fn a_card_that_is_gone_ends_everything() {
    for has_ended in [false, true] {
        let world = World::new();
        world.outside.borrow_mut().names = Box::new(|_| vec![]);
        world.outside.borrow_mut().computer(ROUTER).listen(80);
        let programs: Vec<_> = (20..24).map(|one| world.program(one)).collect();
        let open = programs[0].connected((ROUTER, 80)).unwrap();
        let reading = programs[0].read(open, 1);
        let nobody = std::net::Ipv4Addr::new(10, 0, 2, 200);
        let connecting = programs[1].connect((nobody, 80));
        let looking = programs[2].look_up("example.org");
        let pinging = programs[3].ping(nobody, 8, 10_000);
        world.run();
        if has_ended {
            world.end(DRIVER);
            *world.driver.borrow_mut() = None;
        } else {
            let gone = world.driver().ask(network_cards::Request::Gone);
            assert_eq!(gone, Ok(network_cards::Answer::Gone));
        }
        assert_eq!(programs[0].bytes(&reading), Some(Err(NO_NETWORK)));
        assert_eq!(stream(&connecting), Some(Err(NO_NETWORK)));
        assert_eq!(programs[2].found(&looking), Some(Err(NO_NETWORK)));
        assert_eq!(pinged(&pinging), Some(Err(NO_NETWORK)));
        assert_eq!(world.state(), State::NoCard);
        // A new one begins from the start.
        let count = world.outside.borrow().asked.len();
        world.start_driver(11);
        assert_eq!(world.state(), State::NoAddress);
        world.run();
        assert_eq!(world.state(), State::Ready(READY));
        assert_eq!(world.outside.borrow().asked.len(), count + 2);
        assert_eq!(programs[1].connected((ROUTER, 81)), Err(REFUSED));
    }
}

#[test]
fn a_new_clock_gets_the_alarms_again() {
    let world = World::new();
    let program = world.program(20);
    let nobody = std::net::Ipv4Addr::new(10, 0, 2, 200);
    let request = program.connect((nobody, 80));
    world.pass(10 * SECOND);
    world.end_clock();
    // Nobody wakes the server any more.
    world.pass(100 * SECOND);
    world.start_clock();
    // Somebody else asks something, and it finds the new clock.
    world.state();
    // It has the full time once more.
    world.pass(30 * SECOND - 1);
    assert_eq!(stream(&request), None);
    world.pass(2);
    assert_eq!(stream(&request), Some(Err(TIMED_OUT)));

    // The same without a pause in between.
    let request = program.connect((nobody, 80));
    world.pass(10 * SECOND);
    world.end_clock();
    world.start_clock();
    world.state();
    world.pass(30 * SECOND - 1);
    assert_eq!(stream(&request), None);
    world.pass(2);
    assert_eq!(stream(&request), Some(Err(TIMED_OUT)));
}

#[test]
fn without_a_clock_most_things_work() {
    let world = World::alone();
    world.start_random(1);
    world.start_driver(DRIVER);
    world.run();
    assert_eq!(world.state(), State::Ready(READY));
    let there = world.outside.borrow_mut().computer(ROUTER).listen(80);
    let program = world.program(20);
    let stream = program.connected((ROUTER, 80)).unwrap();
    program.put(stream, b"hello");
    world.run();
    let mut outside = world.outside.borrow_mut();
    assert_eq!(outside.computer(ROUTER).receive(there), b"hello");
}

#[test]
fn without_random_numbers_nothing_begins() {
    let world = World::new();
    let program = world.program(20);
    world.outside.borrow_mut().computer(ROUTER).listen(80);
    let old = program.connected((ROUTER, 80)).unwrap();
    let listener = program.listen(80).unwrap();
    world.end_random();
    assert_eq!(program.connected((ROUTER, 80)), Err(Error::Gone));
    let request = program.look_up("example.org");
    assert_eq!(program.found(&request), Some(Err(Error::Gone)));
    let mut outside = world.outside.borrow_mut();
    let there = outside.computer(ROUTER).connect((OWN, 80), 5_000);
    drop(outside);
    world.run();
    let mut outside = world.outside.borrow_mut();
    let state = outside.computer(ROUTER).tcp(there).state();
    assert_eq!(state, tcp::State::Closed);
    drop(outside);
    // What is open goes on, and so does `ping`.
    program.put(old, b"x");
    let ping = program.ping(ROUTER, 1, 100);
    world.run();
    assert!(pinged(&ping).unwrap().is_ok());

    world.start_random(2);
    world.outside.borrow_mut().computer(ROUTER).listen(81);
    assert!(program.connected((ROUTER, 81)).is_ok());
    let mut outside = world.outside.borrow_mut();
    outside.computer(ROUTER).connect((OWN, 80), 5_001);
    drop(outside);
    world.run();
    program.accepted(listener);
}

#[test]
fn random_ends_while_somebody_looks_for_a_name() {
    let world = World::new();
    world.outside.borrow_mut().names = Box::new(|_| vec![]);
    let program = world.program(20);
    let request = program.look_up("example.org");
    world.pass(SECOND);
    world.end_random();
    world.pass(2 * SECOND);
    // The next question would need a number that nobody can guess.
    assert_eq!(program.found(&request), Some(Err(Error::Gone)));
}

#[test]
fn random_ends_while_the_address_is_renewed() {
    let world = World::without_card();
    world.outside.borrow_mut().dhcp = Box::new(|asked| {
        let mut told = crate::outside::good(asked);
        told.seconds = Some(1_000);
        vec![told.packet()]
    });
    world.start_driver(DRIVER);
    world.run();
    world.end_random();
    world.pass(990 * SECOND);
    assert!(matches!(world.state(), State::Ready(_)));
    world.start_random(5);
    world.pass(500 * SECOND);
    assert!(matches!(world.state(), State::Ready(_)));
}

#[test]
fn a_program_can_take_part_again_after_a_crash_of_the_driver() {
    let world = World::new();
    let program = world.program(20);
    world.outside.borrow_mut().names = Box::new(|question| {
        vec![question.reply(0, &[Record::Address("example.org", [10, 0, 2, 2])])]
    });
    let mut last = DRIVER;
    for driver in 200..250 {
        world.outside.borrow_mut().computer(ROUTER).listen(80);
        let stream = program.connected((ROUTER, 80)).unwrap();
        world.end(last);
        last = driver;
        assert_eq!(program.get(stream), Err(NO_NETWORK));
        assert_eq!(program.close(stream), Ok(()));
        world.start_driver(driver);
        world.run();
        let request = program.look_up("example.org");
        world.run();
        assert_eq!(program.found(&request), Some(Ok(vec![ROUTER])));
    }
}
