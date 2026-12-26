//! `fetch`, with web servers that lie, break off, or never stop.

use std::net::Ipv4Addr;

use proptest::prelude::*;
use protocol::files::{self, DISK_FAILED, FULL};
use protocol::network::{NO_NETWORK, REFUSED, RESET, TIMED_OUT};
use protocol::pipes::NO_READER;
use protocol::{Error, streams};

use crate::net_on_paper::{OTHER, Online, Served, pieces, text};
use crate::world::{Line, World, ran};

const ENDED: &str = "fetch: 10.0.2.2: the connection has ended before the answer\n";

fn page(length: usize, body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{body}")
}

fn link(status: u16, to: &str) -> Served {
    text(&format!(
        "HTTP/1.1 {status} Moved\r\nLocation: {to}\r\n\r\n"
    ))
}

/// Fetches one page, and returns the result, the output and the messages.
#[track_caller]
fn check(served: Served, result: u64, out: &str, errors: &str) {
    let shown = format!("{served:?}");
    let shown = &shown[..shown.len().min(500)];
    let online = Online::serving([served.clone()]);
    let expected = ran(result, out, errors);
    assert_eq!(online.world.run("fetch 10.0.2.2"), expected, "{shown}");
    online.check_closed();
    // With `-o`, the same happens, but a file is there only if all has worked.
    let online = Online::serving([served]);
    let expected = ran(result, "", errors);
    let result = online.world.run("fetch -o a 10.0.2.2");
    assert_eq!(result, expected, "{shown}");
    let tree = online.world.tree("/home");
    if result.result == 0 {
        assert_eq!(tree, [("a".into(), out.into())], "{shown}");
    } else {
        assert_eq!(tree, [], "{shown}");
    }
    online.check_closed();
}

/// Checks an answer that makes no sense, before anything of the page is there.
#[track_caller]
fn check_wrong(answer: &str, why: &str) {
    check(text(answer), 1, "", &format!("fetch: 10.0.2.2: {why}\n"));
}

#[test]
fn it_asks_as_the_page_says() {
    for (line, address, port, path, host) in [
        ("fetch 10.0.2.2", OTHER, 80, "/", "10.0.2.2"),
        ("fetch http://a.org/b?c#d", OTHER, 80, "/b?c", "a.org"),
        ("fetch 10.0.2.2:8080/a", OTHER, 8_080, "/a", "10.0.2.2:8080"),
    ] {
        let online = Online::serving([text(&page(3, "one"))]);
        online.net.server().names = vec![("a.org", Ok(vec![address]))];
        assert_eq!(online.world.run(line), ran(0, "one", ""), "{line}");
        let net = online.net.server();
        let expected = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        assert_eq!(net.sent, [expected]);
        let end = net.connected[0];
        assert_eq!((end.address, end.port.get()), (address, port));
    }
}

/// A long request goes in several parts, and no character of an address ends a line of it.
#[test]
fn an_address_cannot_add_anything_to_the_request() {
    let online = Online::serving([text(&page(0, "")), text(&page(0, ""))]);
    let long = format!("10.0.2.2/{}", "a".repeat(5_000));
    assert_eq!(online.world.run_words(&["fetch", &long]), ran(0, "", ""));
    assert_eq!(online.net.server().sent[0].len(), 5_000 + 53);
    let words = ["fetch", "10.0.2.2/a b\u{e9}"];
    assert_eq!(online.world.run_words(&words), ran(0, "", ""));
    assert!(online.net.server().sent[1].starts_with("GET /a%20b%C3%A9 HTTP/1.1\r\n"));
    for wrong in [
        "10.0.2.2/a\r\nX: y",
        "10.0.2.2/\u{1b}[2J",
        "10.0.2.2\r\nX: y",
    ] {
        let result = online.world.run_words(&["fetch", wrong]);
        assert_eq!(result.result, 1);
        assert!(result.errors.ends_with(": no valid address\n"));
        assert!(!result.errors.contains(['\r', '\u{1b}']));
    }
}

#[test]
fn wrong_addresses_are_refused_before_anybody_is_asked() {
    let online = Online::new();
    for (address, message) in [
        ("https://a.org/b", "https is not possible yet"),
        ("HTTPS://a.org", "https is not possible yet"),
        ("ftp://a.org", "ftp://a.org: only http is possible"),
        ("a:b", "a:b: no valid address"),
        ("me@a", "me@a: no valid address"),
        ("''", ": no valid address"),
    ] {
        let message = format!("fetch: {message}");
        online.world.fails(&format!("fetch {address}"), &message);
        online
            .world
            .fails(&format!("fetch -o a {address}"), &message);
    }
    assert_eq!(online.world.paths(), "");
}

#[test]
fn the_three_ways_to_end_a_page() {
    check(text(&page(5, "hello")), 0, "hello", "");
    check(text("HTTP/1.0 200 OK\r\n\r\nhello"), 0, "hello", "");
    let packed = "HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n\
                  5\r\nhello\r\n00a ;x=y\r\n, somebody\r\n0\r\nMore: x\r\n\r\n";
    check(text(packed), 0, "hello, somebody", "");
    // Every byte can come alone.
    for whole in [page(5, "hello"), packed.into()] {
        let bytes: Vec<String> = whole.chars().map(String::from).collect();
        let bytes: Vec<&str> = bytes.iter().map(String::as_str).collect();
        let out = if whole == packed {
            "hello, somebody"
        } else {
            "hello"
        };
        check(pieces(&bytes), 0, out, "");
    }
    // Other ways to write the same.
    for answer in [
        "HTTP/1.1 200\r\ncontent-length:5\r\n\r\nhello",
        "HTTP/1.1 200 \nCONTENT-LENGTH: \t5 \n\nhello",
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 5, 5\r\n\r\nhello",
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Hints\r\nLink: a\r\n\r\n\
         HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
    ] {
        check(text(answer), 0, "hello", "");
    }
    check(text(&page(0, "")), 0, "", "");
}

#[test]
fn a_long_page_arrives_whole() {
    let body: String = (0..60_000).map(|number| format!("{number}\n")).collect();
    let answers = [
        page(body.len(), &body),
        format!("HTTP/1.1 200 OK\r\n\r\n{body}"),
        format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        ),
    ];
    for answer in answers {
        check(text(&answer), 0, &body, "");
    }
}

/// Nobody waits for the end of the connection, and what is too much does not count.
#[test]
fn what_comes_behind_the_page_is_not_looked_at() {
    check(
        text(&page(5, "hello, somebody")).then(RESET),
        0,
        "hello",
        "",
    );
    let packed = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n\
                  1\r\na\r\n0\r\n\r\nmore";
    check(text(packed).then(TIMED_OUT), 0, "a", "");
}

#[test]
fn a_connection_can_break_off_anywhere() {
    let packed = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                  5\r\nhello\r\n1\r\n!\r\n0\r\nMore: x\r\n\r\n";
    for whole in [page(6, "hello!"), packed.into()] {
        let start = whole.find("\r\n\r\n").unwrap() + 4;
        for end in 0..whole.len() {
            let body = whole.get(start..end).unwrap_or_default();
            // The page without the sizes of its pieces.
            let out = if whole != packed {
                body
            } else {
                let count = |range: std::ops::Range<usize>| end.clamp(range.start, range.end);
                let first = &whole[start + 3..count(start + 3..start + 8)];
                &format!("{first}{}", if body.len() > 13 { "!" } else { "" })
            };
            let served = text(&whole[..end]);
            check(served.clone(), 1, out, ENDED);
            let broken = "fetch: 10.0.2.2: the other computer has broken the connection off\n";
            check(served.then(RESET), 1, out, broken);
        }
    }
    let served = text("HTTP/1.1 200 OK\r\n\r\nhello").then(TIMED_OUT);
    let silent = "fetch: 10.0.2.2: the other computer does not answer\n";
    check(served, 1, "hello", silent);
}

#[test]
fn answers_that_make_no_sense() {
    let http = "this is no web server";
    for answer in [
        "\r\n",
        "SSH-2.0-OpenSSH_9\r\n",
        "HTTP/2 200 OK\r\n\r\n",
        "HTTP/1.1  200 OK\r\n\r\n",
        "HTTP/1.1 20 OK\r\n\r\n",
        "HTTP/1.1 2000 OK\r\n\r\n",
        "HTTP/1.1 +20 OK\r\n\r\n",
        "HTTP/1.1 099 OK\r\n\r\n",
        "HTTP/1.x 200 OK\r\n\r\n",
    ] {
        check_wrong(answer, http);
    }
    for field in ["x", ": 5", "Content-Length : 5", " x: y", "\u{1b}: 5"] {
        let answer = format!("HTTP/1.1 200 OK\r\nA: b\r\n{field}\r\n\r\nhello");
        check_wrong(&answer, "a field is wrong");
    }
    for length in [
        "",
        "-1",
        "+5",
        "5x",
        "0x5",
        "5 5",
        "18446744073709551616",
        "5, 6",
        "5\r\nContent-Length: 6",
        "x\r\nContent-Length: 5",
    ] {
        let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\nhello");
        check_wrong(&answer, "the length of the page is wrong");
    }
    for packing in [
        "gzip",
        "gzip, chunked",
        "chunked\r\nTransfer-Encoding: chunked",
        "",
    ] {
        let answer = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: {packing}\r\n\r\n0\r\n\r\n");
        check_wrong(&answer, "the page is packed in an unknown way");
    }
    let packed = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    for size in ["", "-1", "+1", "x", "0x1", "1 1", "10000000000000000"] {
        // An empty size counts as wrong too, and not as the end.
        let answer = format!("{packed}{size}\r\nhello\r\n");
        check_wrong(&answer, "the size of a piece is wrong");
    }
    let message = "fetch: 10.0.2.2: a piece of the page is longer than its size\n";
    check(
        text(&format!("{packed}2\r\nhello\r\n0\r\n\r\n")),
        1,
        "he",
        message,
    );
}

/// The largest numbers do no harm.
#[test]
fn a_length_can_be_a_lie() {
    let most = u64::MAX;
    let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {most}\r\n\r\nhello");
    check(text(&answer), 1, "hello", ENDED);
    let answer = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{most:x}\r\nhello");
    check(text(&answer), 1, "hello", ENDED);
}

#[test]
fn what_never_ends_is_given_up() {
    let why = "too much comes before or after the page";
    let long = "x".repeat(70_000);
    let hints = "HTTP/1.1 103 Hints\r\n\r\n".repeat(5_000);
    let many = "a: b\r\n".repeat(20_000);
    let packed = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    for answer in [
        long.clone(),
        format!("HTTP/1.1 200 {long}"),
        format!("HTTP/1.1 200 OK\r\n{many}"),
        hints,
        format!("{packed}1;{long}"),
        format!("{packed}0\r\n{many}"),
    ] {
        // It would go on.
        check(
            text(&answer).then(Error::OutOfMemory),
            1,
            "",
            &format!("fetch: 10.0.2.2: {why}\n"),
        );
    }
}

#[test]
fn another_status_is_shown_without_the_page() {
    for (status, shown) in [
        ("404 Not Found", "404 Not Found"),
        ("500", "500"),
        ("204 No Content", "204 No Content"),
        ("206 Partial Content", "206 Partial Content"),
        ("101 Switching Protocols", "101 Switching Protocols"),
        // Nowhere to go.
        ("301 Moved Permanently", "301 Moved Permanently"),
        // Nothing of it reaches the terminal.
        ("404 \u{1b}[2J\u{7}\u{9b}x", "404 ?[2J??x"),
    ] {
        let answer = format!("HTTP/1.1 {status}\r\nContent-Length: x\r\n\r\npage");
        check(text(&answer), 1, "", &format!("fetch: {shown}\n"));
    }
    let answer = format!("HTTP/1.1 404 {}\r\n\r\n", "x".repeat(10_000));
    let shown = format!("fetch: 404 {}\n", "x".repeat(200));
    check(text(&answer), 1, "", &shown);
    // An address behind another status means nothing.
    check(link(404, "/a"), 1, "", "fetch: 404 Moved\n");
}

#[test]
fn it_follows_up_to_five_answers() {
    let links = |count| std::iter::repeat_n(link(302, "/again"), count);
    let online = Online::serving(links(5).chain([text(&page(2, "ok"))]));
    assert_eq!(online.world.run("fetch 10.0.2.2"), ran(0, "ok", ""));
    online.check_closed();
    let online = Online::serving(links(6));
    let message = "fetch: more than 5 answers have named another address";
    online.world.fails("fetch -o a 10.0.2.2", message);
    online.check_closed();
    assert_eq!(online.world.paths(), "");

    let served = [
        link(301, "//b.org:81/c/d?e"),
        link(303, "f"),
        link(307, "?g"),
        link(308, "http://10.0.2.2/h"),
        text(&page(2, "ok")),
    ];
    let online = Online::serving(served);
    let other = Ipv4Addr::new(10, 0, 0, 7);
    online.net.server().names = vec![("b.org", Ok(vec![other]))];
    online.world.quietly("fetch -o a 10.0.2.2/x");
    let net = online.net.server();
    let asked: Vec<_> = net
        .sent
        .iter()
        .map(|sent| sent.lines().take(2).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        asked,
        [
            "GET /x HTTP/1.1 Host: 10.0.2.2",
            "GET /c/d?e HTTP/1.1 Host: b.org:81",
            "GET /c/f HTTP/1.1 Host: b.org:81",
            "GET /c/f?g HTTP/1.1 Host: b.org:81",
            "GET /h HTTP/1.1 Host: 10.0.2.2",
        ]
    );
}

#[test]
fn it_does_not_follow_everywhere() {
    for (to, message) in [
        ("https://10.0.2.2/", "https is not possible yet"),
        ("HTTPS://x", "https is not possible yet"),
        ("ftp://x/", "ftp://x/: only http is possible"),
        ("javascript:x", "javascript:x: only http is possible"),
        ("http://", "http://: no valid address"),
        ("/\u{1b}[2J", "/?[2J: no valid address"),
        ("http://a\u{0}b/", "http://a?b/: no valid address"),
    ] {
        check(link(302, to), 1, "", &format!("fetch: {message}\n"));
    }
    let mut served = link(302, "/");
    served.pieces = [b"HTTP/1.1 302 X\r\nLocation: /\xff\r\n\r\n".to_vec()].into();
    check(served, 1, "", "fetch: /\u{fffd}: no valid address\n");
    // Not to this computer itself.
    let message = "fetch: 127.0.0.1: this names no other computer\n";
    check(link(302, "http://127.0.0.1/"), 1, "", message);
}

#[test]
fn it_tries_all_addresses_of_a_name() {
    let all = [1, 2, 3].map(|last| Ipv4Addr::new(10, 0, 0, last));
    let refused = Served::refused;
    let online = Online::serving([refused(REFUSED), refused(TIMED_OUT), text(&page(2, "ok"))]);
    online.net.server().names = vec![("a.org", Ok(all.into()))];
    assert_eq!(online.world.run("fetch a.org"), ran(0, "ok", ""));
    for (errors, count, why) in [
        (
            vec![TIMED_OUT, TIMED_OUT, REFUSED],
            3,
            "a.org: the other computer refuses the connection",
        ),
        (vec![NO_NETWORK], 1, "a.org: there is no network"),
        (
            vec![Error::LimitReached],
            1,
            "the network server: too many programs or connections use the network",
        ),
    ] {
        let online = Online::serving(errors.into_iter().map(refused));
        online.net.server().names = vec![("a.org", Ok(all.into()))];
        online.world.fails("fetch a.org", &format!("fetch: {why}"));
        assert_eq!(online.net.server().connected.len(), count);
    }
    let message = "fetch: b.org: there is no such name";
    online.world.fails("fetch b.org", message);
}

/// Bytes that are no text arrive as they are, also codes for the terminal.
#[test]
fn it_prints_what_comes() {
    let bytes: Vec<u8> = (0..=255).cycle().take(1_000).collect();
    let mut served = text("HTTP/1.1 200 OK\r\n\r\n");
    served.pieces.push_back(bytes.clone());
    let online = Online::serving([served.clone(), served]);
    let (result, out, errors) = online.world.run_line(&Line::read("fetch 10.0.2.2"));
    assert_eq!((result, errors.as_str()), (0, ""));
    assert!(out == bytes);
    online.world.quietly("fetch -o a 10.0.2.2");
    assert!(online.world.read("a") == bytes);
}

/// A server that never stops cannot fill anything but the disk, and that ends it.
#[test]
fn a_full_disk_leaves_the_old_file() {
    let online = Online::with(World::with_limit(60));
    online.world.write("a", b"old");
    let mut endless = text("HTTP/1.1 200 OK\r\n\r\n").then(Error::OutOfMemory);
    endless
        .pieces
        .extend(std::iter::repeat_n(vec![b'x'; 60_000], 20));
    online.serve([endless]);
    online
        .world
        .fails("fetch -o a 10.0.2.2", "fetch: a: no room is left");
    online.check_closed();
    assert_eq!(online.world.tree("/home"), [("a".into(), "old".into())]);
}

/// Each request to the file server fails once.
#[test]
fn whatever_fails_an_old_file_stays() {
    let (file, stream) = (files::NUMBER.get(), streams::NUMBER.get());
    for (protocol, operation, error, message) in [
        (
            file,
            files::LOOK_UP,
            DISK_FAILED,
            "a: the disk does not work",
        ),
        (file, files::OPEN, FULL, "a.new: no room is left"),
        (stream, streams::WRITE, FULL, "a: no room is left"),
        (
            stream,
            streams::CLOSE,
            DISK_FAILED,
            "a: the disk does not work",
        ),
        (
            file,
            files::RENAME,
            DISK_FAILED,
            "a: the disk does not work",
        ),
    ] {
        let online = Online::serving([text(&page(5, "hello"))]);
        online.world.write("a", b"old");
        online.world.refuse(protocol, operation, 0, error);
        let message = format!("fetch: {message}");
        online.world.fails("fetch -o a 10.0.2.2", &message);
        let tree = online.world.tree("/home");
        assert_eq!(tree, [("a".into(), "old".into())], "{message}");
    }
    // If it cannot clean up either, it says so.
    let online = Online::serving([text(&page(6, "hello"))]);
    online.world.write("a", b"old");
    online.world.refuse(file, files::REMOVE, 0, DISK_FAILED);
    let result = online.world.run("fetch -o a 10.0.2.2");
    let message = "fetch: a.new: the disk does not work\n";
    assert_eq!(result, ran(1, "", &format!("{ENDED}{message}")));
    assert_eq!(online.world.read("a"), b"old");
}

#[test]
fn it_replaces_an_old_file_but_no_other() {
    let online = Online::serving([text(&page(3, "new")), text(&page(3, "new"))]);
    online.world.write("a", b"an old text");
    online.world.quietly("fetch -o a 10.0.2.2");
    assert_eq!(online.world.tree("/home"), [("a".into(), "new".into())]);
    // This one can be something of the user.
    online.world.write("b.new", b"mine");
    let message = "fetch: b.new: exists already. Remove it, or choose another name";
    online.world.fails("fetch -o b 10.0.2.2", message);
    assert_eq!(online.world.read("b.new"), b"mine");
    assert_eq!(online.world.paths(), "a b.new");
}

#[test]
fn a_wrong_file_is_refused_before_anybody_is_asked() {
    let online = Online::new();
    online.world.add("d/x");
    let no_name = "this is no name of a file";
    let long = "a".repeat(249);
    let deep = format!("d/{}x", "./".repeat(511));
    for (path, why) in [
        ("''", no_name),
        ("d/", no_name),
        ("..", no_name),
        ("d/.", no_name),
        ("/", no_name),
        ("d", "is a folder"),
        ("d/x/y", "not a folder"),
        (&long, "the name has more than 248 bytes"),
        (&deep, "the path is too long"),
    ] {
        let message = format!("fetch: {}: {why}", if path == "''" { "" } else { path });
        online
            .world
            .fails(&format!("fetch -o {path} 10.0.2.2"), &message);
    }
    online.serve([text(&page(0, "")), text(&page(0, ""))]);
    let message = "fetch: none/a.new: not found";
    online.world.fails("fetch -o none/a 10.0.2.2", message);
    // The longest name that works.
    let line = format!("fetch -o {} 10.0.2.2", &long[1..]);
    online.world.quietly(&line);
}

#[test]
fn a_closed_pipe_ends_it() {
    let mut served = text("HTTP/1.1 200 OK\r\n\r\n");
    served
        .pieces
        .extend(std::iter::repeat_n(b"hello\n".to_vec(), 100));
    let online = Online::serving([served.clone()]);
    online.world.refuse_output_after(12, NO_READER);
    let result = online.world.run("fetch 10.0.2.2");
    assert_eq!(result, ran(141, "hello\nhello\n", ""));
    // It is not interested in the rest either.
    online.check_closed();
    // With `-o`, nothing is printed, so nobody has to read.
    let online = Online::serving([served]);
    online.world.refuse_output(NO_READER);
    online.world.quietly("fetch -o a 10.0.2.2");
}

/// Parts of answers, right ones and wrong ones.
fn part() -> impl Strategy<Value = Vec<u8>> {
    let known = prop::sample::select(vec![
        "HTTP/1.1 200 OK\r\n",
        "HTTP/1.1 100 X\r\n\r\n",
        "HTTP/1.1 302 X\r\n",
        "Location: /a\r\n",
        "Content-Length: 5\r\n",
        "Transfer-Encoding: chunked\r\n",
        "\r\n",
        "\n",
        "5\r\nhello\r\n",
        "0\r\n\r\n",
        "ffffffffffffffff\r\n",
        ":",
        ";",
    ]);
    prop_oneof![
        6 => known.prop_map(|part| part.as_bytes().to_vec()),
        1 => prop::collection::vec(any::<u8>(), 1..6),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 500, ..ProptestConfig::default() })]

    /// How the bytes are cut into pieces changes nothing, and a file is there only after success.
    #[test]
    fn random_answers(
        begins_well in any::<bool>(),
        parts in prop::collection::vec(part(), 0..10),
        size in 1_usize..20,
    ) {
        let start: &[u8] = if begins_well { b"HTTP/1.1 200 OK\r\n" } else { b"" };
        let bytes = [start, &parts.concat()].concat();
        let served = |size: usize| Served {
            pieces: bytes.chunks(size).map(<[u8]>::to_vec).collect(),
            ..text("")
        };
        // A link leads back to the same server.
        let online = |size| Online::serving(vec![served(size); 6]);
        let whole = online(1_000).world.run_line(&Line::read("fetch 10.0.2.2"));
        let cut = online(size).world.run_line(&Line::read("fetch 10.0.2.2"));
        prop_assert_eq!(&cut, &whole);
        prop_assert!(whole.0 <= 1);
        prop_assert_eq!(whole.0 == 1, !whole.2.is_empty());

        let stored = online(size);
        let result = stored.world.run("fetch -o a 10.0.2.2");
        prop_assert_eq!(result, ran(whole.0, "", &whole.2));
        if whole.0 == 0 {
            prop_assert_eq!(stored.world.read("a"), whole.1);
        } else {
            prop_assert_eq!(stored.world.paths(), "");
        }
    }
}
