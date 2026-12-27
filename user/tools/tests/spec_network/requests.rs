//! What `fetch` asks, and whom.

use crate::net::{After, Online, in_pieces, page};

/// Runs `fetch` with an address, and returns its only connection and request.
fn ask(address: &str) -> (String, String) {
    let online = Online::saying(page("text"));
    online.name("example.org", &[[93, 184, 215, 14]]);
    let ran = online.world.run_words(&["fetch", address]);
    assert_eq!(
        (ran.result, ran.out.as_str(), ran.errors.as_str()),
        (0, "text", ""),
        "{address}"
    );
    let net = online.net();
    let [connection] = &net.connections[..] else {
        panic!("{address}: {} connections", net.connections.len());
    };
    let sent = String::from_utf8(connection.sent.clone()).unwrap();
    (connection.to.to_string(), sent)
}

/// Splits a request into its first line, and its other lines with small letters in the names.
fn parts(request: &str) -> (&str, Vec<(String, &str)>) {
    let request = request.strip_suffix("\r\n\r\n").unwrap();
    let mut lines = request.split("\r\n");
    let first = lines.next().unwrap();
    let others = lines.map(|line| {
        let (name, value) = line.split_once(':').unwrap();
        (name.to_ascii_lowercase(), value.trim())
    });
    (first, others.collect())
}

fn values<'r>(headers: &[(String, &'r str)], name: &str) -> Vec<&'r str> {
    let fitting = headers.iter().filter(|(one, _)| one == name);
    fitting.map(|(_, value)| *value).collect()
}

#[test]
fn an_address_can_have_many_forms() {
    for (address, to, path, host) in [
        (
            "http://example.org/a.txt",
            "93.184.215.14:80",
            "/a.txt",
            "example.org",
        ),
        (
            "example.org/a.txt",
            "93.184.215.14:80",
            "/a.txt",
            "example.org",
        ),
        ("example.org", "93.184.215.14:80", "/", "example.org"),
        ("http://example.org", "93.184.215.14:80", "/", "example.org"),
        (
            "http://example.org/",
            "93.184.215.14:80",
            "/",
            "example.org",
        ),
        ("10.0.2.2:8080/a", "10.0.2.2:8080", "/a", "10.0.2.2:8080"),
        (
            "http://10.0.2.2:65535/a/b/",
            "10.0.2.2:65535",
            "/a/b/",
            "10.0.2.2:65535",
        ),
        ("http://10.0.2.2:1", "10.0.2.2:1", "/", "10.0.2.2:1"),
        (
            "10.0.2.2/a?b=c&d=/e:1",
            "10.0.2.2:80",
            "/a?b=c&d=/e:1",
            "10.0.2.2",
        ),
        (
            "10.0.2.2/https://x",
            "10.0.2.2:80",
            "/https://x",
            "10.0.2.2",
        ),
    ] {
        let (connected, request) = ask(address);
        assert_eq!(connected, to, "{address}");
        let (first, headers) = parts(&request);
        assert_eq!(first, format!("GET {path} HTTP/1.1"), "{address}");
        assert_eq!(values(&headers, "host"), [host], "{address}");
        let connection = values(&headers, "connection");
        assert_eq!(connection.len(), 1, "{address}");
        assert!(connection[0].eq_ignore_ascii_case("close"), "{address}");
    }
}

#[test]
fn a_part_behind_a_hash_stays_here() {
    // It is for the reader of a page, and no server gets it.
    let (_, request) = ask("10.0.2.2/a#part");
    assert_eq!(parts(&request).0, "GET /a HTTP/1.1");
}

#[test]
fn a_request_arrives_whole_if_it_goes_in_pieces() {
    for takes in [1, 7] {
        let online = Online::saying(page("text"));
        online.net().takes = takes;
        assert_eq!(online.run("fetch 10.0.2.2/a").out, "text");
        assert_eq!(online.asked(), ["10.0.2.2:80 GET /a HTTP/1.1"]);
    }
}

#[test]
fn https_does_not_work_yet() {
    for address in [
        "https://example.org/a",
        "https://example.org",
        "https://10.0.2.2:80/",
    ] {
        let online = Online::saying(page("text"));
        online.name("example.org", &[[10, 0, 2, 2]]);
        let errors = online.fails(&format!("fetch {address}"));
        assert_eq!(errors, "fetch: https is not possible yet\n");
        assert_eq!(online.fails(&format!("fetch -o old {address}")), errors);
        assert_eq!(online.asked(), [""; 0]);
        assert_eq!(online.world.paths(), "old");
    }
}

#[test]
fn capital_letters_never_hide_the_protocol() {
    // Otherwise it would ask a computer with the name `HTTPS`, or send in the open what was
    // meant to be secret.
    let online = Online::saying(page("text"));
    online.name("HTTPS", &[[10, 0, 2, 2]]);
    online.fails("fetch HTTPS://example.org/a");
    assert_eq!(online.asked(), [""; 0]);
}

#[test]
fn bad_addresses_reach_nobody() {
    for address in [
        "http://",
        "http:///a",
        "/a",
        "ftp://10.0.2.2/a",
        "10.0.2.2:0/a",
        "10.0.2.2:65536/a",
        "10.0.2.2:65616/a",
        "10.0.2.2:4294967376/a",
        "10.0.2.2:18446744073709551696/a",
        "10.0.2.2:x/a",
        "10.0.2.2:-1/a",
        "10.0.2.2:8 0/a",
        "10.0.2.2:80:80/a",
        "two words/a",
        "a..b/",
        "127.0.0.1/a",
        "0.0.0.0/a",
        "224.0.0.1/a",
        "255.255.255.255/a",
        "",
    ] {
        let online = Online::saying(page("text"));
        let ran = online.world.run_words(&["fetch", address]);
        assert_eq!((ran.result, ran.out.as_str()), (1, ""), "{address}");
        assert!(
            ran.errors.starts_with("fetch: "),
            "{address}: {}",
            ran.errors
        );
        assert_eq!(online.asked(), [""; 0], "{address}");
    }
}

#[test]
fn nobody_can_smuggle_a_line_into_a_request() {
    for address in [
        "10.0.2.2/a b",
        "10.0.2.2/a\r\nX: y",
        "10.0.2.2/a HTTP/1.1\r\nHost: b\r\n\r\nGET /c",
        "10.0.2.2/a\nX: y",
        "10.0.2.2/\u{1b}[31m",
        "10.0.2.2/ä",
    ] {
        let online = Online::saying(page("text"));
        online.world.run_words(&["fetch", address]);
        assert!(!online.net().hangs, "{address:?}");
        for connection in &online.net().connections {
            let request = String::from_utf8(connection.sent.clone()).unwrap();
            let (first, headers) = parts(&request);
            assert_eq!(first.split(' ').count(), 3, "{first}");
            assert!(first.chars().all(|one| matches!(one, ' '..='~')), "{first}");
            assert!(values(&headers, "x").is_empty(), "{request}");
        }
    }
}

#[test]
fn it_understands_only_its_own_options() {
    let online = Online::saying(page("text"));
    for line in [
        "fetch",
        "fetch -x 10.0.2.2/",
        "fetch -o",
        "fetch -o new",
        "fetch 10.0.2.2/ -o",
        "fetch --output new 10.0.2.2/",
    ] {
        online.fails(line);
        assert_eq!(online.world.paths(), "old", "{line}");
        assert_eq!(online.asked(), [""; 0], "{line}");
    }
    // An option can stand behind the argument.
    assert_eq!(online.run("fetch 10.0.2.2/ -o new").result, 0);
    assert_eq!(online.world.read("new"), b"text");
}

#[test]
fn reasons_of_the_network_reach_the_user() {
    use protocol::Error;
    use protocol::network::{NO_ANSWER, NO_NETWORK, REFUSED, TIMED_OUT};
    let mut texts = Vec::new();
    for error in [
        NO_NETWORK,
        REFUSED,
        TIMED_OUT,
        Error::LimitReached,
        Error::Gone,
    ] {
        let online = Online::saying(page("text"));
        online.net().refusal = Some(error);
        texts.push(online.fails("fetch 10.0.2.2/"));
        assert_eq!(
            online.fails("fetch -o old 10.0.2.2/"),
            *texts.last().unwrap()
        );
        assert_eq!(online.world.paths(), "old");
    }
    for error in [NO_ANSWER, Error::NotFound] {
        let online = Online::saying(page("text"));
        online.net().names.insert("example.org".into(), Err(error));
        texts.push(online.fails("fetch example.org"));
    }
    let count = texts.len();
    texts.sort();
    texts.dedup();
    assert_eq!(texts.len(), count, "two reasons look the same: {texts:?}");
}

#[test]
fn it_never_waits_for_more_than_a_length_says() {
    let online = Online::new(|_, _| in_pieces(page("text"), 9, After::Silence));
    assert_eq!(online.run("fetch 10.0.2.2/").out, "text");
}
