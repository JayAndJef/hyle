//! `net`, `ping` and `host`.

use std::net::Ipv4Addr;

use protocol::Error;
use protocol::network::{Addresses, NO_ANSWER, NO_NETWORK, REFUSED, State, TIMED_OUT};

use crate::net::{NET, OTHER, Online, READY};
use crate::world::ran;

fn online() -> Online {
    Online::saying("")
}

/// Splits lines into a name and a value.
fn rows(text: &str) -> Vec<(&str, &str)> {
    assert!(text.ends_with('\n'), "{text:?}");
    text.lines()
        .map(|line| line.split_once(' ').unwrap())
        .collect()
}

fn names<'t>(rows: &[(&'t str, &'t str)]) -> Vec<&'t str> {
    rows.iter().map(|(name, _)| *name).collect()
}

#[test]
fn net_with_everything() {
    let online = online();
    let found = online.run("net");
    assert_eq!((found.result, found.errors.as_str()), (0, ""));
    let rows = rows(&found.out);
    let all = [
        "state", "address", "router", "names", "card", "received", "sent",
    ];
    assert_eq!(names(&rows), all);
    assert_eq!(rows[0].1, "ready");
    // The page does not say whether the size of the network follows.
    assert_eq!(rows[1].1.split(['/', ' ']).next(), Some("10.0.2.15"));
    assert_eq!((rows[2].1, rows[3].1), ("10.0.2.2", "10.0.2.3"));
    let card = rows[4].1.replace(':', "");
    assert_eq!(card, "525400123456");
    for (row, number) in [(5, "1234"), (6, "567")] {
        let first = rows[row].1.split(' ').next().unwrap();
        assert_eq!(first, number);
    }
}

#[test]
fn net_without_a_network() {
    for (state, text) in [
        (State::NoCard, "no card"),
        (State::NoCable, "no cable"),
        (State::NoAddress, "no address"),
    ] {
        let online = online();
        online.net().state = Ok(state);
        let mut expected = vec!["state"];
        if state == State::NoCard {
            online.net().card = Err(NO_NETWORK);
        } else {
            expected.extend(["card", "received", "sent"]);
        }
        let found = online.run("net");
        assert_eq!(found.result, 1, "{text}");
        let rows = rows(&found.out);
        assert_eq!((rows[0].1, names(&rows)), (text, expected));
    }
}

#[test]
fn net_without_a_router_or_a_name_server() {
    let online = online();
    online.net().state = Ok(State::Ready(Addresses {
        own: Ipv4Addr::new(192, 168, 1, 9),
        network_bits: 16,
        router: None,
        name_server: None,
    }));
    let found = online.run("net");
    assert_eq!(found.result, 0);
    assert!(!found.out.contains("0.0.0.0"), "{}", found.out);
    assert!(found.out.contains("address 192.168.1.9"), "{}", found.out);
}

#[test]
fn ping_asks_four_times() {
    let online = online();
    let line = "56 bytes from 10.0.2.2: 0.231 ms\n";
    assert_eq!(online.run("ping 10.0.2.2"), ran(0, &line.repeat(4), ""));
    let net = online.net();
    assert_eq!(net.pinged.len(), 4);
    for (index, (time, address, bytes, milliseconds)) in net.pinged.iter().enumerate() {
        assert_eq!((*address, *bytes), (OTHER, 56));
        assert!(*milliseconds <= 1_000);
        // It begins once each second.
        assert_eq!(*time, net.pinged[0].0 + index as u64 * 1_000);
    }
}

#[test]
fn ping_begins_once_each_second_however_long_an_answer_takes() {
    let online = online();
    online.net().ping = Box::new(|place| match place % 4 {
        0 => Ok(400_000),
        1 => Err(TIMED_OUT),
        2 => Ok(999_000),
        _ => Ok(0),
    });
    let out = "56 bytes from 10.0.2.2: 400.000 ms\n\
        no answer from 10.0.2.2\n\
        56 bytes from 10.0.2.2: 999.000 ms\n\
        56 bytes from 10.0.2.2: 0.000 ms\n"
        .repeat(2);
    assert_eq!(online.run("ping -c 8 10.0.2.2"), ran(0, &out, ""));
    let net = online.net();
    let times: Vec<_> = net
        .pinged
        .iter()
        .map(|(time, ..)| time - net.pinged[0].0)
        .collect();
    assert_eq!(times, [0, 1_000, 2_000, 3_000, 4_000, 5_000, 6_000, 7_000]);
}

#[test]
fn ping_shows_thousandths_of_a_millisecond() {
    for (microseconds, text) in [
        (0, "0.000"),
        (1, "0.001"),
        (12, "0.012"),
        (999, "0.999"),
        (1_000, "1.000"),
        (12_034, "12.034"),
        (1_000_000, "1000.000"),
    ] {
        let online = online();
        online.net().ping = Box::new(move |_| Ok(microseconds));
        let line = format!("56 bytes from 10.0.2.2: {text} ms\n");
        assert_eq!(online.run("ping -c 1 10.0.2.2"), ran(0, &line, ""));
    }
}

#[test]
fn ping_takes_a_number_from_1_to_1000() {
    for count in ["1", "2", "1000"] {
        let online = online();
        assert_eq!(online.run(&format!("ping -c {count} 10.0.2.2")).result, 0);
        assert_eq!(online.net().pinged.len().to_string(), count);
    }
    for arguments in [
        "-c 0 10.0.2.2",
        "-c 1001 10.0.2.2",
        "-c -1 10.0.2.2",
        "-c x 10.0.2.2",
        "-c 4294967297 10.0.2.2",
        "-c 18446744073709551617 10.0.2.2",
        "-c '' 10.0.2.2",
        "-c 10.0.2.2",
        "-c",
        "-x 10.0.2.2",
        "",
    ] {
        let online = online();
        online.fails(&format!("ping {arguments}"));
        assert_eq!(online.net().pinged, []);
    }
}

#[test]
fn ping_works_if_one_answer_has_come() {
    for only in 0..4 {
        let online = online();
        online.net().ping =
            Box::new(move |place| if place == only { Ok(5) } else { Err(TIMED_OUT) });
        let found = online.run("ping 10.0.2.2");
        assert_eq!((found.result, found.out.lines().count()), (0, 4));
        assert_eq!(found.out.matches("no answer from 10.0.2.2\n").count(), 3);
    }
    let online = online();
    online.net().ping = Box::new(|_| Err(TIMED_OUT));
    let found = online.run("ping 10.0.2.2");
    assert_eq!(
        (found.result, found.out),
        (1, "no answer from 10.0.2.2\n".repeat(4))
    );
}

#[test]
fn ping_fails_if_something_else_fails() {
    for error in [NO_NETWORK, Error::LimitReached, Error::Gone] {
        for place in [0, 2] {
            let online = online();
            online.net().ping = Box::new(move |one| if one == place { Err(error) } else { Ok(5) });
            let found = online.run("ping 10.0.2.2");
            // Also if there were answers.
            assert_eq!(found.result, 1);
            assert!(found.errors.starts_with("ping: "), "{}", found.errors);
            assert!(!found.out.contains("no answer"), "{}", found.out);
        }
    }
}

#[test]
fn ping_finds_a_computer_by_its_name() {
    let online = online();
    online.name("example.org", &[[93, 184, 215, 14], [10, 0, 2, 9]]);
    let found = online.run("ping -c 1 example.org");
    assert_eq!((found.result, found.errors.as_str()), (0, ""));
    assert_eq!(online.net().pinged[0].1, Ipv4Addr::new(93, 184, 215, 14));
    online.fails("ping none.example");
    // Addresses that `net` does not use.
    for address in ["127.0.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255"] {
        online.fails(&format!("ping {address}"));
    }
    assert_eq!(online.net().pinged.len(), 1);
}

#[test]
fn host_prints_one_address_in_each_line() {
    let online = online();
    online.name("one.example", &[[10, 0, 2, 9]]);
    online.name(
        "four.example",
        &[[9, 9, 9, 9], [1, 2, 3, 4], [255, 0, 1, 2], [10, 0, 0, 1]],
    );
    assert_eq!(online.run("host one.example"), ran(0, "10.0.2.9\n", ""));
    let four = "9.9.9.9\n1.2.3.4\n255.0.1.2\n10.0.0.1\n";
    assert_eq!(online.run("host four.example"), ran(0, four, ""));
    assert_eq!(online.run("host 10.0.2.2"), ran(0, "10.0.2.2\n", ""));
}

#[test]
fn host_says_why_there_is_no_address() {
    let mut texts = Vec::new();
    for error in [
        Error::NotFound,
        NO_NETWORK,
        NO_ANSWER,
        TIMED_OUT,
        Error::LimitReached,
    ] {
        let online = online();
        online.net().names.insert("a.example".into(), Err(error));
        texts.push(online.fails("host a.example"));
    }
    texts.sort();
    texts.dedup();
    assert_eq!(texts.len(), 5, "{texts:?}");
}

#[test]
fn host_with_names_that_are_none() {
    let long = "a.".repeat(127) + "a";
    let part = "a".repeat(64);
    for name in [
        "a..b",
        ".",
        ".a",
        "-x",
        "ä.example",
        "a/b",
        &long,
        &long.repeat(300),
        &part,
    ] {
        let online = online();
        online.fails(&format!("host {name}"));
        assert_eq!(online.net().looked_up, [""; 0], "{name}");
    }
    let online = online();
    online.fails("host");
    let ran = online.world.run_words(&["host", ""]);
    assert_eq!((ran.result, ran.out.as_str()), (1, ""));
    let ran = online.world.run_words(&["host", "two words"]);
    assert_eq!((ran.result, ran.out.as_str()), (1, ""));
}

#[test]
fn the_longest_name_arrives_whole() {
    let online = online();
    let name = "a.".repeat(126) + "a";
    assert_eq!(name.len(), 253);
    for name in [name.clone(), name + "."] {
        online.name(&name, &[[10, 0, 2, 9]]);
        assert_eq!(online.run(&format!("host {name}")).out, "10.0.2.9\n");
        assert_eq!(online.net().looked_up.last(), Some(&name));
    }
}

#[test]
fn all_four_need_the_server() {
    let online = online();
    online.world.end(NET);
    for line in [
        "net",
        "ping 10.0.2.2",
        "host example.org",
        "fetch 10.0.2.2/",
        "fetch -o old 10.0.2.2/",
    ] {
        online.fails(line);
    }
    assert_eq!(online.world.paths(), "old");
}

#[test]
fn an_error_of_the_state_is_an_error() {
    let online = online();
    online.net().state = Err(Error::LimitReached);
    online.fails("net");
    online.net().state = Ok(READY);
    online.net().card = Err(REFUSED);
    let found = online.run("net");
    assert_eq!(found.result, 1, "{found:?}");
    assert!(found.errors.starts_with("net: "), "{found:?}");
}

#[test]
fn options_that_they_do_not_have() {
    let online = online();
    for line in ["net -x", "host -x example.org", "ping -n 10.0.2.2"] {
        online.fails(line);
    }
    assert_eq!(online.tap.requests.borrow().len(), 0);
}
