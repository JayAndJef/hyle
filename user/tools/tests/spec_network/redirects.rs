//! Answers that name another address.

use protocol::network::End;

use crate::net::{OLD, Online, Reply, page, reply};
use crate::world::ran;

fn to(location: &str) -> Reply {
    reply(format!(
        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 6\r\n\r\nmoved\n"
    ))
}

/// A server where `/1` leads to `/2`, and so on up to `/{last}`, which is a page.
fn chain(last: usize) -> Online {
    Online::new(move |_: End, request: &str| {
        let path = request.split(' ').nth(1).unwrap();
        let number: usize = path[1..].parse().unwrap();
        if number == last {
            reply(page("found"))
        } else {
            to(&format!("/{}", number + 1))
        }
    })
}

#[test]
fn it_follows_five_and_no_more() {
    for count in 0..=5 {
        let online = chain(1 + count);
        assert_eq!(
            online.run("fetch 10.0.2.2/1"),
            ran(0, "found", ""),
            "{count}"
        );
        assert_eq!(online.asked().len(), 1 + count);
    }
    for count in [6, 7, 100] {
        let online = chain(1 + count);
        online.fails("fetch 10.0.2.2/1");
        assert_eq!(online.asked().len(), 6);
        online.fails("fetch -o old 10.0.2.2/1");
        assert_eq!(online.world.read("old"), OLD.as_bytes());
    }
}

#[test]
fn a_circle_ends() {
    let online = Online::new(|end, _| match end.port.get() {
        80 => to("http://10.0.2.3:81/a"),
        _ => to("http://10.0.2.2:80/a"),
    });
    online.fails("fetch 10.0.2.2/a");
    assert_eq!(online.asked().len(), 6);
    let online = Online::new(|_, _| to("/a"));
    online.fails("fetch 10.0.2.2/a");
}

#[test]
fn all_forms_of_an_address() {
    for (location, asked) in [
        ("http://example.org/b", "93.184.215.14:80 GET /b HTTP/1.1"),
        ("http://example.org", "93.184.215.14:80 GET / HTTP/1.1"),
        (
            "http://example.org:81/b?c",
            "93.184.215.14:81 GET /b?c HTTP/1.1",
        ),
        ("//example.org/b", "93.184.215.14:80 GET /b HTTP/1.1"),
        ("/b/c", "10.0.2.2:8080 GET /b/c HTTP/1.1"),
        ("/b#c", "10.0.2.2:8080 GET /b HTTP/1.1"),
        ("b", "10.0.2.2:8080 GET /x/b HTTP/1.1"),
        ("http://10.0.2.9/b", "10.0.2.9:80 GET /b HTTP/1.1"),
    ] {
        let mut is_first = true;
        let online = Online::new(move |_, _| {
            if std::mem::take(&mut is_first) {
                to(location)
            } else {
                reply(page("found"))
            }
        });
        online.name("example.org", &[[93, 184, 215, 14]]);
        let found = online.run("fetch http://10.0.2.2:8080/x/y");
        assert_eq!(found, ran(0, "found", ""), "{location}");
        assert_eq!(online.asked()[1..], [asked], "{location}");
    }
}

#[test]
fn every_status_that_names_another_address() {
    for status in [301, 302, 303, 307, 308] {
        let mut is_first = true;
        let online = Online::new(move |_, _| {
            if std::mem::take(&mut is_first) {
                reply(format!("HTTP/1.1 {status} Moved\r\nlocation:/b\r\n\r\n"))
            } else {
                reply(page("found"))
            }
        });
        assert_eq!(
            online.run("fetch 10.0.2.2/a"),
            ran(0, "found", ""),
            "{status}"
        );
    }
}

#[test]
fn the_second_request_names_the_second_computer() {
    let online = Online::new(|end, _| match end.port.get() {
        80 => to("http://example.org:81/b"),
        _ => reply(page("found")),
    });
    online.name("example.org", &[[10, 0, 2, 9]]);
    assert_eq!(online.run("fetch 10.0.2.2/a").result, 0);
    let net = online.net();
    let request = String::from_utf8(net.connections[1].sent.clone()).unwrap();
    let request = request.to_ascii_lowercase();
    assert!(
        request.contains("\r\nhost: example.org:81\r\n"),
        "{request}"
    );
    assert!(!request.contains("10.0.2.2"), "{request}");
}

#[test]
fn to_https() {
    for location in [
        "https://example.org/a",
        "https://10.0.2.2/",
        "HTTPS://10.0.2.2/",
    ] {
        let online = Online::new(move |_, _| to(location));
        let errors = online.fails("fetch 10.0.2.2/a");
        if location.starts_with("https") {
            assert_eq!(errors, "fetch: https is not possible yet\n");
        }
        online.fails("fetch -o old 10.0.2.2/a");
        assert_eq!(online.asked().len(), 2, "one for each `fetch`");
        assert_eq!(online.world.tree("/home"), [("old".into(), OLD.into())]);
    }
}

#[test]
fn to_nowhere() {
    for location in [
        "ftp://10.0.2.2/a",
        "file:///home/old",
        "javascript:alert(1)",
        "http://",
        "http://10.0.2.2:0/",
        "http://10.0.2.2:99999/",
        "http://127.0.0.1/",
        "http://two words/",
    ] {
        let online = Online::new(move |_, _| to(location));
        let errors = online.fails("fetch 10.0.2.2/a");
        assert!(!errors.contains("moved"), "{errors}");
        assert_eq!(online.asked().len(), 1, "{location}");
    }
}

#[test]
fn without_an_address_it_is_a_status_like_others() {
    let online = Online::saying("HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\n");
    assert_eq!(online.fails("fetch 10.0.2.2/a"), "fetch: 302 Found\n");
}

#[test]
fn an_address_from_outside_smuggles_nothing() {
    for location in [
        "/a b",
        "/a\tb",
        "/\x1b[2J",
        "/a HTTP/1.1",
        "/\u{e4}",
        "/a\rX: y",
    ] {
        let mut is_first = true;
        let online = Online::new(move |_, _| {
            if std::mem::take(&mut is_first) {
                to(location)
            } else {
                reply(page("found"))
            }
        });
        let errors = online.run("fetch 10.0.2.2/a").errors;
        let is_harmless = |one: char| one == '\n' || !one.is_control();
        assert!(errors.chars().all(is_harmless), "{location:?}: {errors:?}");
        for asked in online.asked() {
            let request = asked.split_once(' ').unwrap().1;
            assert_eq!(request.split(' ').count(), 3, "{request:?}");
            assert!(
                request.chars().all(|one| matches!(one, ' '..='~')),
                "{request:?}"
            );
        }
    }
}

#[test]
fn a_page_that_moves_is_not_printed() {
    let online = chain(3);
    assert_eq!(online.run("fetch -o new 10.0.2.2/1"), ran(0, "", ""));
    assert_eq!(online.world.read("new"), b"found");
}
