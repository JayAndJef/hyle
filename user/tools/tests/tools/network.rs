//! `net`, `ping` and `host`.

use std::net::Ipv4Addr;

use protocol::network::{NO_ANSWER, NO_NETWORK, State, TIMED_OUT};
use protocol::pipes::NO_READER;
use protocol::programs::Permission;
use protocol::{Error, ProgramNumber};

use crate::net_on_paper::{NET, OTHER, Online, READY};
use crate::world::{World, name, ran};

#[test]
fn net_shows_everything() {
    let online = Online::new();
    let text = "state ready\naddress 10.0.2.15\nrouter 10.0.2.2\nnames 10.0.2.3\n\
                card 52:54:00:12:34:56\nreceived 1234\nsent 567\n";
    assert_eq!(online.world.run("net"), ran(0, text, ""));
}

#[test]
fn net_leaves_out_what_there_is_not() {
    let card = "card 52:54:00:12:34:56\nreceived 1234\nsent 567\n";
    for (state, text) in [
        (State::NoCard, "state no card\n".to_owned()),
        (State::NoCable, format!("state no cable\n{card}")),
        (State::NoAddress, format!("state no address\n{card}")),
    ] {
        let online = Online::new();
        online.without_network(state);
        assert_eq!(online.world.run("net"), ran(1, &text, ""));
    }
    let online = Online::new();
    let State::Ready(mut addresses) = READY else {
        panic!("it is ready");
    };
    addresses.router = None;
    addresses.name_server = None;
    online.net.server().state = State::Ready(addresses);
    // The card goes between two requests.
    online.net.server().card = Err(NO_NETWORK);
    let text = "state ready\naddress 10.0.2.15\n";
    assert_eq!(online.world.run("net"), ran(0, text, ""));
}

#[test]
fn net_says_what_is_wrong_with_the_server() {
    let online = Online::new();
    online.net.server().card = Err(Error::LimitReached);
    let ran_net = online.world.run("net");
    assert_eq!(ran_net.result, 1);
    assert!(ran_net.out.starts_with("state ready\n"));
    let message = "net: the network server: too many programs or connections use the network\n";
    assert_eq!(ran_net.errors, message);
    online.net.server().refusal = Some(Error::Gone);
    let message = "the server has ended, or has no random numbers";
    let message = format!("net: the network server: {message}");
    online.world.fails("net", &message);
}

/// A copy in `/home` has no permission.
#[test]
fn without_a_permission_the_tools_say_so() {
    let online = Online::new();
    for number in 100..104 {
        let names = ["files", "clock", "terminal/1"].map(|one| (name(one), Permission::Connect));
        let program = ProgramNumber::new(number).unwrap();
        online.world.root.server().allow_only(program, &names);
    }
    for (line, tool) in [
        ("net", "net"),
        ("ping a", "ping"),
        ("host a", "host"),
        ("fetch a", "fetch"),
    ] {
        let message = format!("{tool}: the network server: not allowed");
        online.world.fails(line, &message);
    }
}

#[test]
fn ping_shows_each_answer() {
    let online = Online::new();
    online.net.server().pings = [
        (Ok(231), 0),
        (Err(TIMED_OUT), 1_000),
        (Ok(12_345), 12),
        (Ok(1_000_000), 1_250),
    ]
    .into();
    let text = "56 bytes from 10.0.2.2: 0.231 ms\nno answer from 10.0.2.2\n\
                56 bytes from 10.0.2.2: 12.345 ms\n56 bytes from 10.0.2.2: 1000.000 ms\n";
    assert_eq!(online.world.run("ping 10.0.2.2"), ran(0, text, ""));
    assert_eq!(online.net.server().pinged, [(OTHER, 56, 1_000); 4]);
    // One begins each second, and nobody waits after the last one.
    assert_eq!(online.clock.server().pauses, [1_000, 988]);
}

#[test]
fn ping_asks_as_often_as_somebody_wants() {
    for (line, count) in [
        ("ping -c 1 10.0.2.2", 1),
        ("ping 10.0.2.2 -c3", 3),
        ("ping -c 7 -c 2 10.0.2.2", 2),
        ("ping -c 1000 10.0.2.2", 1_000),
    ] {
        let online = Online::new();
        online.net.server().pings = vec![(Err(TIMED_OUT), 1_000); count].into();
        let text = "no answer from 10.0.2.2\n".repeat(count);
        assert_eq!(online.world.run(line), ran(1, &text, ""), "{line}");
        assert_eq!(online.net.server().pings.len(), 0);
    }
    let online = Online::new();
    for value in ["0", "1001", "-1", "+1", "x", "1.5", "99999999999999999999"] {
        let message = format!("ping: -c: {value}: this is no number from 1 to 1000");
        online.world.fails(&format!("ping -c {value} a"), &message);
    }
    assert_eq!(online.net.server().pinged, []);
}

#[test]
fn ping_finds_the_address_for_a_name() {
    let online = Online::new();
    let first = Ipv4Addr::new(93, 184, 215, 14);
    online.net.server().names = vec![("example.org", Ok(vec![first, OTHER]))];
    online.net.server().pings = [(Ok(5), 0)].into();
    let text = "56 bytes from 93.184.215.14: 0.005 ms\n";
    assert_eq!(online.world.run("ping -c 1 example.org"), ran(0, text, ""));
}

#[test]
fn ping_ends_if_something_fails() {
    let online = Online::new();
    online.net.server().pings = [(Ok(5), 0), (Err(NO_NETWORK), 0)].into();
    let result = online.world.run("ping 10.0.2.2");
    let text = "56 bytes from 10.0.2.2: 0.005 ms\n";
    let message = "ping: 10.0.2.2: there is no network\n";
    assert_eq!(result, ran(1, text, message));

    online.net.server().pings = [(Ok(5), 0), (Ok(5), 0)].into();
    online.world.end(8);
    let message = "ping: the clock: not found";
    online.world.fails("ping 10.0.2.2", message);
    for wrong in ["127.0.0.1", "255.255.255.255", "0.0.0.0"] {
        let online = Online::new();
        let message = format!("ping: {wrong}: this names no other computer");
        online.world.fails(&format!("ping {wrong}"), &message);
    }
}

#[test]
fn host_shows_all_addresses() {
    let online = Online::new();
    let found = [1, 2, 3, 4].map(|last| Ipv4Addr::new(10, 0, 0, last));
    online.net.server().names = vec![
        ("a.org", Ok(found.into())),
        ("b.org", Err(NO_ANSWER)),
        ("c.org", Err(TIMED_OUT)),
        ("d.org", Err(NO_NETWORK)),
    ];
    let text = "10.0.0.1\n10.0.0.2\n10.0.0.3\n10.0.0.4\n";
    assert_eq!(online.world.run("host a.org"), ran(0, text, ""));
    assert_eq!(online.world.run("host 10.0.2.2"), ran(0, "10.0.2.2\n", ""));
    let long = "a".repeat(100_000);
    for (name, why) in [
        ("b.org", "no name server could answer"),
        ("c.org", "the other computer does not answer"),
        ("d.org", "there is no network"),
        ("e.org", "there is no such name"),
        ("a..b", "this names no other computer"),
        (&long, "this names no other computer"),
    ] {
        let message = format!("host: {name}: {why}");
        online.world.fails(&format!("host {name}"), &message);
    }
}

/// Nobody can say then that there is no such name.
#[test]
fn without_a_server_all_four_name_the_log() {
    let without = World::new();
    let ended = Online::new();
    ended.world.end(NET);
    for world in [&without, &ended.world] {
        for (line, tool) in [
            ("net", "net"),
            ("ping 10.0.2.2", "ping"),
            ("ping a.org", "ping"),
            ("host e.org", "host"),
            ("fetch 10.0.2.2", "fetch"),
            ("fetch a.org", "fetch"),
        ] {
            let message = format!("{tool}: there is no network here, and log says why");
            world.fails(line, &message);
        }
    }
    // An end during a request is another case.
    let online = Online::new();
    online.net.server().refusal = Some(Error::Gone);
    let message = "net: the network server: the server has ended, or has no random numbers";
    online.world.fails("net", message);
}

#[test]
fn wrong_words_do_nothing() {
    let online = Online::new();
    online.net.server().refusal = Some(Error::OutOfMemory);
    for (line, message) in [
        ("net a", "net: a: this tool has no arguments"),
        ("net -a", "net: -a: there is no such option"),
        ("host", "host: it needs one name"),
        ("host a b", "host: b: it takes only one name"),
        ("host -a b", "host: -a: there is no such option"),
        ("ping", "ping: it needs one address or name"),
        ("ping a b", "ping: b: it takes only one address or name"),
        ("ping -c", "ping: -c: a value is missing"),
        ("ping -t a", "ping: -t: there is no such option"),
        ("ping --help", "ping: --help: there is no such option"),
        ("fetch", "fetch: it needs one address"),
        ("fetch a b", "fetch: b: it takes only one address"),
        ("fetch a -o", "fetch: -o: a value is missing"),
        ("fetch -O a", "fetch: -O: there is no such option"),
    ] {
        online.world.fails(line, message);
    }
}

#[test]
fn a_closed_pipe_ends_them() {
    for line in ["net", "host 10.0.2.2", "ping 10.0.2.2"] {
        let online = Online::new();
        online.net.server().pings = [(Ok(5), 0)].into();
        online.world.refuse_output(NO_READER);
        assert_eq!(online.world.run(line), ran(141, "", ""), "{line}");
    }
}
